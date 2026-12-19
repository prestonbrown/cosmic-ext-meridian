//! A calibration or check from start to finish, over whatever [`Rig`] it is given. The
//! window drives this with [`Command`]s and draws its [`Event`]s.

use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use meridian_core::adjust::{Meter, WhiteConfig, adjust_display, adjust_luminance};
use meridian_core::argyll::cgats::Sample;
use meridian_core::color::{Xyz, delta_e2000};
use meridian_core::ddc::{MonitorControl, Snapshot, Vcp};
use meridian_core::goal::{Gamut, Goal, Target};
use meridian_core::matching::{DisplayCapability, shared_target};

use crate::argyll::{self, ProfileKind};
use crate::patch::Scene;
use crate::store::{Accuracy, Kind, Record};
use crate::{recovery, store};

/// The MCCS color preset for sRGB.
const SRGB_PRESET: u16 = 0x01;
/// Less light than this on a white patch means the meter is not on it.
const LIT: f64 = 5.0;

pub trait Screen {
    fn show(&mut self, scene: Scene) -> Result<()>;
}

/// One display, covered by its patch screen while this exists.
pub struct Station {
    pub control: Option<Box<dyn MonitorControl>>,
    pub screen: Box<dyn Screen>,
}

/// Where displays and the meter come from: real hardware, or a simulation.
pub trait Rig {
    fn open(&mut self, display: &DisplayPlan) -> Result<Station>;
    /// Monitor control alone, without covering the display.
    fn control(&mut self, display: &DisplayPlan) -> Result<Option<Box<dyn MonitorControl>>>;
    fn meter(&mut self, display: &DisplayPlan) -> Result<Box<dyn Meter>>;
}

#[derive(Debug, Clone, PartialEq)]
pub struct DisplayPlan {
    pub key: String,
    pub name: String,
    pub connector: String,
    /// spotread's display type letter.
    pub meter_type: String,
}

#[derive(Debug, Clone)]
pub struct Dirs {
    /// Records and measurements.
    pub data: PathBuf,
    /// Where color-managed apps look for profiles.
    pub profiles: PathBuf,
    pub recovery: PathBuf,
}

impl Dirs {
    pub fn standard() -> Option<Self> {
        let data = store::xdg_dir("XDG_DATA_HOME", ".local/share")?;
        Some(Self {
            data: data.join("meridian"),
            profiles: data.join("icc"),
            recovery: recovery::default_dir()?,
        })
    }
}

#[derive(Debug, Clone)]
pub struct Plan {
    pub kind: Kind,
    pub goal: Goal,
    pub target: Target,
    /// Hold every display to what all of them can reach.
    pub matching: bool,
    pub displays: Vec<DisplayPlan>,
    pub patches: usize,
    pub dirs: Dirs,
}

/// How the light on screen compares with the target, per channel. 1 is on target.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Balance {
    pub rgb: [f64; 3],
    pub luminance: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Starting,
    Place,
    Adjust,
    /// The user turns the monitor's own controls; `Continue` ends it.
    Guide(Balance),
    Measure {
        done: usize,
        total: usize,
        seconds_left: u64,
    },
    Profile,
    Verify,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// `display` is an index into the plan.
    Step { display: usize, step: Step },
    /// Everything is measured. Waiting for `Keep` or `Undo`.
    Review(Vec<(usize, Record)>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Continue,
    Keep,
    Undo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    Kept,
    Undone,
}

pub struct Channels {
    pub events: Sender<Event>,
    pub commands: Receiver<Command>,
    pub cancel: Arc<AtomicBool>,
}

struct Finished {
    index: usize,
    record: Record,
    /// The built profile, not yet installed.
    profile: PathBuf,
}

struct Session<'a> {
    plan: &'a Plan,
    rig: &'a mut dyn Rig,
    ch: &'a Channels,
    /// Whole-screen patches, when that is how the meter was found on a display.
    fill: bool,
    current: usize,
    /// Each display's white when it was first measured.
    before: BTreeMap<usize, Xyz>,
}

/// Runs the plan. Unless it ends with `Kept`, every monitor setting is put back, whether it
/// ended by choice, by cancel or by an error.
pub fn run(plan: &Plan, rig: &mut dyn Rig, ch: &Channels) -> Result<Ending> {
    let work = plan.dirs.data.join(format!("work-{}", std::process::id()));
    let mut snapshots = Vec::new();
    let mut session = Session {
        plan,
        rig,
        ch,
        fill: false,
        current: 0,
        before: BTreeMap::new(),
    };
    let result = session
        .displays(&work, &mut snapshots)
        .and_then(|done| session.review(done));
    let _ = fs::remove_dir_all(&work);
    if matches!(result, Ok(Ending::Kept)) {
        for (index, _) in &snapshots {
            recovery::clear(&plan.dirs.recovery, &plan.displays[*index].key)?;
        }
        return result;
    }
    let mut failed = None;
    for (index, snapshot) in &snapshots {
        let display = &plan.displays[*index];
        if let Err(e) = put_back(rig, display, snapshot, &plan.dirs.recovery) {
            failed = Some(e.context(format!("{} still has changed settings", display.name)));
        }
    }
    match failed {
        Some(e) => Err(e),
        None => result,
    }
}

/// Restores a monitor and forgets the snapshot, once the monitor confirms it.
pub fn put_back(rig: &mut dyn Rig, display: &DisplayPlan, snapshot: &Snapshot, dir: &Path) -> Result<()> {
    let mut control = rig.control(display)?.context("the monitor is gone")?;
    snapshot
        .restore(&mut control)
        .or_else(|_| snapshot.restore(&mut control))?;
    let now = meridian_core::ddc::PanelState::read(&mut control)?;
    if now != snapshot.original {
        bail!("the monitor did not accept its earlier settings");
    }
    recovery::clear(dir, &display.key)?;
    Ok(())
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Linear sRGB of a color, with `white` as equal parts of 1.
pub fn balance(xyz: Xyz, target: Target) -> Balance {
    let linear = |c: Xyz| {
        [
            3.2406 * c.x - 1.5372 * c.y - 0.4986 * c.z,
            -0.9689 * c.x + 1.8758 * c.y + 0.0415 * c.z,
            0.0557 * c.x - 0.2040 * c.y + 1.0570 * c.z,
        ]
    };
    let (shown, want) = (linear(xyz), linear(target.white.at_luminance(xyz.y.max(1e-6))));
    Balance {
        rgb: [0, 1, 2].map(|i| shown[i] / want[i]),
        luminance: xyz.y / target.luminance,
    }
}

/// Grays for tone, primaries and secondaries for gamut, and muted colors in between.
pub const CHECK_PATCHES: [[u8; 3]; 16] = [
    [255, 255, 255],
    [192, 192, 192],
    [128, 128, 128],
    [64, 64, 64],
    [230, 30, 30],
    [30, 200, 30],
    [40, 40, 230],
    [230, 220, 40],
    [40, 200, 220],
    [210, 50, 200],
    [200, 150, 125],
    [115, 80, 65],
    [95, 120, 155],
    [90, 110, 65],
    [130, 128, 175],
    [100, 190, 170],
];

/// Compares measured patches, the first of them white, with the profile's predictions.
fn accuracy(measured: &[Sample], predicted: &[Xyz]) -> Option<Accuracy> {
    let scaled = |c: Xyz, by: f64| Xyz::new(c.x / by, c.y / by, c.z / by);
    let white = measured.first()?.xyz;
    let reference = scaled(white, white.y);
    let errors: Vec<f64> = measured
        .iter()
        .zip(predicted)
        .map(|(m, p)| delta_e2000(scaled(m.xyz, white.y).to_lab(reference), p.to_lab(reference)))
        .collect();
    Some(Accuracy {
        average: errors.iter().sum::<f64>() / errors.len() as f64,
        worst: errors.iter().copied().fold(0.0, f64::max),
    })
}

impl Session<'_> {
    fn check_cancel(&self) -> Result<()> {
        if self.ch.cancel.load(Ordering::Relaxed) {
            bail!("canceled");
        }
        Ok(())
    }

    fn step(&self, step: Step) -> Result<()> {
        self.check_cancel()?;
        let display = self.current;
        self.ch
            .events
            .send(Event::Step { display, step })
            .context("the window closed")
    }

    fn scene(&self, rgb: [u8; 3], title: &str, detail: &str) -> Scene {
        Scene {
            rgb,
            fill: self.fill,
            title: title.into(),
            detail: detail.into(),
            ..Scene::default()
        }
    }

    /// Takes displays in turn. When matching finds one that cannot reach the brightness the
    /// earlier ones were set to, those go around again at the lower one.
    fn displays(&mut self, work: &Path, snapshots: &mut Vec<(usize, Snapshot)>) -> Result<Vec<Finished>> {
        let mut queue: VecDeque<usize> = (0..self.plan.displays.len()).collect();
        let mut capabilities: Vec<DisplayCapability> = Vec::new();
        let mut finished: Vec<Finished> = Vec::new();
        while let Some(index) = queue.pop_front() {
            self.current = index;
            self.step(Step::Starting)?;
            let display = &self.plan.displays[index];
            let target = shared_target(self.plan.target, &capabilities).target;
            let mut meter = self.rig.meter(display)?;
            let mut station = self.rig.open(display)?;
            let white = self.place(&mut station, &mut meter)?;
            self.before.entry(index).or_insert(white);
            if self.plan.kind == Kind::Check {
                finished.push(self.check(index, &mut station, &mut meter)?);
                continue;
            }
            let (white, max) = self.adjust(index, &mut station, &mut meter, target, snapshots)?;
            let mut target = target;
            if self.plan.matching {
                capabilities.retain(|c| c.id != display.key);
                capabilities.push(DisplayCapability {
                    id: display.key.clone(),
                    max_luminance: max,
                });
                // Within 2% two displays look equally bright.
                let shared = shared_target(self.plan.target, &capabilities).target;
                if shared.luminance < target.luminance * 0.98 {
                    queue.extend(finished.drain(..).map(|f| f.index));
                    target = shared;
                }
            }
            finished.push(self.characterize(index, &mut station, &mut meter, target, white, work)?);
        }
        finished.sort_by_key(|f| f.index);
        Ok(finished)
    }

    /// Waits until the meter follows what this display shows. Returns its white.
    fn place(&mut self, station: &mut Station, meter: &mut Box<dyn Meter>) -> Result<Xyz> {
        self.step(Step::Place)?;
        let scene = |fill: bool, level: u8| Scene {
            rgb: [level; 3],
            fill,
            ring: true,
            title: "Hang the meter on the circle".into(),
            detail: "Tilt the screen back a little so the meter rests flat against it. Esc stops.".into(),
            progress: None,
        };
        loop {
            // The full screen first: it finds a meter already hanging anywhere on this display.
            for fill in [true, false] {
                self.check_cancel()?;
                station.screen.show(scene(fill, 255))?;
                let first = meter.read()?.y;
                if first < LIT {
                    continue;
                }
                station.screen.show(scene(fill, 128))?;
                let gray = meter.read()?.y;
                station.screen.show(scene(fill, 255))?;
                let again = meter.read()?;
                if gray < again.y * 0.6 && (first - again.y).abs() < again.y * 0.03 {
                    self.fill = fill;
                    return Ok(again);
                }
            }
        }
    }

    /// Brings the display to the target. Returns its white and the most it can reach.
    fn adjust(
        &mut self,
        index: usize,
        station: &mut Station,
        meter: &mut Box<dyn Meter>,
        target: Target,
        snapshots: &mut Vec<(usize, Snapshot)>,
    ) -> Result<(Xyz, f64)> {
        self.step(Step::Adjust)?;
        let scene = self.scene(
            [255; 3],
            "Adjusting brightness and color",
            "Esc stops and puts your settings back.",
        );
        station.screen.show(scene)?;
        let Some(control) = station.control.as_mut() else {
            return self.guide(meter, target);
        };
        if !snapshots.iter().any(|(i, _)| *i == index) {
            let Ok(snapshot) = Snapshot::capture(control) else {
                return self.guide(meter, target);
            };
            recovery::save(&self.plan.dirs.recovery, &self.plan.displays[index].key, &snapshot)
                .context("could not save the monitor's settings")?;
            snapshots.push((index, snapshot));
        }
        // An sRGB mode limits the gamut inside the monitor, but fixes its own white.
        if target.gamut == Gamut::Srgb {
            control.set(Vcp::Preset, SRGB_PRESET)?;
            if control.get(Vcp::Preset)? == SRGB_PRESET {
                let l = adjust_luminance(control, meter, target.luminance, 100)?;
                return Ok((l.measured, l.max));
            }
        }
        let slot = snapshots.iter().find(|(i, _)| *i == index).map(|(_, s)| s.user_slot);
        if let Some(slot) = slot {
            control.set(Vcp::Preset, slot.preset)?;
        }
        let r = adjust_display(
            control,
            meter,
            target.white,
            target.luminance,
            true,
            WhiteConfig::default(),
        )?;
        Ok((r.measured, r.luminance.max))
    }

    /// For displays Meridian cannot control: live readings while the user turns the knobs.
    fn guide(&mut self, meter: &mut Box<dyn Meter>, target: Target) -> Result<(Xyz, f64)> {
        loop {
            let xyz = meter.read()?;
            self.step(Step::Guide(balance(xyz, target)))?;
            match self.ch.commands.try_recv() {
                // What it was set to is the only maximum known.
                Ok(Command::Continue) => return Ok((xyz, xyz.y)),
                Ok(_) | Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => bail!("the window closed"),
            }
        }
    }

    fn measure(
        &mut self,
        station: &mut Station,
        meter: &mut Box<dyn Meter>,
        patches: &[[u8; 3]],
        title: &str,
        step: impl Fn(usize, u64) -> Step,
    ) -> Result<Vec<Sample>> {
        let begun = Instant::now();
        let total = patches.len();
        let mut samples = Vec::with_capacity(total);
        for (done, &rgb) in patches.iter().enumerate() {
            let left = (total - done) as f64;
            // Until there is a pace to go by, assume 3 seconds a patch.
            let pace = if done < 3 {
                3.0
            } else {
                begun.elapsed().as_secs_f64() / done as f64
            };
            let seconds_left = (left * pace).round() as u64;
            self.step(step(done, seconds_left))?;
            let mut scene = self.scene(rgb, title, &format!("{} left. Esc stops.", left_words(seconds_left)));
            scene.progress = Some(done as f32 / total as f32);
            station.screen.show(scene)?;
            let xyz = meter.read()?;
            samples.push(Sample { rgb, xyz });
        }
        Ok(samples)
    }

    /// Measures the display as it now is, builds its profile and checks the profile on
    /// colors it was not built from.
    fn characterize(
        &mut self,
        index: usize,
        station: &mut Station,
        meter: &mut Box<dyn Meter>,
        target: Target,
        white: Xyz,
        work: &Path,
    ) -> Result<Finished> {
        let display = &self.plan.displays[index];
        let dir = work.join(&display.key);
        fs::create_dir_all(&dir)?;
        let patches = argyll::patches(&dir, self.plan.patches)?;
        let total = patches.len();
        let samples = self.measure(station, meter, &patches, "Measuring", |done, seconds_left| {
            Step::Measure {
                done,
                total,
                seconds_left,
            }
        })?;

        self.step(Step::Profile)?;
        let kind = match self.plan.goal {
            Goal::Vivid | Goal::Accurate => ProfileKind::Matrix,
            Goal::Photo | Goal::Print => ProfileKind::Table,
        };
        let taken_at = now();
        let title = format!("{} (Meridian {taken_at})", display.name);
        let profile = argyll::profile(&dir, &samples, kind, &title)?;
        let installed = self
            .plan
            .dirs
            .profiles
            .join(format!("meridian-{}-{taken_at}.icc", display.key));
        let (_, accuracy) = self.verify(station, meter, &profile)?;

        let (brightness, gains) = match station.control.as_mut() {
            Some(c) => (c.get(Vcp::Brightness).ok(), c.gains().ok()),
            None => (None, None),
        };
        let others = self.plan.displays.iter().filter(|d| d.key != display.key);
        let record = Record {
            taken_at,
            kind: Kind::Calibration,
            goal: self.plan.goal,
            target,
            white,
            before: self.before.get(&index).copied(),
            delta_uv: white.chromaticity().delta_uv(target.white),
            accuracy,
            brightness,
            gains,
            profile: installed,
            meter_type: display.meter_type.clone(),
            patches: total,
            matched_with: if self.plan.matching {
                others.map(|d| d.name.clone()).collect()
            } else {
                Vec::new()
            },
        };
        Ok(Finished { index, record, profile })
    }

    fn verify(&mut self, station: &mut Station, meter: &mut Box<dyn Meter>, profile: &Path) -> Result<(Xyz, Accuracy)> {
        let predicted = argyll::predict(profile, &CHECK_PATCHES)?;
        let measured = self.measure(station, meter, &CHECK_PATCHES, "Checking", |_, _| Step::Verify)?;
        let found = accuracy(&measured, &predicted).context("nothing was measured")?;
        Ok((measured[0].xyz, found))
    }

    /// Measures the display against the profile and target of its last calibration.
    fn check(&mut self, index: usize, station: &mut Station, meter: &mut Box<dyn Meter>) -> Result<Finished> {
        let display = &self.plan.displays[index];
        let last = store::history(&self.plan.dirs.data, &display.key)
            .into_iter()
            .rfind(|r| r.kind == Kind::Calibration)
            .context("this display has not been calibrated yet")?;
        let (white, accuracy) = self.verify(station, meter, &last.profile)?;
        let record = Record {
            taken_at: now(),
            kind: Kind::Check,
            white,
            before: None,
            delta_uv: white.chromaticity().delta_uv(last.target.white),
            accuracy,
            patches: CHECK_PATCHES.len(),
            ..last
        };
        let profile = record.profile.clone();
        Ok(Finished { index, record, profile })
    }

    fn review(&mut self, finished: Vec<Finished>) -> Result<Ending> {
        let data = &self.plan.dirs.data;
        let name = |f: &Finished| self.plan.displays[f.index].key.clone();
        let records = finished.iter().map(|f| (f.index, f.record.clone())).collect();
        if self.plan.kind == Kind::Check {
            for f in &finished {
                store::add(data, &name(f), &f.record)?;
            }
            self.ch
                .events
                .send(Event::Review(records))
                .context("the window closed")?;
            return Ok(Ending::Kept);
        }
        self.ch
            .events
            .send(Event::Review(records))
            .context("the window closed")?;
        loop {
            self.check_cancel()?;
            match self.ch.commands.recv_timeout(Duration::from_millis(100)) {
                Ok(Command::Keep) => break,
                Ok(Command::Undo) => return Ok(Ending::Undone),
                Ok(Command::Continue) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => bail!("the window closed"),
            }
        }
        fs::create_dir_all(&self.plan.dirs.profiles)?;
        for f in &finished {
            fs::copy(&f.profile, &f.record.profile).context("could not install the profile")?;
            let raw = data.join(name(f));
            fs::create_dir_all(&raw)?;
            fs::copy(
                f.profile.with_extension("ti3"),
                raw.join(format!("{:012}.ti3", f.record.taken_at)),
            )?;
            store::add(data, &name(f), &f.record)?;
        }
        Ok(Ending::Kept)
    }
}

/// "About 4 minutes", "Less than a minute".
pub fn left_words(seconds: u64) -> String {
    match seconds.div_ceil(60) {
        0 | 1 => "Less than a minute".into(),
        m => format!("About {m} minutes"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeRig;
    use std::sync::mpsc::channel;

    struct Run {
        result: Result<Ending>,
        events: Vec<Event>,
        dirs: Dirs,
        rig: FakeRig,
    }

    impl Drop for Run {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(self.dirs.data.parent().unwrap());
        }
    }

    fn dirs(test: &str) -> Dirs {
        let root = std::env::temp_dir().join(format!("meridian-session-{}-{test}", std::process::id()));
        Dirs {
            data: root.join("data"),
            profiles: root.join("icc"),
            recovery: root.join("restore"),
        }
    }

    fn plan(rig: &FakeRig, goal: Goal, dirs: Dirs) -> Plan {
        Plan {
            kind: Kind::Calibration,
            goal,
            target: goal.target(),
            matching: true,
            displays: rig.displays(),
            patches: 60,
            dirs,
        }
    }

    /// Runs a plan, answering the review with `answer`.
    fn play(mut rig: FakeRig, plan: Plan, answer: Command, cancel_at: Option<usize>) -> Run {
        let (events, inbox) = channel();
        let (answers, commands) = channel();
        answers.send(answer).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        rig.cancel_after_scenes(cancel_at, cancel.clone());
        let ch = Channels {
            events,
            commands,
            cancel,
        };
        let result = run(&plan, &mut rig, &ch);
        drop(ch);
        Run {
            result,
            events: inbox.iter().collect(),
            dirs: plan.dirs,
            rig,
        }
    }

    fn installed(dirs: &Dirs) -> usize {
        fs::read_dir(&dirs.profiles).map_or(0, |d| d.count())
    }

    #[test]
    fn two_displays_end_up_matching_with_profiles_and_history() {
        let rig = FakeRig::two_displays();
        let p = plan(&rig, Goal::Photo, dirs("match"));
        let keys: Vec<String> = p.displays.iter().map(|d| d.key.clone()).collect();
        let run = play(rig, p, Command::Keep, None);
        assert_eq!(*run.result.as_ref().unwrap(), Ending::Kept);
        let [a, b] = [0, 1].map(|i| run.rig.panel(i).with(|m| m.white()));
        assert!(a.chromaticity().delta_uv(b.chromaticity()) < 0.004, "{a:?} {b:?}");
        assert!((a.y - b.y).abs() < 4.0, "{a:?} {b:?}");
        assert!((a.y - 120.0).abs() < 4.0, "{a:?}");
        assert_eq!(installed(&run.dirs), 2);
        for key in keys {
            let h = store::history(&run.dirs.data, &key);
            assert_eq!(h.len(), 1);
            assert!(h[0].accuracy.is_good(), "{:?}", h[0].accuracy);
            assert!(h[0].profile.exists());
            assert_eq!(recovery::load(&run.dirs.recovery, &key).unwrap(), None);
        }
    }

    #[test]
    fn a_dim_second_display_brings_the_first_one_down_to_it() {
        let rig = FakeRig::two_displays();
        // Brightest white about 84 cd/m², below the 160 asked for.
        rig.panel(1).with(|m| {
            for p in &mut m.primaries {
                *p = Xyz::new(p.x * 0.3, p.y * 0.3, p.z * 0.3);
            }
        });
        let p = plan(&rig, Goal::Vivid, dirs("dim"));
        let run = play(rig, p, Command::Keep, None);
        run.result.as_ref().unwrap();
        let [a, b] = [0, 1].map(|i| run.rig.panel(i).with(|m| m.white().y));
        assert!(b < 100.0, "the simulated display is not dim: {b}");
        assert!((a - b).abs() < b * 0.04, "{a} and {b} do not match");
    }

    #[test]
    fn undo_cancel_and_a_dead_meter_all_put_every_setting_back() {
        for (name, answer, cancel_at, meter_dies) in [
            ("undo", Command::Undo, None, None),
            ("cancel", Command::Keep, Some(20), None),
            ("meter", Command::Keep, None, Some(25)),
        ] {
            let rig = FakeRig::two_displays();
            rig.fail_meter_after(meter_dies);
            let before = [0, 1].map(|i| rig.panel(i).with(|m| m.state()));
            let p = plan(&rig, Goal::Vivid, dirs(name));
            let run = play(rig, p, answer, cancel_at);
            assert_eq!(run.result.is_ok(), name == "undo", "{name}: {:?}", run.result);
            let after = [0, 1].map(|i| run.rig.panel(i).with(|m| m.state()));
            assert_eq!(after, before, "{name}");
            assert_eq!(installed(&run.dirs), 0, "{name}");
            let left = fs::read_dir(&run.dirs.recovery).map_or(0, |d| d.count());
            assert_eq!(left, 0, "{name} left a recovery file");
        }
    }

    #[test]
    fn accurate_uses_the_srgb_mode_where_there_is_one() {
        let rig = FakeRig::two_displays();
        let gains = rig.panel(0).with(|m| m.user_gains.clone());
        let p = plan(&rig, Goal::Accurate, dirs("srgb"));
        let run = play(rig, p, Command::Keep, None);
        run.result.as_ref().unwrap();
        let panel = run.rig.panel(0);
        assert_eq!(panel.with(|m| m.preset), SRGB_PRESET);
        assert_eq!(panel.with(|m| m.user_gains.clone()), gains);
        assert!((panel.with(|m| m.white().y) - 120.0).abs() < 3.0);
        // The second display has no sRGB mode, so its gains do the work.
        assert_ne!(run.rig.panel(1).with(|m| m.preset), SRGB_PRESET);
    }

    #[test]
    fn check_notices_a_display_that_drifted() {
        let rig = FakeRig::two_displays();
        let p = plan(&rig, Goal::Vivid, dirs("check"));
        let mut again = p.clone();
        again.kind = Kind::Check;
        again.displays.truncate(1);
        let mut first = play(rig, p, Command::Keep, None);
        first.result.as_ref().unwrap();
        let verdict = |run: &Run| match run.events.last() {
            Some(Event::Review(r)) => (r[0].1.accuracy.is_good(), r[0].1.delta_uv),
            other => panic!("{other:?}"),
        };
        let rig = std::mem::take(&mut first.rig);
        let mut same = play(rig, again.clone(), Command::Keep, None);
        assert!(verdict(&same).0, "nothing changed, but {:?}", verdict(&same));
        let rig = std::mem::take(&mut same.rig);
        rig.panel(0).with(|m| {
            m.primaries[2] = {
                let b = m.primaries[2];
                Xyz::new(b.x * 0.7, b.y * 0.7, b.z * 0.7)
            }
        });
        let drifted = play(rig, again, Command::Keep, None);
        assert!(verdict(&drifted).1 > 0.01, "{:?}", verdict(&drifted));
    }

    #[test]
    fn display_without_control_is_guided_until_continue() {
        let rig = FakeRig::two_displays();
        rig.remove_control(0);
        let mut p = plan(&rig, Goal::Vivid, dirs("guide"));
        p.displays.truncate(1);
        let (events, inbox) = channel();
        let (answers, commands) = channel();
        answers.send(Command::Continue).unwrap();
        answers.send(Command::Keep).unwrap();
        let ch = Channels {
            events,
            commands,
            cancel: Arc::default(),
        };
        let mut rig = rig;
        run(&p, &mut rig, &ch).unwrap();
        drop(ch);
        let balance = inbox.iter().find_map(|e| match e {
            Event::Step {
                step: Step::Guide(b), ..
            } => Some(b),
            _ => None,
        });
        // The simulated panel starts too green and too bright.
        let b = balance.unwrap();
        assert!(b.rgb[1] > b.rgb[0] && b.rgb[1] > b.rgb[2], "{b:?}");
        assert!(b.luminance > 1.2, "{b:?}");
        let _ = fs::remove_dir_all(p.dirs.data.parent().unwrap());
    }

    #[test]
    fn on_target_light_balances_to_one() {
        let t = Goal::Print.target();
        let b = balance(t.white.at_luminance(50.0), t);
        assert!(b.rgb.iter().all(|c| (c - 1.0).abs() < 1e-9), "{b:?}");
        assert_eq!(b.luminance, 0.5);
    }
}
