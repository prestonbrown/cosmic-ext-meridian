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
use meridian_hw::{monitor, recovery};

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
        return FakeRig::two_displays().displays();
    }
    monitor::displays().iter().map(DisplayPlan::from).collect()
}

/// Displays an earlier run left changed, because it or the computer stopped partway.
pub fn left_changed(displays: &[DisplayPlan], dirs: &Dirs) -> Vec<DisplayPlan> {
    let changed = |d: &&DisplayPlan| !matches!(recovery::load(&dirs.recovery, &d.key), Ok(None));
    displays.iter().filter(changed).cloned().collect()
}

/// Tries every display, so one that fails does not keep another from its settings.
pub fn recover(displays: &[DisplayPlan], dirs: &Dirs) -> Result<()> {
    let mut rig = HardwareRig::new(Arc::default());
    let mut result = Ok(());
    for display in displays {
        let one = recovery::load(&dirs.recovery, &display.key)
            .with_context(|| format!("the saved settings of {} cannot be read", display.name))
            .and_then(|found| found.map_or(Ok(()), |s| put_back(&mut rig, display, &s, &dirs.recovery)));
        result = result.and(one);
    }
    result
}

/// Accepts the monitors as they now are.
pub fn keep_current(displays: &[DisplayPlan], dirs: &Dirs) -> Result<()> {
    for display in displays {
        recovery::set_aside(&dirs.recovery, &display.key)?;
    }
    Ok(())
}
