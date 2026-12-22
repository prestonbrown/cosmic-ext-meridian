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
use jiff::Timestamp;
use jiff::tz::TimeZone;
use meridian_core::adjust::{Meter, MeterError, WhiteConfig, adjust_display, adjust_luminance};
use meridian_core::argyll::cgats::Sample;
use meridian_core::argyll::spotread::Zeroing;
use meridian_core::color::{Xyz, delta_e2000};
use meridian_core::ddc::{DdcError, MonitorControl, PanelState, Snapshot, UserSlot, Vcp};
use meridian_core::goal::{Gamut, Goal, Target};
use meridian_core::matching::{DisplayCapability, shared_target};

use crate::argyll::{self, ProfileKind};
use crate::patch::{Desk, Scene};
use crate::progress::{Later, Pace, Progress, Work};
use crate::setup;
use crate::spotread::Ask;
use crate::store::{Accuracy, Checked, Kind, Pair, Record};
use crate::tint::{self, Ramps, Tint};
use crate::{recovery, store};

/// The MCCS color preset for sRGB.
pub const SRGB_PRESET: u16 = 0x01;
/// Less light than this on a white patch means the meter is not on it.
const LIT: f64 = 5.0;

pub trait Screen {
    fn show(&mut self, scene: Scene) -> Result<()>;
    /// Whether the user confirmed on the screen itself since this was last asked.
    fn confirmed(&mut self) -> bool;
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
    /// Calls `ask` when the meter must be set up to find its zero first.
    fn meter(&mut self, display: &DisplayPlan, ask: Ask<'_>) -> Result<Box<dyn Meter>>;
    /// Where the gamma table this display is showing can be read.
    fn ramps(&mut self, display: &DisplayPlan) -> Box<dyn Ramps>;
}

#[derive(Debug, Clone, PartialEq)]
pub struct DisplayPlan {
    /// Names the display's files. Unique among connected displays.
    pub key: String,
    /// What the monitor says it is. Identical monitors can share it.
    pub identity: String,
    pub name: String,
    pub connector: String,
    /// Connectors of the other displays with the same identity.
    pub twins: Vec<String>,
    pub desk: Option<Desk>,
    /// spotread's display type letter.
    pub meter_type: String,
}

impl DisplayPlan {
    /// "40-inch DELL U4025QW".
    pub fn sized_name(&self) -> String {
        match self.desk {
            Some(Desk { size: Some((w, h)), .. }) => {
                let inches = f64::from(w).hypot(f64::from(h)) / 25.4;
                format!("{inches:.0}-inch {}", self.name)
            }
            _ => self.name.clone(),
        }
    }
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
            // In a Flatpak XDG_DATA_HOME is private to the app, and other apps look here.
            profiles: match std::env::var_os("FLATPAK_ID") {
                Some(_) => PathBuf::from(std::env::var_os("HOME")?).join(".local/share/icc"),
                None => data.join("icc"),
            },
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
    /// Match what the user matched by eye, where they did.
    pub as_seen: bool,
    pub displays: Vec<DisplayPlan>,
    pub patches: usize,
    /// The meter finds its zero at every start, so that comes before it is put in place.
    pub zero_first: bool,
    pub dirs: Dirs,
}

/// How the light on screen compares with the target, per channel. 1 is on target.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Balance {
    pub rgb: [f64; 3],
    pub luminance: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trouble {
    /// The readings do not follow what the display shows.
    NotSeen,
    /// The meter cannot be started, as when it was unplugged to move it.
    NoMeter,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// The user is to put the meter on the display. Nothing is covered or measured until
    /// `Continue`. `trouble` is why the last try did not work.
    Place {
        trouble: Option<Trouble>,
    },
    /// The meter is to be set up to find its zero, off the display. `Continue` starts that.
    Zero {
        how: Zeroing,
        /// The last try did not work.
        failed: bool,
    },
    Starting,
    Adjust,
    /// The user turns the monitor's own controls; `Continue` ends it.
    Guide(Balance),
    Measure {
        done: usize,
        total: usize,
        patch: [u8; 3],
    },
    Profile,
    Verify {
        done: usize,
        total: usize,
        patch: [u8; 3],
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// `display` is an index into the plan.
    Step {
        display: usize,
        step: Step,
        /// Of the whole run.
        progress: Progress,
    },
    /// Something the user should know that does not stop the run.
    Notice(String),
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
    /// Stopped early, with every setting put back.
    Canceled,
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
    ch: &'a Channels,
    /// The display being worked on, an index into the plan.
    current: usize,
    /// Each display's white when it was first measured.
    before: BTreeMap<usize, Xyz>,
    /// By the key of the display that was moved by eye: how the two stood when they looked the
    /// same.
    alike: BTreeMap<String, Pair>,
    /// Each display's white when it stood like that, by key.
    seen: BTreeMap<String, Xyz>,
    /// The final white of each display that is done, by key.
    reached: BTreeMap<String, Xyz>,
    /// Displays still to come after the current one.
    queued: usize,
    pace: Pace,
    /// Where each display's gamma table is read, by plan index.
    ramps: Vec<Box<dyn Ramps>>,
    /// Each display's brightness as Meridian last set or read it, by plan index.
    brightness: BTreeMap<usize, u16>,
}

/// Seconds each stage takes with a Spyder 5. `Pace` corrects the readings as it learns.
mod usual {
    /// Starting the meter, and finding it on the display.
    pub const START: f64 = 15.0;
    pub const ADJUST: f64 = 55.0;
    pub const PROFILE: f64 = 2.0;
    pub const PATCH: f64 = 4.6;
    /// Check patches are brighter, so they read faster.
    pub const CHECK: f64 = 3.2;
}

/// Runs the plan. Unless it ends with `Kept`, every monitor setting is put back, whether it
/// ended by choice, by cancel or by an error. An error about settings that could not be put
/// back comes before any other, and leaves the saved snapshot for the next start.
pub fn run(plan: &Plan, rig: &mut dyn Rig, ch: &Channels) -> Result<Ending> {
    // Before anything is written to a monitor, including putting back an earlier run's settings.
    let ramps = untinted(plan, rig, ch)?;
    restore_leftovers(rig, &plan.displays, &plan.dirs.recovery)?;
    if plan.kind == Kind::Calibration
        && let Some(text) = setup::keep_before(rig, &plan.displays, &plan.dirs.data)
    {
        ch.events.send(Event::Notice(text)).context("the window closed")?;
    }
    let work = plan.dirs.data.join(format!("work-{}", std::process::id()));
    let mut snapshots = Vec::new();
    let alike = if plan.matching && plan.as_seen && plan.kind == Kind::Calibration {
        let keys: Vec<&str> = plan.displays.iter().map(|d| d.key.as_str()).collect();
        store::seen_alike(&plan.dirs.data, &keys)
    } else {
        BTreeMap::new()
    };
    let mut session = Session {
        alike,
        seen: BTreeMap::new(),
        reached: BTreeMap::new(),
        plan,
        ch,
        current: 0,
        before: BTreeMap::new(),
        queued: 0,
        pace: Pace::default(),
        ramps,
        brightness: BTreeMap::new(),
    };
    let result = session
        .displays(rig, &work, &mut snapshots)
        .and_then(|done| session.review(done));
    let _ = fs::remove_dir_all(&work);
    finish(result, rig, &plan.displays, &snapshots, &plan.dirs.recovery, &ch.cancel)
}

/// Reads every display's gamma table and refuses to go on when one is tinted. A table that
/// cannot be read is reported and does not stop the run.
fn untinted(plan: &Plan, rig: &mut dyn Rig, ch: &Channels) -> Result<Vec<Box<dyn Ramps>>> {
    let mut all: Vec<Box<dyn Ramps>> = plan.displays.iter().map(|d| rig.ramps(d)).collect();
    for (display, ramps) in plan.displays.iter().zip(&mut all) {
        match tint::check(ramps.as_mut(), &display.name) {
            Tint::Clear => {}
            Tint::Tinted(text) => bail!(text),
            Tint::Unknown(text) => {
                ch.events.send(Event::Notice(text)).context("the window closed")?;
            }
        }
    }
    Ok(all)
}

/// Restores what an interrupted run left changed. Capturing it as it is now would replace the
/// only record of the settings before that run.
pub(crate) fn restore_leftovers(rig: &mut dyn Rig, displays: &[DisplayPlan], dir: &Path) -> Result<()> {
    for display in displays {
        if let Some(snapshot) = recovery::load(dir, display)
            .with_context(|| format!("the saved settings of {} cannot be read", display.name))?
        {
            put_back(rig, display, &snapshot, dir)?;
        }
    }
    Ok(())
}

/// Forgets the snapshots when the result is kept, and otherwise restores every one.
pub(crate) fn finish(
    result: Result<Ending>,
    rig: &mut dyn Rig,
    displays: &[DisplayPlan],
    snapshots: &[(usize, Snapshot)],
    dir: &Path,
    cancel: &AtomicBool,
) -> Result<Ending> {
    if matches!(result, Ok(Ending::Kept)) {
        let mut cleared = Ok(());
        for (index, _) in snapshots {
            cleared = cleared.and(recovery::clear(dir, &displays[*index]));
        }
        cleared.context("the result was kept, but Meridian will offer to undo it at the next start")?;
        return result;
    }
    let mut failed = None;
    for (index, snapshot) in snapshots.iter().rev() {
        if let Err(e) = put_back(rig, &displays[*index], snapshot, dir) {
            failed.get_or_insert(e);
        }
    }
    match failed {
        Some(e) => Err(e),
        None if cancel.load(Ordering::Relaxed) => Ok(Ending::Canceled),
        None => result,
    }
}

/// Saves the monitor's settings, on disk and in `snapshots`, and returns the preset whose
/// gains can be changed. `None` when the monitor has no such controls.
pub(crate) fn capture(
    control: &mut Box<dyn MonitorControl>,
    index: usize,
    display: &DisplayPlan,
    dir: &Path,
    snapshots: &mut Vec<(usize, Snapshot)>,
) -> Result<Option<UserSlot>> {
    if PanelState::read(control).is_err() {
        return Ok(None);
    }
    match keep_safe(index, display, dir, snapshots, |save| Snapshot::capture(control, save)) {
        Ok(snapshot) => Ok(snapshot.slot()),
        Err(DdcError::NoAdjustablePreset) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Runs `work`, which changes the monitor, with a `save` that keeps each snapshot it gets on
/// disk, and the last one in `snapshots`.
pub(crate) fn keep_safe<T>(
    index: usize,
    display: &DisplayPlan,
    dir: &Path,
    snapshots: &mut Vec<(usize, Snapshot)>,
    work: impl FnOnce(&mut dyn FnMut(&Snapshot) -> Result<(), DdcError>) -> Result<T, DdcError>,
) -> Result<T, DdcError> {
    let mut latest = None;
    let done = work(&mut |s| {
        let saved = recovery::save(dir, display, s).map_err(|e| DdcError::NotSaved(e.to_string()));
        // Once a first copy is on disk, the monitor may be changing.
        if saved.is_ok() || latest.is_some() {
            latest = Some(s.clone());
        }
        saved
    });
    if let Some(snapshot) = latest {
        snapshots.push((index, snapshot));
    }
    done
}

/// Restores a monitor and forgets the snapshot, once the monitor confirms it.
pub fn put_back(rig: &mut dyn Rig, display: &DisplayPlan, snapshot: &Snapshot, dir: &Path) -> Result<()> {
    let restored = rig
        .control(display)
        .and_then(|c| c.context("the monitor is gone"))
        .and_then(|mut c| Ok(snapshot.restore_confirmed(&mut c)?));
    restored.with_context(|| format!("{} still has changed settings", display.name))?;
    recovery::clear(dir, display)?;
    Ok(())
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

impl Balance {
    /// What to turn on the monitor, for the control that is furthest off.
    pub fn advice(&self) -> String {
        if self.luminance < 0.95 {
            return "Raise the brightness".into();
        }
        let top = self.rgb.iter().copied().fold(f64::MIN, f64::max);
        let low = self.rgb.iter().copied().fold(f64::MAX, f64::min);
        if top - low > 0.03 {
            let at = self.rgb.iter().position(|c| *c == top).unwrap_or(0);
            return format!("Lower {} a little", ["red", "green", "blue"][at]);
        }
        if self.luminance > 1.05 {
            return "Lower the brightness".into();
        }
        "On target".into()
    }
}

/// What apps list the profile as.
fn profile_title(display: &str, taken_at: u64, zone: TimeZone) -> String {
    let when = i64::try_from(taken_at)
        .ok()
        .and_then(|s| Timestamp::from_second(s).ok())
        .map(|at| at.to_zoned_datetime(zone).strftime(" %Y-%m-%d %H:%M").to_string());
    format!("{display} (Meridian{})", when.unwrap_or_default())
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
fn compare(measured: &[Sample], predicted: &[Xyz]) -> Vec<Checked> {
    let Some(white) = measured.first().map(|m| m.xyz) else {
        return Vec::new();
    };
    let relative = |c: Xyz| Xyz::new(c.x / white.y, c.y / white.y, c.z / white.y);
    let reference = relative(white);
    let pairs = measured.iter().zip(predicted);
    pairs
        .map(|(m, &wanted)| {
            let measured = relative(m.xyz);
            Checked {
                wanted,
                measured,
                delta_e: delta_e2000(measured.to_lab(reference), wanted.to_lab(reference)),
            }
        })
        .collect()
}

fn accuracy(checked: &[Checked]) -> Accuracy {
    Accuracy {
        average: checked.iter().map(|c| c.delta_e).sum::<f64>() / checked.len().max(1) as f64,
        worst: checked.iter().map(|c| c.delta_e).fold(0.0, f64::max),
    }
}

/// Full red, green and blue, where they were among the patches.
fn primaries(samples: &[Sample]) -> Option<[Xyz; 3]> {
    let of = |rgb| samples.iter().find(|s| s.rgb == rgb).map(|s| s.xyz);
    Some([of([255, 0, 0])?, of([0, 255, 0])?, of([0, 0, 255])?])
}

/// What a step takes, and everything after it: on this display, then on those queued.
fn work(plan: &Plan, step: &Step, queued: usize) -> (Work, Later) {
    let calibrating = plan.kind == Kind::Calibration;
    let checks = CHECK_PATCHES.len() as f64 * usual::CHECK;
    let patches = argyll::patch_count(plan.patches) as f64 * usual::PATCH;
    let (adjust, profile, patches) = if calibrating {
        (usual::ADJUST, usual::PROFILE, patches)
    } else {
        (0.0, 0.0, 0.0)
    };
    let rest = |done: usize, total: usize| total.saturating_sub(done + 1) as f64;
    let (work, fixed, readings) = match *step {
        Step::Place { .. } | Step::Zero { .. } => (Work::Waiting, usual::START + adjust + profile, patches + checks),
        Step::Starting => (Work::Fixed(usual::START), adjust + profile, patches + checks),
        Step::Adjust => (Work::Fixed(adjust), profile, patches + checks),
        Step::Guide(_) => (Work::Waiting, profile, patches + checks),
        Step::Measure { done, total, .. } => (
            Work::Readings(usual::PATCH),
            profile,
            rest(done, total) * usual::PATCH + checks,
        ),
        Step::Profile => (Work::Fixed(profile), 0.0, checks),
        Step::Verify { done, total, .. } => (Work::Readings(usual::CHECK), 0.0, rest(done, total) * usual::CHECK),
    };
    let queued = queued as f64;
    let later = Later {
        fixed: fixed + queued * (usual::START + adjust + profile),
        readings: readings + queued * (patches + checks),
    };
    (work, later)
}

impl Session<'_> {
    fn check_cancel(&self) -> Result<()> {
        if self.ch.cancel.load(Ordering::Relaxed) {
            bail!("canceled");
        }
        Ok(())
    }

    /// Reports the step, with the progress of the whole run as it begins.
    fn step(&mut self, step: Step) -> Result<Progress> {
        self.check_cancel()?;
        let (work, later) = work(self.plan, &step, self.queued);
        let progress = self.pace.next(Instant::now(), work, later);
        let display = self.current;
        self.ch
            .events
            .send(Event::Step {
                display,
                step,
                progress,
            })
            .context("the window closed")?;
        Ok(progress)
    }

    /// Run before each batch of patches: stops when a color tool has tinted the display since
    /// the last look, or when something other than Meridian changed its brightness.
    fn guard(&mut self, station: &mut Station) -> Result<()> {
        let index = self.current;
        let name = &self.plan.displays[index].name;
        if let Tint::Tinted(text) = tint::check(self.ramps[index].as_mut(), name) {
            bail!(text);
        }
        if let Some(Ok(now)) = station.control.as_mut().map(|c| c.get(Vcp::Brightness)) {
            match self.brightness.insert(index, now) {
                Some(was) if was != now => bail!(
                    "The brightness of {name} changed from {was} to {now} during the run. {}",
                    "The brightness keys or a brightness applet most likely did it. Leave them alone while measuring."
                ),
                _ => {}
            }
        }
        Ok(())
    }

    /// Takes the brightness Meridian just set as the one to hold.
    fn hold_brightness(&mut self, station: &mut Station) {
        let now = station.control.as_mut().map(|c| c.get(Vcp::Brightness));
        match now {
            Some(Ok(now)) => drop(self.brightness.insert(self.current, now)),
            _ => drop(self.brightness.remove(&self.current)),
        }
    }

    fn scene(&self, rgb: [u8; 3], title: &str, detail: &str) -> Scene {
        Scene {
            rgb,
            title: title.into(),
            detail: detail.into(),
            ..Scene::default()
        }
    }

    /// Takes displays in turn. When matching finds one that cannot reach the brightness the
    /// earlier ones were set to, those go around again at the lower one.
    fn displays(
        &mut self,
        rig: &mut dyn Rig,
        work: &Path,
        snapshots: &mut Vec<(usize, Snapshot)>,
    ) -> Result<Vec<Finished>> {
        let mut queue: VecDeque<usize> = (0..self.plan.displays.len()).collect();
        // The others are aimed at what it reaches, so the one that looked right goes first.
        let first = self.alike.values().next().map(|p| p.beside.clone());
        queue
            .make_contiguous()
            .sort_by_key(|i| first.as_ref() != Some(&self.plan.displays[*i].key));
        let mut capabilities: Vec<DisplayCapability> = Vec::new();
        let mut finished: Vec<Finished> = Vec::new();
        while let Some(index) = queue.pop_front() {
            self.current = index;
            self.queued = queue.len();
            let display = &self.plan.displays[index];
            let target = shared_target(self.plan.target, &capabilities).target;
            let (mut station, mut meter, white) = self.place(rig, display)?;
            self.before.entry(index).or_insert(white);
            if self.plan.kind == Kind::Check {
                finished.push(self.check(index, &mut station, &mut meter)?);
                continue;
            }
            let (white, max, aim) = self.adjust(index, &mut station, &mut meter, target, snapshots)?;
            self.hold_brightness(&mut station);
            self.reached.insert(display.key.clone(), white);
            // How much brighter than the others this one must read to look like them.
            let brighter = aim.luminance / target.luminance;
            let mut target = Target {
                luminance: target.luminance,
                ..aim
            };
            if self.plan.matching {
                capabilities.retain(|c| c.id != display.key);
                capabilities.push(DisplayCapability {
                    id: display.key.clone(),
                    max_luminance: max / brighter,
                });
                // Within 2% two displays look equally bright.
                let shared = shared_target(self.plan.target, &capabilities).target;
                if shared.luminance < target.luminance * 0.98 {
                    // Before those still to come, which may be aimed at what these reach.
                    for f in finished.drain(..).rev() {
                        queue.push_front(f.index);
                    }
                    self.queued = queue.len();
                    target.luminance = shared.luminance;
                }
            }
            target.luminance *= brighter;
            finished.push(self.characterize(index, &mut station, &mut meter, target, white, work)?);
        }
        finished.sort_by_key(|f| f.index);
        Ok(finished)
    }

    /// Asks for the meter to be put on the display, and covers the display only once the user
    /// says it is there. Asks again when the meter cannot be found there.
    fn place(&mut self, rig: &mut dyn Rig, display: &DisplayPlan) -> Result<(Station, Box<dyn Meter>, Xyz)> {
        let mut trouble = None;
        // A meter that has found its zero is kept, so it need not do that again.
        let mut zeroed = None;
        if self.plan.zero_first {
            self.step(Step::Starting)?;
            match self.start_meter(rig, display)? {
                Some((meter, _)) => zeroed = Some(meter),
                None => trouble = Some(Trouble::NoMeter),
            }
        }
        loop {
            self.wait_for_continue(Step::Place { trouble })?;
            self.step(Step::Starting)?;
            let (mut meter, keep) = match zeroed.take() {
                Some(meter) => (meter, true),
                None => match self.start_meter(rig, display)? {
                    Some((meter, false)) => (meter, false),
                    Some((meter, true)) => {
                        // Finding its zero took it off the display.
                        (zeroed, trouble) = (Some(meter), None);
                        continue;
                    }
                    None => {
                        trouble = Some(Trouble::NoMeter);
                        continue;
                    }
                },
            };
            let mut station = rig.open(display)?;
            match self.find_meter(&mut station, &mut meter) {
                Ok(Some(white)) => return Ok((station, meter, white)),
                Ok(None) => {
                    trouble = Some(Trouble::NotSeen);
                    zeroed = keep.then_some(meter);
                }
                // It may have been unplugged to move it, after it found its zero.
                Err(e) if keep && e.is::<MeterError>() => {
                    self.check_cancel()?;
                    trouble = Some(Trouble::NoMeter);
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// The meter, and whether it had to find its zero. `None` when it does not answer.
    fn start_meter(&mut self, rig: &mut dyn Rig, display: &DisplayPlan) -> Result<Option<(Box<dyn Meter>, bool)>> {
        let mut zeroed = false;
        let started = rig.meter(display, &mut |how, failed| {
            zeroed = true;
            let how = how.clone();
            let ready = self.wait_for_continue(Step::Zero { how, failed });
            ready
                .and_then(|()| self.step(Step::Starting))
                .map(|_| ())
                .map_err(|e| MeterError::Failed(e.to_string()))
        });
        self.check_cancel()?;
        Ok(started.ok().map(|meter| (meter, zeroed)))
    }

    fn wait_for_continue(&mut self, step: Step) -> Result<()> {
        // A press from before the question is not an answer to it.
        while self.ch.commands.try_recv().is_ok() {}
        self.step(step)?;
        loop {
            match self.ch.commands.recv_timeout(Duration::from_millis(100)) {
                Ok(Command::Continue) => return Ok(()),
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => bail!("the window closed"),
            }
            self.check_cancel()?;
        }
    }

    /// The display's white, if the readings follow what it shows.
    fn find_meter(&mut self, station: &mut Station, meter: &mut Box<dyn Meter>) -> Result<Option<Xyz>> {
        let scene = |level: u8| self.scene([level; 3], "Looking for the meter", "Esc stops");
        for _ in 0..2 {
            self.check_cancel()?;
            station.screen.show(scene(255))?;
            let first = meter.read()?.y;
            if first < LIT {
                continue;
            }
            station.screen.show(scene(128))?;
            let gray = meter.read()?.y;
            station.screen.show(scene(255))?;
            let again = meter.read()?;
            if gray < again.y * 0.6 && (first - again.y).abs() < again.y * 0.03 {
                return Ok(Some(again));
            }
        }
        Ok(None)
    }

    /// Brings the display to the target. Returns its white and the most it can reach.
    /// Brings the display to the target, or to what looks the same as a display that is done.
    /// Returns its white, the brightest it can be, and what was aimed for.
    fn adjust(
        &mut self,
        index: usize,
        station: &mut Station,
        meter: &mut Box<dyn Meter>,
        target: Target,
        snapshots: &mut Vec<(usize, Snapshot)>,
    ) -> Result<(Xyz, f64, Target)> {
        let progress = self.step(Step::Adjust)?;
        let mut scene = self.scene(
            [255; 3],
            "Adjusting brightness and color",
            "Esc stops and puts your settings back",
        );
        scene.progress = Some(progress);
        station.screen.show(scene)?;
        let Some(control) = station.control.as_mut() else {
            let (white, max) = self.guide(station, meter, target)?;
            return Ok((white, max, target));
        };
        if !snapshots.iter().any(|(i, _)| *i == index) {
            // A monitor without all of these controls is adjusted by hand.
            let (dir, display) = (&self.plan.dirs.recovery, &self.plan.displays[index]);
            if capture(control, index, display, dir, snapshots)?.is_none() {
                let (white, max) = self.guide(station, meter, target)?;
                return Ok((white, max, target));
            }
        }
        let slot = snapshots.iter().find(|(i, _)| *i == index).and_then(|(_, s)| s.slot());
        let key = &self.plan.displays[index].key;
        let stood = self.alike.iter().find_map(|(moved, pair)| match () {
            () if moved == key => Some(pair.state),
            () if pair.beside == *key => Some(pair.beside_state),
            () => None,
        });
        if let Some(stood) = stood
            && !self.seen.contains_key(key)
            && let Some(white) = white_at(control, meter, stood, slot)?
        {
            self.seen.insert(key.clone(), white);
        }
        let target = self.looks_alike(key, target).unwrap_or(target);
        // An sRGB mode limits the gamut inside the monitor, but fixes its own white.
        if target.gamut == Gamut::Srgb {
            control.set(Vcp::Preset, SRGB_PRESET)?;
            if control.get(Vcp::Preset)? == SRGB_PRESET {
                let l = adjust_luminance(control, meter, target.luminance, 100)?;
                return Ok((l.measured, l.max, target));
            }
        }
        let Some(slot) = slot else {
            let (white, max) = self.guide(station, meter, target)?;
            return Ok((white, max, target));
        };
        control.set(Vcp::Preset, slot.preset)?;
        let r = adjust_display(
            control,
            meter,
            target.white,
            target.luminance,
            true,
            WhiteConfig::default(),
        )?;
        Ok((r.measured, r.luminance.max, target))
    }

    /// The target for a display that was matched by eye with one that is done: what that one
    /// reads now, with the difference there was when the two looked the same.
    fn looks_alike(&self, display: &str, target: Target) -> Option<Target> {
        let beside = &self.alike.get(display)?.beside;
        let (done, stood) = (self.reached.get(beside)?, self.seen.get(beside)?);
        let this = self.seen.get(display)?;
        let aim = Xyz::new(
            done.x * this.x / stood.x,
            done.y * this.y / stood.y,
            done.z * this.z / stood.z,
        );
        Some(Target {
            white: aim.chromaticity(),
            luminance: aim.y,
            ..target
        })
    }

    /// For displays Meridian cannot control: live readings while the user turns the knobs.
    fn guide(&mut self, station: &mut Station, meter: &mut Box<dyn Meter>, target: Target) -> Result<(Xyz, f64)> {
        // Presses left over from the display before this one.
        while self.ch.commands.try_recv().is_ok() {}
        station.screen.confirmed();
        loop {
            let xyz = meter.read()?;
            let balance = balance(xyz, target);
            let [r, g, b] = balance.rgb.map(|c| c * 100.0);
            // The patch may cover the window, so it says everything the window does.
            let title = format!(
                "{} (red {r:.0}%, green {g:.0}%, blue {b:.0}%, brightness {:.0}%)",
                balance.advice(),
                balance.luminance * 100.0
            );
            self.step(Step::Guide(balance))?;
            let scene = self.scene([255; 3], &title, "Enter when every value is near 100%. Esc stops");
            station.screen.show(scene)?;
            if station.screen.confirmed() {
                return Ok((xyz, xyz.y));
            }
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
        step: impl Fn(usize, usize, [u8; 3]) -> Step,
    ) -> Result<Vec<Sample>> {
        self.guard(station)?;
        let total = patches.len();
        let mut samples = Vec::with_capacity(total);
        for (done, &rgb) in patches.iter().enumerate() {
            let progress = self.step(step(done, total, rgb))?;
            let mut scene = self.scene(rgb, title, "Esc stops");
            scene.progress = Some(progress);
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
        let patches = argyll::patches(&dir, self.plan.patches, &self.ch.cancel)?;
        let total = patches.len();
        let samples = self.measure(station, meter, &patches, "Measuring", |done, total, patch| {
            Step::Measure { done, total, patch }
        })?;

        self.step(Step::Profile)?;
        let kind = match self.plan.goal {
            Goal::Vivid | Goal::Accurate => ProfileKind::Matrix,
            Goal::Photo | Goal::Print => ProfileKind::Table,
        };
        let taken_at = now();
        let title = profile_title(&display.name, taken_at, TimeZone::system());
        let profile = argyll::profile(&dir, &samples, kind, &title, &self.ch.cancel)?;
        let installed = self
            .plan
            .dirs
            .profiles
            .join(format!("meridian-{}-{taken_at}.icc", display.key));
        let (_, checked) = self.verify(station, meter, &profile)?;

        let (preset, brightness, gains) = settings(station);
        let others = self.plan.displays.iter().filter(|d| d.key != display.key);
        let record = Record {
            taken_at,
            kind: Kind::Calibration,
            goal: self.plan.goal,
            target,
            white,
            before: self.before.get(&index).copied(),
            delta_uv: white.chromaticity().delta_uv(target.white),
            accuracy: accuracy(&checked),
            checked,
            primaries: primaries(&samples),
            preset,
            brightness,
            gains,
            profile: installed,
            meter_type: display.meter_type.clone(),
            patches: total,
            // An sRGB mode keeps its own white, so there only the brightness followed.
            as_seen: preset != Some(SRGB_PRESET) && self.looks_alike(&display.key, target).is_some(),
            matched_with: if self.plan.matching {
                others.map(|d| d.name.clone()).collect()
            } else {
                Vec::new()
            },
        };
        Ok(Finished { index, record, profile })
    }

    fn verify(
        &mut self,
        station: &mut Station,
        meter: &mut Box<dyn Meter>,
        profile: &Path,
    ) -> Result<(Xyz, Vec<Checked>)> {
        let predicted = argyll::predict(profile, &CHECK_PATCHES)?;
        let measured = self.measure(station, meter, &CHECK_PATCHES, "Checking", |done, total, patch| {
            Step::Verify { done, total, patch }
        })?;
        Ok((measured[0].xyz, compare(&measured, &predicted)))
    }

    /// Measures the display against the profile and target of its last calibration.
    fn check(&mut self, index: usize, station: &mut Station, meter: &mut Box<dyn Meter>) -> Result<Finished> {
        let display = &self.plan.displays[index];
        let state = station.control.as_mut().and_then(|c| PanelState::read(c).ok());
        let history = store::history(&self.plan.dirs.data, &display.key);
        let last = store::calibration_for(&history, state.as_ref())
            .context("this display has not been calibrated yet")?
            .clone();
        let (white, checked) = self.verify(station, meter, &last.profile)?;
        let (preset, brightness, gains) = settings(station);
        let record = Record {
            taken_at: now(),
            kind: Kind::Check,
            white,
            before: None,
            delta_uv: white.chromaticity().delta_uv(last.target.white),
            accuracy: accuracy(&checked),
            checked,
            // A check does not measure them, and they may have drifted.
            primaries: None,
            preset,
            brightness,
            gains,
            meter_type: display.meter_type.clone(),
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
            match self.ch.commands.recv_timeout(Duration::from_millis(100)) {
                Ok(Command::Keep) => break,
                Ok(Command::Undo) => return Ok(Ending::Undone),
                Ok(Command::Continue) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => bail!("the window closed"),
            }
            // After the answer, so that Keep counts even if the window closes right away.
            self.check_cancel()?;
        }
        let mut added = Vec::new();
        let kept = self.keep(&finished, &mut added);
        if kept.is_err() {
            // The monitors go back too, so nothing may say they are calibrated.
            for file in added {
                let _ = fs::remove_file(file);
            }
        }
        kept.map(|()| Ending::Kept)
    }

    /// Installs the profiles and stores the results, listing every new file in `added`.
    fn keep(&self, finished: &[Finished], added: &mut Vec<PathBuf>) -> Result<()> {
        let data = &self.plan.dirs.data;
        for f in finished {
            let key = &self.plan.displays[f.index].key;
            let raw = data.join(key).join(format!("{:012}.ti3", f.record.taken_at));
            install(&f.profile.with_extension("ti3"), &raw, added).context("could not store the measurements")?;
            install(&f.profile, &f.record.profile, added).context("could not install the profile")?;
        }
        for f in finished {
            added.push(store::add(data, &self.plan.displays[f.index].key, &f.record)?);
        }
        Ok(())
    }
}

/// The white of a monitor set as it once was. `None` when it cannot be set that way: `slot`
/// is the one preset whose gains can be written and put back.
fn white_at(
    control: &mut Box<dyn MonitorControl>,
    meter: &mut Box<dyn Meter>,
    state: PanelState,
    slot: Option<UserSlot>,
) -> Result<Option<Xyz>> {
    let contrast = control.get(Vcp::Contrast)?;
    control.set(Vcp::Preset, state.preset)?;
    if slot.is_some_and(|s| s.preset == state.preset) {
        control.set_gains(state.gains)?;
    }
    control.settle();
    control.set(Vcp::Brightness, state.brightness)?;
    control.set(Vcp::Contrast, state.contrast)?;
    let same = PanelState::read(control)?.looks_like(&state);
    let white = if same { Some(meter.read()?) } else { None };
    control.set(Vcp::Contrast, contrast)?;
    // What follows may leave this preset alone, and then it must hold what it held before.
    if let Some(slot) = slot.filter(|s| s.preset == state.preset) {
        control.set_gains(slot.gains)?;
    }
    Ok(white)
}

/// Copies a file so that the new name never holds part of it.
fn install(from: &Path, to: &Path, added: &mut Vec<PathBuf>) -> std::io::Result<()> {
    if let Some(dir) = to.parent() {
        fs::create_dir_all(dir)?;
    }
    let partial = to.with_extension("partial");
    added.push(partial.clone());
    fs::copy(from, &partial)?;
    fs::File::open(&partial)?.sync_all()?;
    fs::rename(&partial, to)?;
    added.push(to.to_path_buf());
    Ok(())
}

/// The preset, brightness and gains a display is set to, where it can tell.
fn settings(station: &mut Station) -> (Option<u16>, Option<u16>, Option<[u16; 3]>) {
    match station.control.as_mut() {
        Some(c) => (c.get(Vcp::Preset).ok(), c.get(Vcp::Brightness).ok(), c.gains().ok()),
        None => (None, None, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeRig;
    use meridian_core::color::D65;
    use std::sync::mpsc::channel;
    use std::thread::JoinHandle;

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
            as_seen: true,
            displays: rig.displays(),
            patches: 60,
            zero_first: false,
            dirs,
        }
    }

    /// A user at the window: puts the meter in place whenever asked, presses Continue at the
    /// `after`th guide reading and gives `answer` at the review. Returns what was shown.
    fn user(inbox: Receiver<Event>, answers: Sender<Command>, after: usize, answer: Command) -> JoinHandle<Vec<Event>> {
        std::thread::spawn(move || {
            let (mut seen, mut guides) = (Vec::new(), 0);
            for event in inbox {
                match &event {
                    Event::Step {
                        step: Step::Place { .. } | Step::Zero { .. },
                        ..
                    } => {
                        // A double click, whose second press must not count for anything else.
                        let _ = answers.send(Command::Continue);
                        let _ = answers.send(Command::Continue);
                    }
                    Event::Step {
                        step: Step::Guide(_), ..
                    } => {
                        guides += 1;
                        if guides == after {
                            let _ = answers.send(Command::Continue);
                        }
                    }
                    Event::Review(_) => drop(answers.send(answer)),
                    Event::Step { .. } | Event::Notice(_) => {}
                }
                seen.push(event);
            }
            seen
        })
    }

    /// Runs a plan, answering the review with `answer`.
    fn play(mut rig: FakeRig, plan: Plan, answer: Command, cancel_at: Option<usize>) -> Run {
        let (events, inbox) = channel();
        let (answers, commands) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        rig.cancel_after_scenes(cancel_at, cancel.clone());
        let ch = Channels {
            events,
            commands,
            cancel,
        };
        let user = user(inbox, answers, usize::MAX, answer);
        let result = run(&plan, &mut rig, &ch);
        drop(ch);
        Run {
            result,
            events: user.join().unwrap(),
            dirs: plan.dirs,
            rig,
        }
    }

    fn installed(dirs: &Dirs) -> usize {
        fs::read_dir(&dirs.profiles).map_or(0, |d| d.count())
    }

    #[test]
    fn nothing_is_covered_until_the_user_says_the_meter_is_in_place() {
        let mut rig = FakeRig::two_displays();
        let p = plan(&rig, Goal::Vivid, dirs("place"));
        let (events, inbox) = channel();
        let (answers, commands) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let ch = Channels {
            events,
            commands,
            cancel: cancel.clone(),
        };
        // Anything but Continue is not a yes, and neither is a press from before the question.
        answers.send(Command::Continue).unwrap();
        let user = std::thread::spawn(move || {
            let first = inbox.recv().unwrap();
            answers.send(Command::Keep).unwrap();
            std::thread::sleep(Duration::from_millis(400));
            cancel.store(true, Ordering::Relaxed);
            (first, inbox.iter().count())
        });
        assert_eq!(run(&p, &mut rig, &ch).unwrap(), Ending::Canceled);
        drop(ch);
        let (first, more) = user.join().unwrap();
        assert!(
            matches!(
                first,
                Event::Step {
                    display: 0,
                    step: Step::Place { trouble: None },
                    ..
                }
            ),
            "{first:?}"
        );
        assert_eq!((more, rig.times_covered()), (0, 0));
        let _ = fs::remove_dir_all(p.dirs.data.parent().unwrap());
    }

    /// The questions about the meter, in order, with whether each follows a failure.
    fn questions(run: &Run) -> Vec<(&'static str, bool)> {
        let of = |e: &Event| match e {
            Event::Step {
                step: Step::Place { trouble },
                ..
            } => Some(("place", trouble.is_some())),
            Event::Step {
                step: Step::Zero { failed, .. },
                ..
            } => Some(("zero", *failed)),
            _ => None,
        };
        run.events.iter().filter_map(of).collect()
    }

    #[test]
    fn a_meter_finds_its_zero_once_for_each_display_and_is_put_in_place_after() {
        let (zero, place) = (("zero", false), ("place", false));
        let (zero_again, place_again) = (("zero", true), ("place", true));
        for (zero_first, missed, expected) in [
            (true, 0, vec![zero, zero_again, place]),
            (false, 0, vec![place, zero, zero_again, place]),
            // Not finding the meter on the display is no reason to find its zero again.
            (true, 2, vec![zero, zero_again, place, place_again]),
        ] {
            let rig = FakeRig::two_displays();
            rig.zero_tries(2);
            rig.misplace_meter_for(missed, 0.0);
            let mut p = plan(&rig, Goal::Vivid, dirs(&format!("zero-{zero_first}-{missed}")));
            p.displays.truncate(1);
            p.zero_first = zero_first;
            let run = play(rig, p, Command::Undo, None);
            assert_eq!(*run.result.as_ref().unwrap(), Ending::Undone);
            assert_eq!(questions(&run), expected, "{zero_first} {missed}");
        }
    }

    #[test]
    fn a_meter_lost_around_its_zeroing_is_asked_for_and_zeroed_again() {
        let (zero, place, lost) = (("zero", false), ("place", false), ("place", true));
        type Setup = fn(&FakeRig);
        let cases: [(bool, Setup, Vec<_>); 2] = [
            (false, |r| r.unplug_meter_for(1), vec![place, lost, zero, place]),
            (true, |r| r.lose_next_reading(), vec![zero, place, lost, zero, place]),
        ];
        for (zero_first, setup, expected) in cases {
            let rig = FakeRig::two_displays();
            rig.zero_tries(1);
            setup(&rig);
            let mut p = plan(&rig, Goal::Vivid, dirs(&format!("lost-{zero_first}")));
            p.displays.truncate(1);
            p.zero_first = zero_first;
            let run = play(rig, p, Command::Undo, None);
            assert_eq!(*run.result.as_ref().unwrap(), Ending::Undone);
            assert_eq!(questions(&run), expected, "{zero_first}");
        }
    }

    #[test]
    fn a_meter_that_is_not_there_is_asked_for_again() {
        type Setup = fn(&FakeRig);
        let cases: [(&str, Setup, Trouble); 3] = [
            ("dark", |r| r.misplace_meter_for(2, 0.4), Trouble::NotSeen),
            // On the other display, which keeps its light whatever this one shows.
            ("lit", |r| r.misplace_meter_for(6, 100.0), Trouble::NotSeen),
            ("unplugged", |r| r.unplug_meter_for(1), Trouble::NoMeter),
        ];
        for (name, setup, expected) in cases {
            let rig = FakeRig::two_displays();
            setup(&rig);
            let mut p = plan(&rig, Goal::Vivid, dirs(name));
            p.displays.truncate(1);
            let run = play(rig, p, Command::Undo, None);
            assert_eq!(*run.result.as_ref().unwrap(), Ending::Undone, "{name}");
            let places = run.events.iter().filter_map(|e| match e {
                Event::Step {
                    step: Step::Place { trouble },
                    ..
                } => Some(*trouble),
                _ => None,
            });
            assert_eq!(places.collect::<Vec<_>>(), [None, Some(expected)], "{name}");
        }
    }

    #[test]
    fn the_estimate_counts_the_work_there_really_is() {
        let rig = FakeRig::two_displays();
        let mut p = plan(&rig, Goal::Vivid, dirs("estimate"));
        p.patches = 100;
        let place = Step::Place { trouble: None };
        // 15 s start, 55 s adjust, 2 s profile; 100 patches of 4.6 s and 16 checks of 3.2 s.
        let near = |got: Later, fixed: f64, readings: f64| {
            assert!(
                (got.fixed - fixed).abs() < 1e-9 && (got.readings - readings).abs() < 1e-9,
                "{got:?}"
            );
        };
        let (now, later) = work(&p, &place, 0);
        assert_eq!(now, Work::Waiting);
        near(later, 72.0, 511.2);
        near(work(&p, &place, 2).1, 216.0, 1533.6);
        let halfway = Step::Measure {
            done: 49,
            total: 100,
            patch: [0; 3],
        };
        assert_eq!(work(&p, &halfway, 0).0, Work::Readings(4.6));
        near(work(&p, &halfway, 1).1, 74.0, 50.0 * 4.6 + 51.2 + 511.2);
        p.kind = Kind::Check;
        near(work(&p, &place, 0).1, 15.0, 51.2);
    }

    #[test]
    fn two_displays_end_up_matching_with_profiles_and_history() {
        let rig = FakeRig::two_displays();
        let p = plan(&rig, Goal::Photo, dirs("match"));
        let displays = p.displays.clone();
        let run = play(rig, p, Command::Keep, None);
        assert_eq!(*run.result.as_ref().unwrap(), Ending::Kept);
        let [a, b] = [0, 1].map(|i| run.rig.panel(i).with(|m| m.white()));
        assert!(a.chromaticity().delta_uv(b.chromaticity()) < 0.004, "{a:?} {b:?}");
        assert!((a.y - b.y).abs() < 4.0, "{a:?} {b:?}");
        assert!((a.y - 120.0).abs() < 4.0, "{a:?}");
        assert_eq!(installed(&run.dirs), 2);
        for d in displays {
            let h = store::history(&run.dirs.data, &d.key);
            assert_eq!(h.len(), 1);
            assert!(h[0].accuracy.is_good(), "{:?}", h[0].accuracy);
            assert!(h[0].profile.exists());
            assert_eq!(h[0].checked.len(), CHECK_PATCHES.len());
            assert!(h[0].primaries.is_some(), "no full red, green and blue were measured");
            assert_eq!(recovery::load(&run.dirs.recovery, &d).unwrap(), None);
        }
    }

    /// Records a match by eye of display `i` with the second one.
    fn matched_by_eye(rig: &FakeRig, i: usize, dirs: &Dirs, state: PanelState, beside_state: PanelState) {
        let displays = rig.displays();
        let eye = store::ByEye {
            taken_at: 1,
            beside: Some(displays[1].name.clone()),
            brightness: state.brightness,
            gains: Some(state.gains),
            pair: Some(Pair {
                beside: displays[1].key.clone(),
                beside_state,
                state,
            }),
        };
        store::add_by_eye(&dirs.data, &displays[i].key, &eye).unwrap();
    }

    fn user_2(brightness: u16, gains: [u16; 3]) -> PanelState {
        PanelState {
            preset: 0x0C,
            brightness,
            contrast: 75,
            gains,
        }
    }

    fn white_when(rig: &FakeRig, i: usize, state: PanelState) -> Xyz {
        rig.panel(i).with(|m| {
            let mut m = m.clone();
            (m.preset, m.brightness) = (state.preset, state.brightness);
            m.user_gains.insert(state.preset, state.gains);
            m.white()
        })
    }

    #[test]
    fn a_match_by_eye_carries_over_to_the_next_calibration() {
        // The last case needs more than the first display has, so the second one comes down.
        for (name, state, target, wanted) in [
            ("seen", user_2(60, [100, 90, 80]), 120.0, 120.0),
            ("seen-dim", user_2(100, [100, 90, 80]), 230.0, 0.0),
        ] {
            let rig = FakeRig::two_displays();
            let mut p = plan(&rig, Goal::Vivid, dirs(name));
            p.target.luminance = target;
            let beside = user_2(50, [100, 99, 100]);
            rig.panel(0).with(|m| m.contrast = 64);
            matched_by_eye(&rig, 0, &p.dirs, state, beside);
            let stood = [white_when(&rig, 0, state), white_when(&rig, 1, beside)];
            let displays = p.displays.clone();
            let run = play(rig, p, Command::Keep, None);
            assert_eq!(*run.result.as_ref().unwrap(), Ending::Kept);
            let now = [0, 1].map(|i| run.rig.panel(i).with(|m| m.white()));
            let ratio = |[a, b]: [Xyz; 2]| [a.x / b.x, a.y / b.y, a.z / b.z];
            for (is, was) in ratio(now).iter().zip(ratio(stood)) {
                assert!((is / was - 1.0).abs() < 0.04, "{name}: {now:?} {stood:?}");
            }
            assert!(now[1].chromaticity().delta_uv(D65) < 0.004, "{name}: {now:?}");
            if wanted > 0.0 {
                assert!((now[1].y - wanted).abs() < 4.0, "{name}: {now:?}");
            } else {
                assert!(now[1].y < target * 0.95, "{name}: {now:?}");
            }
            assert_eq!(run.rig.panel(0).with(|m| m.contrast), 64);
            for (d, as_seen) in displays.iter().zip([true, false]) {
                let h = store::history(&run.dirs.data, &d.key);
                assert_eq!(h[0].as_seen, as_seen);
                assert!(h[0].white_on_target(), "{name}: {:?}", h[0].delta_uv);
                let reached = h[0].white.y / h[0].target.luminance;
                assert!((reached - 1.0).abs() < 0.04, "{name}: {reached}");
            }
        }
    }

    #[test]
    fn a_dim_display_among_three_matched_by_eye_brings_the_others_down() {
        let rig = FakeRig::three_displays();
        rig.panel(0).with(|m| {
            for p in &mut m.primaries {
                *p = Xyz::new(p.x * 0.4, p.y * 0.4, p.z * 0.4);
            }
        });
        let p = plan(&rig, Goal::Vivid, dirs("seen-three"));
        let (beside, dim, third) = (
            user_2(20, [100, 99, 100]),
            user_2(90, [100, 95, 90]),
            user_2(60, [95, 100, 90]),
        );
        matched_by_eye(&rig, 0, &p.dirs, dim, beside);
        matched_by_eye(&rig, 2, &p.dirs, third, beside);
        let stood = [dim, beside, third];
        let stood = [0, 1, 2].map(|i| white_when(&rig, i, stood[i]));
        let run = play(rig, p, Command::Keep, None);
        assert_eq!(*run.result.as_ref().unwrap(), Ending::Kept);
        let now = [0, 1, 2].map(|i| run.rig.panel(i).with(|m| m.white()));
        for i in [0, 2] {
            let change = (now[i].y / now[1].y) / (stood[i].y / stood[1].y);
            assert!((change - 1.0).abs() < 0.04, "{i}: {now:?} {stood:?}");
        }
        assert!(now[1].y < 155.0, "{now:?}");
    }

    #[test]
    fn a_match_by_eye_leaves_no_gains_behind_in_the_srgb_mode() {
        let rig = FakeRig::two_displays();
        rig.panel(0).with(|m| m.user_gains.insert(0x0C, [88, 77, 66]));
        let gains = rig.panel(0).with(|m| m.user_gains.clone());
        let p = plan(&rig, Goal::Accurate, dirs("seen-srgb"));
        matched_by_eye(&rig, 0, &p.dirs, user_2(60, [100, 90, 80]), user_2(50, [100, 99, 100]));
        let wide = p.displays[0].key.clone();
        let run = play(rig, p, Command::Keep, None);
        assert_eq!(*run.result.as_ref().unwrap(), Ending::Kept);
        assert_eq!(run.rig.panel(0).with(|m| m.preset), SRGB_PRESET);
        assert_eq!(run.rig.panel(0).with(|m| m.user_gains.clone()), gains);
        // Its white could not follow, so nothing may say that it did.
        assert!(!store::history(&run.dirs.data, &wide)[0].as_seen);
    }

    #[test]
    fn a_match_by_eye_is_left_alone_when_it_is_not_wanted() {
        let rig = FakeRig::two_displays();
        let mut p = plan(&rig, Goal::Vivid, dirs("unseen"));
        p.as_seen = false;
        matched_by_eye(&rig, 0, &p.dirs, user_2(60, [100, 90, 80]), user_2(50, [100, 99, 100]));
        let run = play(rig, p, Command::Keep, None);
        let [a, b] = [0, 1].map(|i| run.rig.panel(i).with(|m| m.white()));
        assert!(a.chromaticity().delta_uv(b.chromaticity()) < 0.004, "{a:?} {b:?}");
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
        // The first display goes around again, and the bar still never moves back.
        let reports: Vec<Progress> = run
            .events
            .iter()
            .filter_map(|e| match e {
                Event::Step { progress, .. } => Some(*progress),
                Event::Review(_) | Event::Notice(_) => None,
            })
            .collect();
        let shown: Vec<f32> = reports.iter().map(|p| p.fraction(p.begun())).collect();
        assert!(shown.is_sorted(), "{shown:?}");
        // Twice on the first display, once on the second, each asked for.
        let asked = run.events.iter().filter_map(|e| match e {
            Event::Step {
                display,
                step: Step::Place { trouble: None },
                ..
            } => Some(*display),
            _ => None,
        });
        assert_eq!(asked.collect::<Vec<_>>(), [0, 1, 0]);
        let last = reports.last().unwrap();
        let end = last.fraction(last.begun() + Duration::from_secs(60));
        assert!(end > 0.999, "ends at {end}");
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
            let ending = run.result.as_ref().ok();
            let expected = [("undo", Ending::Undone), ("cancel", Ending::Canceled)];
            let expected = expected.iter().find(|(n, _)| *n == name).map(|(_, e)| e);
            assert_eq!(ending, expected, "{name}: {:?}", run.result);
            let after = [0, 1].map(|i| run.rig.panel(i).with(|m| m.state()));
            assert_eq!(after, before, "{name}");
            assert_eq!(installed(&run.dirs), 0, "{name}");
            let left = fs::read_dir(&run.dirs.recovery).map_or(0, |d| d.count());
            assert_eq!(left, 0, "{name} left a recovery file");
        }
    }

    #[test]
    fn a_calibration_saves_how_the_displays_were_and_a_check_does_not() {
        let rig = FakeRig::two_displays();
        let state = |rig: &FakeRig, i: usize| PanelState::read(&mut rig.panel(i).control()).unwrap();
        let before = [0, 1].map(|i| state(&rig, i));
        let p = plan(&rig, Goal::Vivid, dirs("setup-before"));
        let run = play(rig, p.clone(), Command::Keep, None);
        assert_eq!(*run.result.as_ref().unwrap(), Ending::Kept);
        let saved = crate::setup::load(&run.dirs.data).unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!([0, 1].map(|i| saved[0].displays[&p.displays[i].key]), before);
        assert_ne!([0, 1].map(|i| state(&run.rig, i)), before);
        fs::remove_file(run.dirs.data.join("setups.json")).unwrap();
        let check = Plan {
            kind: Kind::Check,
            ..p.clone()
        };
        let checked = play(FakeRig::two_displays(), check, Command::Keep, None);
        assert_eq!(*checked.result.as_ref().unwrap(), Ending::Kept);
        assert!(crate::setup::load(&checked.dirs.data).unwrap().is_empty());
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

    /// Blue cut to 40% and green to 75% on 256 entries, about what 3000 K does.
    fn warm_ramp() -> crate::tint::Ramp {
        let [r, g, b] = crate::tint::straight(256);
        [
            r,
            g.iter().map(|&v| v / 4 * 3).collect(),
            b.iter().map(|&v| v / 5 * 2).collect(),
        ]
    }

    #[test]
    fn a_tinted_display_stops_the_run_before_anything_is_written() {
        let rig = FakeRig::two_displays();
        rig.tint(1, warm_ramp());
        let before = (rig.panel(0).with(|m| m.state()), rig.panel(1).with(|m| m.state()));
        let p = plan(&rig, Goal::Vivid, dirs("tinted"));
        let run = play(rig, p, Command::Keep, None);
        let text = format!("{:#}", run.result.as_ref().unwrap_err());
        assert_eq!(
            text,
            "Standard display is tinted by Night Light or another color tool. Turn it off to measure."
        );
        assert_eq!(run.rig.times_covered(), 0);
        assert!(
            !run.dirs.recovery.exists(),
            "a snapshot means a monitor write was prepared"
        );
        assert_eq!(
            before,
            (
                run.rig.panel(0).with(|m| m.state()),
                run.rig.panel(1).with(|m| m.state())
            )
        );
        assert!(run.events.is_empty());
    }

    #[test]
    fn an_identity_table_lets_the_run_through() {
        let rig = FakeRig::two_displays();
        rig.tint(0, crate::tint::straight(1024));
        let p = plan(&rig, Goal::Vivid, dirs("clear"));
        let run = play(rig, p, Command::Keep, None);
        assert_eq!(run.result.as_ref().unwrap(), &Ending::Kept);
    }

    #[test]
    fn a_table_that_cannot_be_read_warns_and_the_run_goes_on() {
        let rig = FakeRig::two_displays();
        rig.hide_ramp(0);
        let p = plan(&rig, Goal::Vivid, dirs("hidden"));
        let run = play(rig, p, Command::Keep, None);
        assert_eq!(run.result.as_ref().unwrap(), &Ending::Kept);
        let notices: Vec<&String> = run
            .events
            .iter()
            .filter_map(|e| match e {
                Event::Notice(t) => Some(t),
                _ => None,
            })
            .collect();
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(notices[0].starts_with("Could not check whether Wide-gamut display is tinted"));
    }

    #[test]
    fn a_tint_turned_on_between_batches_stops_the_run_and_puts_settings_back() {
        let rig = FakeRig::two_displays();
        let before = rig.panel(0).with(|m| m.state());
        // Turned on while the first batch of patches is shown.
        rig.tint_after_scenes(5, 0, warm_ramp());
        let p = plan(&rig, Goal::Vivid, dirs("later-tint"));
        let run = play(rig, p, Command::Keep, None);
        let text = format!("{:#}", run.result.as_ref().unwrap_err());
        assert!(text.starts_with("Wide-gamut display is tinted"), "{text}");
        assert_eq!(before, run.rig.panel(0).with(|m| m.state()));
    }

    #[test]
    fn brightness_changed_by_another_tool_mid_run_ends_it_with_settings_back() {
        let rig = FakeRig::two_displays();
        let before = rig.panel(0).with(|m| m.state());
        // Shortly into the first batch of patches, as a brightness key would.
        rig.change_brightness_after_scenes(5, 40);
        let p = plan(&rig, Goal::Vivid, dirs("bright"));
        let run = play(rig, p, Command::Keep, None);
        let text = format!("{:#}", run.result.as_ref().unwrap_err());
        assert!(
            text.starts_with("The brightness of Wide-gamut display changed from "),
            "{text}"
        );
        assert!(
            text.ends_with(concat!(
                "to 40 during the run. ",
                "The brightness keys or a brightness applet most likely did it. Leave them alone while measuring."
            )),
            "{text}"
        );
        assert_eq!(before, run.rig.panel(0).with(|m| m.state()), "settings are back");
    }

    #[test]
    fn display_without_control_is_guided_until_continue() {
        let mut rig = FakeRig::two_displays();
        rig.remove_control(0);
        let mut p = plan(&rig, Goal::Vivid, dirs("guide"));
        p.displays.truncate(1);
        // A press left over from before must not count.
        let (result, guides) = guided(&p, &mut rig, 3, Command::Keep);
        result.unwrap();
        assert!(guides.len() >= 3, "ended after {} readings", guides.len());
        // The simulated panel starts too green and too bright.
        let b = guides[0];
        assert!(b.rgb[1] > b.rgb[0] && b.rgb[1] > b.rgb[2], "{b:?}");
        assert!(b.luminance > 1.2, "{b:?}");
        let _ = fs::remove_dir_all(p.dirs.data.parent().unwrap());
    }

    /// Runs a plan, pressing Continue at the `after`th guide reading and giving `answer` at the
    /// review. Returns every guide reading shown.
    fn guided(p: &Plan, rig: &mut FakeRig, after: usize, answer: Command) -> (Result<Ending>, Vec<Balance>) {
        let (events, inbox) = channel();
        let (answers, commands) = channel();
        let ch = Channels {
            events,
            commands,
            cancel: Arc::default(),
        };
        let user = user(inbox, answers, after, answer);
        // Long enough for the press to arrive before the next reading.
        rig.reading_time = Duration::from_millis(5);
        let result = run(p, rig, &ch);
        drop(ch);
        let guides = user.join().unwrap().into_iter().filter_map(|e| match e {
            Event::Step {
                step: Step::Guide(b), ..
            } => Some(b),
            _ => None,
        });
        (result, guides.collect())
    }

    #[test]
    fn enter_on_the_patch_screen_ends_the_guide() {
        let mut rig = FakeRig::two_displays();
        rig.remove_control(0);
        rig.confirm_on_screen();
        let mut p = plan(&rig, Goal::Vivid, dirs("enter"));
        p.displays.truncate(1);
        let (result, guides) = guided(&p, &mut rig, usize::MAX, Command::Keep);
        result.unwrap();
        assert_eq!(guides.len(), 1);
        let _ = fs::remove_dir_all(p.dirs.data.parent().unwrap());
    }

    /// The state a killed run leaves: changed settings and its snapshot.
    fn interrupted(rig: &FakeRig, p: &Plan, at: usize) {
        let mut c = rig.panel(at).control();
        Snapshot::capture(&mut c, &mut |s| {
            recovery::save(&p.dirs.recovery, &p.displays[at], s).map_err(|e| DdcError::NotSaved(e.to_string()))
        })
        .unwrap();
        c.set_gains([80, 81, 82]).unwrap();
        c.set(Vcp::Brightness, 20).unwrap();
    }

    #[test]
    fn a_run_after_an_interrupted_one_still_knows_the_first_settings() {
        let rig = FakeRig::two_displays();
        let p = plan(&rig, Goal::Vivid, dirs("again"));
        let before = [0, 1].map(|i| rig.panel(i).with(|m| m.state()));
        interrupted(&rig, &p, 0);
        let run = play(rig, p, Command::Undo, None);
        assert_eq!(*run.result.as_ref().unwrap(), Ending::Undone);
        assert_eq!([0, 1].map(|i| run.rig.panel(i).with(|m| m.state())), before);
    }

    #[test]
    fn settings_that_could_not_be_put_back_are_reported_and_recovered_later() {
        for (name, cancel_at) in [("gone-cancel", 20), ("gone-early", 4)] {
            let mut rig = FakeRig::two_displays();
            let before = rig.panel(0).with(|m| m.state());
            let mut p = plan(&rig, Goal::Vivid, dirs(name));
            p.displays.truncate(1);
            rig.unplug_on_cancel();
            let (display, dir) = (p.displays[0].clone(), p.dirs.recovery.clone());
            let mut run = play(rig, p, Command::Keep, Some(cancel_at));
            let e = format!("{:#}", run.result.as_ref().unwrap_err());
            assert!(e.contains("still has changed settings"), "{name}: {e}");
            let left = recovery::load(&dir, &display).unwrap();
            let left = left.unwrap_or_else(|| panic!("{name} left no recovery file"));
            run.rig.panel(0).with(|m| m.gone = false);
            rig = std::mem::take(&mut run.rig);
            put_back(&mut rig, &display, &left, &dir).unwrap();
            assert_eq!(rig.panel(0).with(|m| m.state()), before, "{name}");
            assert_eq!(recovery::load(&dir, &display).unwrap(), None);
        }
    }

    #[test]
    fn a_monitor_adjusted_by_hand_is_guided_again_when_it_goes_around_again() {
        let mut rig = FakeRig::two_displays();
        rig.panel(0).with(|m| {
            m.user_gains.clear();
            m.shared_gains = Some([100, 100, 100]);
        });
        rig.panel(1).with(|m| {
            for p in &mut m.primaries {
                *p = Xyz::new(p.x * 0.3, p.y * 0.3, p.z * 0.3);
            }
        });
        rig.confirm_on_screen();
        let before = [0, 1].map(|i| rig.panel(i).with(|m| m.state()));
        let p = plan(&rig, Goal::Vivid, dirs("handagain"));
        let (result, guides) = guided(&p, &mut rig, usize::MAX, Command::Undo);
        assert_eq!(result.unwrap(), Ending::Undone);
        assert_eq!(guides.len(), 2);
        assert_eq!([0, 1].map(|i| rig.panel(i).with(|m| m.state())), before);
        let _ = fs::remove_dir_all(p.dirs.data.parent().unwrap());
    }

    #[test]
    fn a_monitor_is_not_touched_when_its_settings_cannot_be_saved() {
        let rig = FakeRig::two_displays();
        let before = rig.panel(0).with(|m| m.state());
        let p = plan(&rig, Goal::Vivid, dirs("nosave"));
        fs::create_dir_all(p.dirs.recovery.join(format!(
            "{}-{}.partial",
            p.displays[0].identity, p.displays[0].connector
        )))
        .unwrap();
        let run = play(rig, p, Command::Keep, None);
        let e = format!("{:#}", run.result.as_ref().unwrap_err());
        assert!(e.contains("could not save"), "{e}");
        assert_eq!(run.rig.panel(0).with(|m| m.state()), before);
    }

    #[test]
    fn a_keep_that_fails_partway_leaves_no_trace_of_a_calibration() {
        let rig = FakeRig::two_displays();
        let before = [0, 1].map(|i| rig.panel(i).with(|m| m.state()));
        let p = plan(&rig, Goal::Vivid, dirs("halfkeep"));
        let keys: Vec<String> = p.displays.iter().map(|d| d.key.clone()).collect();
        // A file where the second display's folder belongs.
        fs::create_dir_all(&p.dirs.data).unwrap();
        fs::write(p.dirs.data.join(&keys[1]), "").unwrap();
        let run = play(rig, p, Command::Keep, None);
        assert!(run.result.is_err());
        assert!(store::history(&run.dirs.data, &keys[0]).is_empty());
        assert_eq!(installed(&run.dirs), 0);
        assert_eq!([0, 1].map(|i| run.rig.panel(i).with(|m| m.state())), before);
    }

    #[test]
    fn a_profile_is_described_by_its_display_and_local_date() {
        let zone = TimeZone::fixed(jiff::tz::offset(-5));
        assert_eq!(
            profile_title("DELL U3415W", 1_797_966_300, zone),
            "DELL U3415W (Meridian 2026-12-22 14:05)"
        );
    }

    #[test]
    fn advice_names_one_control_at_a_time() {
        let b = |rgb, luminance| Balance { rgb, luminance }.advice();
        assert_eq!(b([1.0, 1.12, 0.98], 1.3), "Lower green a little");
        assert_eq!(b([1.0, 1.01, 1.0], 1.3), "Lower the brightness");
        assert_eq!(b([1.0, 1.2, 1.0], 0.8), "Raise the brightness");
        assert_eq!(b([1.0, 1.01, 0.99], 1.01), "On target");
    }

    #[test]
    fn on_target_light_balances_to_one() {
        let t = Goal::Print.target();
        let b = balance(t.white.at_luminance(50.0), t);
        assert!(b.rgb.iter().all(|c| (c - 1.0).abs() < 1e-9), "{b:?}");
        assert_eq!(b.luminance, 0.5);
    }
}
