//! Work that talks to the monitors and the meter, on its own thread.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{Context, Result};
use meridian_hw::fake::FakeRig;
use meridian_hw::hardware::HardwareRig;
use meridian_hw::session::{Channels, Command, Dirs, DisplayPlan, Ending, Event, Plan, Rig, put_back, run};
use meridian_hw::store::{self, Kind};
use meridian_hw::{monitor, patch, recovery};

/// A running session. Dropping it cancels, and returns once every monitor is put back.
pub struct Job {
    events: Receiver<Event>,
    commands: Sender<Command>,
    cancel: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<Ending>>>,
}

impl Job {
    pub fn start(plan: Plan, demo: bool) -> Self {
        let (events, inbox) = channel();
        let (answers, commands) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let ch = Channels {
            events,
            commands,
            cancel: cancel.clone(),
        };
        let thread = thread::spawn(move || {
            let mut rig: Box<dyn Rig> = if demo {
                let mut fake = FakeRig::two_displays();
                fake.reading_time = Duration::from_millis(60);
                #[cfg(debug_assertions)]
                {
                    fake.real_output = std::env::var("MERIDIAN_DEMO_OUTPUT").ok();
                }
                // Esc on a covered output stops the demo, as it stops a real run.
                fake.cancel_after_scenes(None, ch.cancel.clone());
                restore_kept(&fake, &plan.dirs);
                Box::new(fake)
            } else {
                Box::new(HardwareRig::new(ch.cancel.clone()))
            };
            run(&plan, rig.as_mut(), &ch)
        });
        Self {
            events: inbox,
            commands: answers,
            cancel,
            thread: Some(thread),
        }
    }

    pub fn events(&self) -> Vec<Event> {
        self.events.try_iter().collect()
    }

    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn canceled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// The result, once the thread is done.
    pub fn result(&mut self) -> Option<Result<Ending>> {
        if !self.thread.as_ref()?.is_finished() {
            return None;
        }
        let ended = self.thread.take()?.join();
        Some(ended.unwrap_or_else(|_| Err(anyhow::anyhow!("Meridian hit an internal error"))))
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Sets the simulated monitors as their last kept calibration left them.
fn restore_kept(fake: &FakeRig, dirs: &Dirs) {
    const USER_2: u16 = 0x0C;
    for (i, display) in fake.displays().iter().enumerate() {
        let history = store::history(&dirs.data, &display.key);
        let kept = history.iter().rfind(|r| r.kind == Kind::Calibration);
        if let Some((brightness, gains)) = kept.and_then(|r| r.brightness.zip(r.gains)) {
            fake.panel(i).with(|m| {
                m.preset = USER_2;
                m.user_gains.insert(USER_2, gains);
                m.brightness = brightness;
            });
        }
    }
}

pub fn find_displays(demo: bool) -> Vec<DisplayPlan> {
    if demo {
        #[allow(unused_mut)]
        let mut found = FakeRig::two_displays().displays();
        #[cfg(debug_assertions)]
        if std::env::var_os("MERIDIAN_DEMO_STACKED").is_some()
            && let [lower, upper] = found.as_mut_slice()
            && let (Some(lower), Some(upper)) = (&mut lower.desk, &mut upper.desk)
        {
            (lower.at, upper.at) = ((0, 1440), (354, 0));
        }
        return found;
    }
    let desk = patch::desk();
    let mut found: Vec<DisplayPlan> = monitor::displays().iter().map(DisplayPlan::from).collect();
    for d in &mut found {
        d.desk = desk.iter().find(|(name, _)| *name == d.connector).map(|(_, at)| *at);
    }
    // From left to right, as they stand.
    found.sort_by_key(|d| (d.desk.is_none(), d.desk.map(|at| at.at)));
    found
}

/// Displays an earlier run left changed, because it or the computer stopped partway.
pub fn left_changed(displays: &[DisplayPlan], dirs: &Dirs) -> Vec<DisplayPlan> {
    let changed = |d: &&DisplayPlan| !matches!(recovery::load(&dirs.recovery, d), Ok(None));
    displays.iter().filter(changed).cloned().collect()
}

pub fn recover(displays: &[DisplayPlan], dirs: &Dirs) -> Result<()> {
    recover_with(&mut HardwareRig::new(Arc::default()), displays, dirs)
}

/// Tries every display, so one that fails does not keep another from its settings.
fn recover_with(rig: &mut dyn Rig, displays: &[DisplayPlan], dirs: &Dirs) -> Result<()> {
    let mut result = Ok(());
    for display in displays {
        let one = recovery::load(&dirs.recovery, display)
            .with_context(|| format!("the saved settings of {} cannot be used", display.name))
            .and_then(|found| found.map_or(Ok(()), |s| put_back(rig, display, &s, &dirs.recovery)));
        result = result.and(one);
    }
    result
}

/// Accepts the monitors as they now are.
pub fn keep_current(displays: &[DisplayPlan], dirs: &Dirs) -> Result<()> {
    let mut result = Ok(());
    for display in displays {
        result = result.and(recovery::set_aside(&dirs.recovery, display));
    }
    Ok(result?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use meridian_core::ddc::{DdcError, MonitorControl, Snapshot, Vcp};

    #[test]
    fn one_display_that_cannot_be_restored_does_not_hold_up_the_other() {
        let root = std::env::temp_dir().join(format!("meridian-recover-{}", std::process::id()));
        let dirs = Dirs {
            data: root.join("data"),
            profiles: root.join("icc"),
            recovery: root.join("restore"),
        };
        let mut rig = FakeRig::two_displays();
        let displays = rig.displays();
        let before = rig.panel(1).with(|m| m.state());
        for (i, display) in displays.iter().enumerate() {
            let mut control = rig.panel(i).control();
            Snapshot::capture(&mut control, &mut |s| {
                recovery::save(&dirs.recovery, display, s).map_err(|e| DdcError::NotSaved(e.to_string()))
            })
            .unwrap();
            control.set(Vcp::Brightness, 5).unwrap();
        }
        rig.panel(0).with(|m| m.gone = true);
        assert_eq!(left_changed(&displays, &dirs).len(), 2);
        assert!(recover_with(&mut rig, &displays, &dirs).is_err());
        assert_eq!(rig.panel(1).with(|m| m.state()), before);
        // The list still names both, as it does until displays are looked up again.
        keep_current(&displays, &dirs).unwrap();
        assert!(left_changed(&displays, &dirs).is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }
}
