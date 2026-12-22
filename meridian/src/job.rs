//! Work that talks to the monitors and the meter, on its own thread.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{Context, Result};
use meridian_core::adjust::Meter;
use meridian_core::ddc::MonitorControl;
use meridian_core::sim::SimMonitor;
use meridian_hw::eye;
use meridian_hw::fake::FakeRig;
use meridian_hw::hardware::HardwareRig;
use meridian_hw::session::{Channels, Command, Dirs, DisplayPlan, Ending, Event, Plan, Rig, Station, put_back, run};
use meridian_hw::setup::{self, Setup, States};
use meridian_hw::spotread::Ask;
use meridian_hw::tint::Ramps;
use meridian_hw::{monitor, patch, recovery};

/// A running session. Dropping it cancels, and returns once every monitor is put back.
pub struct Job<E = Event, C = Command> {
    events: Receiver<E>,
    commands: Sender<C>,
    cancel: Arc<AtomicBool>,
    /// `None` once the result was taken.
    thread: Option<JoinHandle<Result<Ending>>>,
}

impl Job {
    pub fn start(plan: Plan, demo: bool) -> Self {
        Self::spawn(move |events, commands, cancel| {
            let mut rig = rig(demo, &plan.dirs, &cancel);
            let ch = Channels {
                events,
                commands,
                cancel,
            };
            with_monitors(demo, || run(&plan, rig.as_mut(), &ch))
        })
    }
}

impl Job<eye::Event, eye::Command> {
    pub fn by_eye(plan: eye::Plan, demo: bool) -> Self {
        Self::spawn(move |events, commands, cancel| {
            let mut rig = rig(demo, &plan.dirs, &cancel);
            let ch = eye::Channels {
                events,
                commands,
                cancel,
            };
            with_monitors(demo, || eye::run(&plan, rig.as_mut(), &ch))
        })
    }
}

fn rig(demo: bool, dirs: &Dirs, cancel: &Arc<AtomicBool>) -> Box<dyn Rig> {
    if !demo {
        return Box::new(HardwareRig::new(cancel.clone()));
    }
    let mut demo = DemoRig::new(dirs);
    let fake = &mut demo.fake;
    fake.reading_time = Duration::from_millis(60);
    #[cfg(debug_assertions)]
    {
        fake.real_output = std::env::var("MERIDIAN_DEMO_OUTPUT").ok();
        if std::env::var_os("MERIDIAN_DEMO_NO_RAMP").is_some() {
            fake.hide_ramp(0);
        }
        if std::env::var_os("MERIDIAN_DEMO_ZERO").is_some() {
            fake.zero_tries(2);
        }
    }
    // Esc on a covered output stops the demo, as it stops a real run.
    fake.cancel_after_scenes(None, cancel.clone());
    Box::new(demo)
}

impl<E: Send + 'static, C: Send + 'static> Job<E, C> {
    fn spawn(work: impl FnOnce(Sender<E>, Receiver<C>, Arc<AtomicBool>) -> Result<Ending> + Send + 'static) -> Self {
        let (sender, events) = channel();
        let (commands, receiver) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        Self {
            events,
            commands,
            cancel,
            thread: Some(thread::spawn(move || work(sender, receiver, stop))),
        }
    }
}

impl<E, C> Job<E, C> {
    pub fn events(&self) -> Vec<E> {
        self.events.try_iter().collect()
    }

    pub fn send(&self, command: C) {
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

impl<E, C> Drop for Job<E, C> {
    fn drop(&mut self) {
        self.cancel();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// The simulated monitors, which stay as a job left them until the app ends. By data folder
/// and display.
static SIMULATED: Mutex<BTreeMap<(PathBuf, String), SimMonitor>> = Mutex::new(BTreeMap::new());

struct DemoRig {
    fake: FakeRig,
    data: PathBuf,
}

impl DemoRig {
    fn new(dirs: &Dirs) -> Self {
        let demo = Self {
            fake: FakeRig::two_displays(),
            data: dirs.data.clone(),
        };
        demo.each(|kept, monitor| {
            if let Some(kept) = kept {
                *monitor = kept.clone();
            }
        });
        demo
    }

    fn each(&self, mut f: impl FnMut(&mut Option<SimMonitor>, &mut SimMonitor)) {
        let mut all = SIMULATED.lock().unwrap_or_else(PoisonError::into_inner);
        for (i, d) in self.fake.displays().into_iter().enumerate() {
            let key = (self.data.clone(), d.key);
            let mut kept = all.remove(&key);
            self.fake.panel(i).with(|m| f(&mut kept, m));
            if let Some(kept) = kept {
                all.insert(key, kept);
            }
        }
    }
}

impl Drop for DemoRig {
    fn drop(&mut self) {
        self.each(|kept, monitor| *kept = Some(monitor.clone()));
    }
}

impl Rig for DemoRig {
    fn open(&mut self, display: &DisplayPlan) -> Result<Station> {
        self.fake.open(display)
    }

    fn control(&mut self, display: &DisplayPlan) -> Result<Option<Box<dyn MonitorControl>>> {
        self.fake.control(display)
    }

    fn meter(&mut self, display: &DisplayPlan, ask: Ask<'_>) -> Result<Box<dyn Meter>> {
        self.fake.meter(display, ask)
    }

    fn ramps(&mut self, display: &DisplayPlan) -> Box<dyn Ramps> {
        self.fake.ramps(display)
    }
}

/// How the displays are set now.
pub fn states(displays: &[DisplayPlan], demo: bool, dirs: &Dirs) -> States {
    with_monitors(demo, || {
        setup::read(rig(demo, dirs, &Arc::default()).as_mut(), displays)
    })
}

pub fn use_setup(setup: &Setup, displays: &[DisplayPlan], demo: bool, dirs: &Dirs) -> Result<()> {
    with_monitors(demo, || {
        setup::apply(setup, rig(demo, dirs, &Arc::default()).as_mut(), displays, dirs)
    })
}

/// One job at a time talks to the real monitors.
fn with_monitors<T>(demo: bool, work: impl FnOnce() -> T) -> T {
    static MONITORS: Mutex<()> = Mutex::new(());
    let _held = (!demo).then(|| MONITORS.lock().unwrap_or_else(PoisonError::into_inner));
    work()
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
    let connected = with_monitors(false, monitor::displays);
    let mut found: Vec<DisplayPlan> = connected.iter().map(DisplayPlan::from).collect();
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

pub fn recover(displays: &[DisplayPlan], demo: bool, dirs: &Dirs) -> Result<()> {
    with_monitors(demo, || {
        recover_with(rig(demo, dirs, &Arc::default()).as_mut(), displays, dirs)
    })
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
    use meridian_core::ddc::{DdcError, PanelState, Snapshot, Vcp};

    #[test]
    fn a_demo_recovery_restores_the_simulated_monitors() {
        let root = std::env::temp_dir().join(format!("meridian-demo-recover-{}", std::process::id()));
        let dirs = Dirs {
            data: root.join("data"),
            profiles: root.join("icc"),
            recovery: root.join("restore"),
        };
        let displays = find_displays(true);
        let state = || {
            let mut rig = rig(true, &dirs, &Arc::default());
            PanelState::read(&mut rig.control(&displays[0]).unwrap().unwrap()).unwrap()
        };
        let before = state();
        {
            let mut rig = rig(true, &dirs, &Arc::default());
            let mut control = rig.control(&displays[0]).unwrap().unwrap();
            Snapshot::capture(&mut control, &mut |s| {
                recovery::save(&dirs.recovery, &displays[0], s).map_err(|e| DdcError::NotSaved(e.to_string()))
            })
            .unwrap();
            control.set(Vcp::Brightness, 5).unwrap();
        }
        assert_ne!(state(), before);
        recover(&displays, true, &dirs).unwrap();
        assert_eq!(state(), before);
        std::fs::remove_dir_all(root).unwrap();
    }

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
