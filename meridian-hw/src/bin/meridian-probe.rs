//! Command-line access to the calibration engine, for checking it on real hardware.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use meridian_core::adjust::{Meter, WhiteConfig, adjust_luminance, adjust_white};
use meridian_core::color::{Chromaticity, D50, D65, Xyz};
use meridian_core::ddc::{MonitorControl, PanelState, Snapshot, Vcp};
use meridian_hw::monitor::{I2cMonitor, monitors};
use meridian_hw::recovery;
use meridian_hw::spotread::SpotreadMeter;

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
    /// The meter must be on a full white area of that monitor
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
    /// Put back the settings of a monitor left changed by an interrupted run
    Restore {
        #[arg(long)]
        display: String,
    },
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

fn find(name: &str) -> Result<I2cMonitor> {
    let mut found: Vec<_> = monitors()
        .into_iter()
        .filter(|m| m.id.name.as_deref().unwrap_or_default().contains(name) || m.id.key().contains(name))
        .collect();
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => bail!("no monitor matches {name:?}"),
        n => bail!("{n} monitors match {name:?}"),
    }
}

fn describe(label: &str, xyz: Xyz, target: Chromaticity) {
    let c = xyz.chromaticity();
    println!(
        "{label}: {:.1} cd/m2, x {:.4} y {:.4}, {:.4} u'v' from target",
        xyz.y,
        c.x,
        c.y,
        c.delta_uv(target)
    );
}

/// Restores the monitor, checks that it took, and only then forgets the snapshot.
fn restore(monitor: &mut I2cMonitor, snapshot: &Snapshot, dir: &Path) -> Result<()> {
    snapshot.restore(monitor).context("restoring the monitor")?;
    let now = PanelState::read(monitor)?;
    if now != snapshot.original {
        bail!("the monitor reports {now:?} after restoring {:?}", snapshot.original);
    }
    recovery::clear(dir, &monitor.id.key())?;
    println!("restored: {now:?}");
    Ok(())
}

/// Returns an error when the white or brightness target was missed.
fn adjust(
    monitor: &mut I2cMonitor,
    display_type: &str,
    white: Chromaticity,
    luminance: f64,
    cancel: Arc<AtomicBool>,
) -> Result<()> {
    let begun = Instant::now();
    let mut meter = SpotreadMeter::start(display_type, cancel)?;
    println!("meter ready in {:.1} s", begun.elapsed().as_secs_f64());
    describe("before", meter.read()?, white);

    let t = Instant::now();
    let w = adjust_white(monitor, &mut meter, white, WhiteConfig::default())?;
    println!(
        "white: {:?} with gains {:?} in {:.1} s",
        w.outcome,
        w.gains,
        t.elapsed().as_secs_f64()
    );
    describe("white", w.measured, white);

    let t = Instant::now();
    let l = adjust_luminance(monitor, &mut meter, luminance, 100)?;
    println!(
        "brightness: {} gives {:.1} cd/m2 (target {luminance}, reached: {}) in {:.1} s",
        l.brightness,
        l.measured,
        l.reached,
        t.elapsed().as_secs_f64()
    );
    describe("after", meter.read()?, white);
    println!("total {:.1} s", begun.elapsed().as_secs_f64());
    Ok(())
}

fn main() -> Result<()> {
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    ctrlc::set_handler(move || flag.store(true, Ordering::Relaxed))?;
    let dir = recovery::default_dir().context("no home directory")?;

    match Cli::parse().command {
        Cmd::List => {
            for mut m in monitors() {
                println!(
                    "{} on {}",
                    m.id.name.clone().unwrap_or_else(|| m.id.key()),
                    m.bus.display()
                );
                match PanelState::read(&mut m) {
                    Ok(s) => println!("  {s:?}"),
                    Err(e) => println!("  no DDC control: {e}"),
                }
                if recovery::load(&dir, &m.id.key())?.is_some() {
                    println!("  left changed by an interrupted run; use restore");
                }
            }
        }
        Cmd::Read { count, display_type } => {
            let mut meter = SpotreadMeter::start(&display_type, cancel)?;
            for _ in 0..count {
                let t = Instant::now();
                let xyz = meter.read()?;
                if xyz.y > 0.0 {
                    describe(&format!("{:.1} s", t.elapsed().as_secs_f64()), xyz, D65);
                } else {
                    println!("{:.1} s: no light", t.elapsed().as_secs_f64());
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
            let mut monitor = find(&display)?;
            let key = monitor.id.key();
            if recovery::load(&dir, &key)?.is_some() {
                bail!("an earlier run left this monitor changed; run restore first");
            }
            let snapshot = Snapshot::capture(&mut monitor)?;
            recovery::save(&dir, &key, &snapshot)?;
            println!("saved: {snapshot:?}");
            let result = adjust(&mut monitor, &display_type, white.chromaticity(), luminance, cancel);
            if keep && result.is_ok() {
                recovery::clear(&dir, &key)?;
                println!(
                    "kept: brightness {}, gains {:?}",
                    monitor.get(Vcp::Brightness)?,
                    monitor.gains()?
                );
            } else {
                let restored = restore(&mut monitor, &snapshot, &dir);
                result?;
                restored?;
            }
        }
        Cmd::Restore { display } => {
            let mut monitor = find(&display)?;
            match recovery::load(&dir, &monitor.id.key())? {
                Some(snapshot) => restore(&mut monitor, &snapshot, &dir)?,
                None => println!("nothing to restore"),
            }
        }
    }
    Ok(())
}
