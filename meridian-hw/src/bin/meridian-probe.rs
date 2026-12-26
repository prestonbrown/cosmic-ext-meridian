//! Command-line access to the calibration engine, for checking it on real hardware.

#![cfg_attr(not(test), warn(clippy::print_stderr, clippy::print_stdout))]

#[macro_use]
#[path = "../say.rs"]
mod say;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use meridian_core::adjust::{Meter, MeterError, WhiteConfig, adjust_display};
use meridian_core::argyll::spotread::Zeroing;
use meridian_core::color::{Chromaticity, D50, D65, Xyz};
use meridian_core::ddc::{DdcError, MonitorControl, PanelState, Snapshot, Vcp};
use meridian_core::goal::Goal;
use meridian_hw::hardware::HardwareRig;
use meridian_hw::monitor::{Display, I2cMonitor, displays};
use meridian_hw::patch::{PatchScreen, Scene};
use meridian_hw::recovery;
use meridian_hw::session::{Channels, Command, Dirs, DisplayPlan, Event, Plan, Step, run};
use meridian_hw::spotread::SpotreadMeter;
use meridian_hw::store::Kind;

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// List monitors and their current settings
    List,
    /// Take readings of whatever the meter is on
    Read {
        #[arg(long, default_value_t = 3)]
        count: usize,
        /// spotread's display type letter
        #[arg(long, default_value = "e")]
        display_type: String,
    },
    /// Adjust a monitor to a white point and brightness, then put its settings back.
    /// The meter can be anywhere on that monitor
    Adjust {
        /// Part of the monitor's name, such as U4025QW
        #[arg(long)]
        display: String,
        #[arg(long, value_enum, default_value_t = White::D65)]
        white: White,
        /// cd/m²
        #[arg(long, default_value_t = 120.0)]
        luminance: f64,
        #[arg(long, default_value = "e")]
        display_type: String,
        /// Leave the new settings on the monitor
        #[arg(long)]
        keep: bool,
    },
    /// Calibrate and profile displays, then undo unless --keep is given
    Calibrate {
        /// Part of a display's name; repeat for several, which are then matched
        #[arg(long, required = true)]
        display: Vec<String>,
        #[arg(long, value_enum, default_value_t = GoalArg::Vivid)]
        goal: GoalArg,
        #[arg(long)]
        luminance: Option<f64>,
        #[arg(long, default_value_t = 90)]
        patches: usize,
        #[arg(long)]
        keep: bool,
        /// Compare with the last calibration instead of making a new one
        #[arg(long)]
        check: bool,
    },
    /// Put back the settings of a monitor left changed by an interrupted run
    Restore {
        #[arg(long)]
        display: String,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum GoalArg {
    Vivid,
    Accurate,
    Photo,
    Print,
}

impl From<GoalArg> for Goal {
    fn from(g: GoalArg) -> Self {
        match g {
            GoalArg::Vivid => Goal::Vivid,
            GoalArg::Accurate => Goal::Accurate,
            GoalArg::Photo => Goal::Photo,
            GoalArg::Print => Goal::Print,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum White {
    D65,
    D50,
}

impl White {
    fn chromaticity(self) -> Chromaticity {
        match self {
            White::D65 => D65,
            White::D50 => D50,
        }
    }
}

fn find(name: &str) -> Result<Display> {
    let mut found: Vec<_> = displays()
        .into_iter()
        .filter(|d| d.name().contains(name) || d.key.contains(name) || d.connector == name)
        .collect();
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => bail!("no display matches {name:?}"),
        n => bail!("{n} displays match {name:?}"),
    }
}

fn controllable(name: &str) -> Result<(Display, I2cMonitor)> {
    let mut display = find(name)?;
    let control = display.control.take().context("this display has no DDC control")?;
    Ok((display, control))
}

/// Fails unless the meter's reading follows what this display shows.
fn check_placement(screen: &PatchScreen, meter: &mut impl Meter) -> Result<()> {
    let show = |level: u8| {
        screen.show(Scene {
            rgb: [level; 3],
            ..Scene::default()
        })
    };
    show(128)?;
    let gray = meter.read()?.y;
    show(255)?;
    let white = meter.read()?.y;
    answer!("placement: gray {gray:.1}, white {white:.1} cd/m2");
    if white < 5.0 || gray > white * 0.6 {
        bail!("the meter is not on this display");
    }
    Ok(())
}

fn describe(label: &str, xyz: Xyz, target: Chromaticity) {
    let c = xyz.chromaticity();
    answer!(
        "{label}: {:.1} cd/m2, x {:.4} y {:.4}, {:.4} u'v' from target",
        xyz.y,
        c.x,
        c.y,
        c.delta_uv(target)
    );
}

/// Restores the monitor, checks that it took, and only then forgets the snapshot.
fn restore(monitor: &mut I2cMonitor, display: &DisplayPlan, snapshot: &Snapshot, dir: &Path) -> Result<()> {
    snapshot.restore_confirmed(monitor).context("restoring the monitor")?;
    recovery::clear(dir, display)?;
    answer!("restored: {:?}", snapshot.original);
    Ok(())
}

/// Returns an error when the white or brightness target was missed.
fn adjust(
    monitor: &mut I2cMonitor,
    connector: &str,
    display_type: &str,
    white: Chromaticity,
    luminance: f64,
    cancel: Arc<AtomicBool>,
) -> Result<()> {
    let begun = Instant::now();
    let mut meter = SpotreadMeter::start(display_type, cancel.clone(), &mut ask_on_terminal)?;
    answer!("meter ready in {:.1} s", begun.elapsed().as_secs_f64());
    let screen = PatchScreen::open(connector, cancel)?;
    check_placement(&screen, &mut meter)?;
    describe("before", meter.read()?, white);

    let t = Instant::now();
    let r = adjust_display(monitor, &mut meter, white, luminance, true, WhiteConfig::default())?;
    answer!("{r:?}");
    answer!("gains {:?} in {:.1} s", monitor.gains()?, t.elapsed().as_secs_f64());
    describe("after", meter.read()?, white);
    answer!("total {:.1} s", begun.elapsed().as_secs_f64());
    Ok(())
}

/// Asks on the terminal. False when nobody can answer.
fn enter_pressed(question: &str) -> bool {
    answer!("{question}, then press Enter");
    // A line typed before the question does not answer it.
    let _ = rustix::termios::tcflush(std::io::stdin(), rustix::termios::QueueSelector::IFlush);
    matches!(std::io::stdin().read_line(&mut String::new()), Ok(n) if n > 0)
}

fn ask_on_terminal(how: &Zeroing, _failed: bool) -> Result<(), MeterError> {
    enter_pressed(&format!("Zero the meter: {how:?}"))
        .then_some(())
        .ok_or_else(|| MeterError::Failed("the meter was not zeroed".into()))
}

fn calibrate(plan: Plan, keep: bool, cancel: Arc<AtomicBool>) -> Result<()> {
    let (events, inbox) = channel();
    let (answers, commands) = channel();
    let names: Vec<String> = plan.displays.iter().map(|d| d.name.clone()).collect();
    let begun = Instant::now();
    let stop = cancel.clone();
    let printer = std::thread::spawn(move || {
        for event in inbox {
            let at = begun.elapsed().as_secs_f64();
            match event {
                Event::Step {
                    display,
                    step,
                    progress,
                } => {
                    let now = Instant::now();
                    let (done, left) = (progress.fraction(now) * 100.0, progress.left_words(now));
                    answer!("{at:6.1} s  {done:3.0}%  {left}. {}: {step:?}", names[display]);
                    let question = match step {
                        Step::Place { .. } => format!("Put the meter on {}", names[display]),
                        Step::Zero { how, .. } => format!("Zero the meter: {how:?}"),
                        _ => continue,
                    };
                    if enter_pressed(&question) {
                        let _ = answers.send(Command::Continue);
                    } else {
                        stop.store(true, Ordering::Relaxed);
                    }
                }
                Event::Notice(text) => answer!("{at:6.1} s  {text}"),
                Event::Review(records) => {
                    let _ = answers.send(if keep { Command::Keep } else { Command::Undo });
                    for (display, r) in records {
                        answer!("{at:6.1} s  {}:", names[display]);
                        describe("  white", r.white, r.target.white);
                        answer!("  accuracy: {:?}", r.accuracy);
                        answer!(
                            "  brightness {:?}, gains {:?}, {} patches",
                            r.brightness,
                            r.gains,
                            r.patches
                        );
                    }
                }
            }
        }
    });
    let mut rig = HardwareRig::new(cancel.clone());
    let channels = Channels {
        events,
        commands,
        cancel: cancel.clone(),
    };
    let ending = run(&plan, &mut rig, &channels);
    drop(channels);
    // Canceled, it may still be waiting for a line.
    if !cancel.load(Ordering::Relaxed) {
        let _ = printer.join();
    }
    answer!("{:?} after {} s", ending?, begun.elapsed().as_secs());
    Ok(())
}

fn main() -> Result<()> {
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    ctrlc::set_handler(move || flag.store(true, Ordering::Relaxed))?;
    let dir = recovery::default_dir().context("no home directory")?;

    match Cli::parse().command {
        Cmd::List => {
            for mut d in displays() {
                answer!("{} on {}", d.name(), d.connector);
                match d.control.as_mut().map(PanelState::read) {
                    Some(Ok(s)) => answer!("  {s:?}"),
                    Some(Err(e)) => answer!("  DDC does not answer: {e}"),
                    None => answer!("  no DDC control"),
                }
                if recovery::load(&dir, &DisplayPlan::from(&d))?.is_some() {
                    answer!("  left changed by an interrupted run; use restore");
                }
            }
        }
        Cmd::Read { count, display_type } => {
            let mut meter = SpotreadMeter::start(&display_type, cancel, &mut ask_on_terminal)?;
            for _ in 0..count {
                let t = Instant::now();
                let xyz = meter.read()?;
                if xyz.y > 0.0 {
                    describe(&format!("{:.1} s", t.elapsed().as_secs_f64()), xyz, D65);
                } else {
                    answer!("{:.1} s: no light", t.elapsed().as_secs_f64());
                }
            }
        }
        Cmd::Adjust {
            display,
            white,
            luminance,
            display_type,
            keep,
        } => {
            let (display, mut monitor) = controllable(&display)?;
            let plan = DisplayPlan::from(&display);
            if recovery::load(&dir, &plan)?.is_some() {
                bail!("an earlier run left this monitor changed; run restore first");
            }
            let snapshot = Snapshot::capture(&mut monitor, &mut |s| {
                recovery::save(&dir, &plan, s).map_err(|e| DdcError::NotSaved(e.to_string()))
            })?;
            answer!("saved: {snapshot:?}");
            let result = adjust(
                &mut monitor,
                &display.connector,
                &display_type,
                white.chromaticity(),
                luminance,
                cancel,
            );
            if keep && result.is_ok() {
                recovery::clear(&dir, &plan)?;
                answer!(
                    "kept: brightness {}, gains {:?}",
                    monitor.get(Vcp::Brightness)?,
                    monitor.gains()?
                );
            } else {
                let restored = restore(&mut monitor, &plan, &snapshot, &dir);
                result?;
                restored?;
            }
        }
        Cmd::Calibrate {
            display,
            goal,
            luminance,
            patches,
            keep,
            check,
        } => {
            let goal = Goal::from(goal);
            let mut target = goal.target();
            target.luminance = luminance.unwrap_or(target.luminance);
            let displays = display
                .iter()
                .map(|d| Ok(DisplayPlan::from(&find(d)?)))
                .collect::<Result<Vec<_>>>()?;
            let plan = Plan {
                kind: if check { Kind::Check } else { Kind::Calibration },
                goal,
                target,
                matching: displays.len() > 1,
                as_seen: false,
                displays,
                patches,
                zero_first: false,
                dirs: Dirs::standard().context("no home directory")?,
            };
            calibrate(plan, keep, cancel)?;
        }
        Cmd::Restore { display } => {
            let (display, mut monitor) = controllable(&display)?;
            let plan = DisplayPlan::from(&display);
            match recovery::load(&dir, &plan)? {
                Some(snapshot) => restore(&mut monitor, &plan, &snapshot, &dir)?,
                None => answer!("nothing to restore"),
            }
        }
    }
    Ok(())
}
