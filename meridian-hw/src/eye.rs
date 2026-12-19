//! Matching displays by eye: the user moves one until it looks like another. Nothing is
//! measured, so the result is recorded as what it is.

use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, atomic::AtomicBool};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use meridian_core::ddc::{MonitorControl, Snapshot, Vcp};
use meridian_core::eye::Look;

use crate::session;
use crate::session::{Dirs, DisplayPlan, Ending, Rig, capture, now, restore_leftovers};
use crate::store::{self, ByEye};

#[derive(Debug, Clone)]
pub struct Plan {
    /// The displays to move, one after another.
    pub displays: Vec<DisplayPlan>,
    /// What the user calls the display they are compared with.
    pub beside: String,
    pub dirs: Dirs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Setting {
    pub look: Look,
    pub brightness: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// The display, an index into the plan, can be moved, and stands like this.
    Ready { display: usize, start: Setting },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// Goes to the display that was last `Ready`.
    Set(Setting),
    /// Leaves this display as it is and goes on to the next one, which must exist.
    Next,
    Keep,
    Undo,
}

pub struct Channels {
    pub events: Sender<Event>,
    pub commands: Receiver<Command>,
    pub cancel: Arc<AtomicBool>,
}

/// Runs until `Keep` or `Undo`. Unless it ends with `Kept`, every setting is put back.
pub fn run(plan: &Plan, rig: &mut dyn Rig, ch: &Channels) -> Result<Ending> {
    restore_leftovers(rig, &plan.displays, &plan.dirs.recovery)?;
    let mut snapshots = Vec::new();
    let result = moves(plan, rig, ch, &mut snapshots);
    session::finish(result, rig, &plan.displays, &snapshots, &plan.dirs.recovery, &ch.cancel)
}

fn moves(plan: &Plan, rig: &mut dyn Rig, ch: &Channels, snapshots: &mut Vec<(usize, Snapshot)>) -> Result<Ending> {
    let mut records = Vec::new();
    for (index, display) in plan.displays.iter().enumerate() {
        let cannot = || {
            format!(
                "{} cannot be adjusted from the computer. Start again and choose it as the one that looks right.",
                display.name
            )
        };
        let mut control = rig.control(display)?.with_context(cannot)?;
        let slot = capture(&mut control, index, display, &plan.dirs.recovery, snapshots)?.with_context(cannot)?;
        control.set(Vcp::Preset, slot.preset)?;
        let start = Setting {
            look: Look::default(),
            brightness: control.get(Vcp::Brightness)?,
        };
        let _ = ch.events.send(Event::Ready { display: index, start });
        let (setting, ended) = follow(&mut control, slot.gains, start, ch)?;
        records.push((
            display,
            ByEye {
                taken_at: now(),
                beside: plan.beside.clone(),
                brightness: setting.brightness,
                gains: setting.look.gains(slot.gains),
            },
        ));
        match ended {
            Command::Undo => return Ok(Ending::Undone),
            Command::Keep => break,
            _ => {}
        }
    }
    for (display, record) in records {
        store::add_by_eye(&plan.dirs.data, &display.key, &record).context("the match could not be saved")?;
    }
    Ok(Ending::Kept)
}

/// Sets the display as the user moves it. Returns how it was left, and what ended it.
fn follow(
    control: &mut Box<dyn MonitorControl>,
    gains: [u16; 3],
    start: Setting,
    ch: &Channels,
) -> Result<(Setting, Command)> {
    let mut now = start;
    loop {
        if ch.cancel.load(Ordering::Relaxed) {
            bail!("canceled");
        }
        let mut command = match ch.commands.recv_timeout(Duration::from_millis(100)) {
            Ok(command) => command,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => bail!("the window closed"),
        };
        // A monitor takes settings slower than a slider sends them, so only the latest counts.
        let mut wanted = None;
        while let Command::Set(setting) = command {
            wanted = Some(setting);
            match ch.commands.try_recv() {
                Ok(next) => command = next,
                Err(_) => break,
            }
        }
        if let Some(wanted) = wanted {
            let (from, to) = (now.look.gains(gains), wanted.look.gains(gains));
            if from != to {
                control.set_gains(to)?;
            }
            if wanted.brightness != now.brightness {
                control.set(Vcp::Brightness, wanted.brightness)?;
            }
            now = wanted;
        }
        if !matches!(command, Command::Set(_)) {
            return Ok((now, command));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;

    use meridian_core::ddc::PanelState;

    use super::*;
    use crate::fake::FakeRig;
    use crate::recovery;

    fn setting(warmth: i16, green: i16, brightness: u16) -> Setting {
        Setting {
            look: Look { warmth, green },
            brightness,
        }
    }

    /// Runs with every command already given, on the simulated displays from `first` on.
    fn play(test: &str, first: usize, commands: &[Command]) -> (Result<Ending>, FakeRig, Plan) {
        let mut rig = FakeRig::two_displays();
        let root = std::env::temp_dir().join(format!("meridian-eye-{}-{test}", std::process::id()));
        let plan = Plan {
            displays: rig.displays().split_off(first),
            beside: "Other".into(),
            dirs: Dirs {
                data: root.join("data"),
                profiles: root.join("icc"),
                recovery: root.join("restore"),
            },
        };
        let (events, _shown) = channel();
        let (answers, inbox) = channel();
        for c in commands {
            answers.send(*c).unwrap();
        }
        drop(answers);
        let ch = Channels {
            events,
            commands: inbox,
            cancel: Arc::default(),
        };
        let result = run(&plan, &mut rig, &ch);
        (result, rig, plan)
    }

    fn state(rig: &FakeRig, i: usize) -> PanelState {
        PanelState::read(&mut rig.panel(i).control()).unwrap()
    }

    fn clean(plan: &Plan) {
        for d in &plan.displays {
            assert!(recovery::load(&plan.dirs.recovery, d).unwrap().is_none());
        }
        let _ = std::fs::remove_dir_all(plan.dirs.data.parent().unwrap());
    }

    #[test]
    fn keeping_leaves_the_last_setting_and_remembers_it() {
        let last = setting(-5, 2, 33);
        let (result, rig, plan) = play(
            "keep",
            1,
            &[Command::Set(setting(9, 9, 80)), Command::Set(last), Command::Keep],
        );
        assert_eq!(result.unwrap(), Ending::Kept);
        let kept = store::by_eye(&plan.dirs.data, &plan.displays[0].key).unwrap();
        let now = state(&rig, 1);
        assert_eq!((now.brightness, now.gains), (33, kept.gains));
        assert_eq!((kept.brightness, kept.beside.as_str()), (33, "Other"));
        assert_eq!(kept.gains, last.look.gains(state(&FakeRig::two_displays(), 1).gains));
        clean(&plan);
    }

    #[test]
    fn anything_but_keep_puts_every_display_back() {
        let before = [0, 1].map(|i| state(&FakeRig::two_displays(), i));
        let set = Command::Set(setting(20, -20, 5));
        // Without an answer the window has closed.
        for (name, end) in [("undo", Some(Command::Undo)), ("closed", None)] {
            let commands: Vec<Command> = [set, Command::Next, set].into_iter().chain(end).collect();
            let (result, rig, plan) = play(name, 0, &commands);
            assert_eq!(result.ok(), end.map(|_| Ending::Undone), "{name}");
            assert_eq!([0, 1].map(|i| state(&rig, i)), before, "{name}");
            assert!(store::by_eye(&plan.dirs.data, &plan.displays[0].key).is_none());
            clean(&plan);
        }
    }

    #[test]
    fn a_display_without_controls_is_named_and_nothing_stays_changed() {
        let mut rig = FakeRig::two_displays();
        rig.remove_control(1);
        let plan = Plan {
            displays: rig.displays().split_off(1),
            beside: "Other".into(),
            dirs: Dirs {
                data: "/nonexistent".into(),
                profiles: "/nonexistent".into(),
                recovery: "/nonexistent".into(),
            },
        };
        let ch = Channels {
            events: channel().0,
            commands: channel().1,
            cancel: Arc::default(),
        };
        let why = run(&plan, &mut rig, &ch).unwrap_err().to_string();
        assert!(why.contains(&plan.displays[0].name), "{why}");
    }
}
