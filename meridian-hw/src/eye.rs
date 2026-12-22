//! Matching displays by eye: the user moves one until it looks like another. Nothing is
//! measured, so the result is recorded as what it is.

use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, atomic::AtomicBool};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use meridian_core::ddc::{MonitorControl, PanelState, Snapshot, Vcp};
use meridian_core::eye::Look;

use crate::session::{Dirs, DisplayPlan, Ending, Rig, SRGB_PRESET, capture, now, restore_leftovers};
use crate::store::{self, ByEye, Pair};
use crate::{recovery, session, setup};

#[derive(Debug, Clone)]
pub struct Plan {
    /// The displays to move, one after another.
    pub displays: Vec<DisplayPlan>,
    /// The display that looks right, which they are compared with.
    pub beside: DisplayPlan,
    pub dirs: Dirs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Setting {
    pub look: Look,
    pub brightness: u16,
    /// The brightness of the display that looks right. `None` when it cannot be changed: it has
    /// no such control, or an earlier display was already matched to it.
    pub beside: Option<u16>,
}

/// The display that looks right, while its brightness can be changed.
struct Beside {
    control: Box<dyn MonitorControl>,
    before: Snapshot,
}

impl Beside {
    fn new(plan: &Plan, rig: &mut dyn Rig) -> Option<Self> {
        let mut control = rig.control(&plan.beside).ok().flatten()?;
        let before = Snapshot::without_gains(&mut control).ok()?;
        Some(Self { control, before })
    }

    /// Saves how it was before the first change.
    fn set(&mut self, brightness: u16, plan: &Plan, snapshots: &mut Vec<(usize, Snapshot)>) -> Result<()> {
        let index = plan.displays.len();
        if !snapshots.iter().any(|(i, _)| *i == index) {
            recovery::save(&plan.dirs.recovery, &plan.beside, &self.before)
                .with_context(|| format!("the settings of {} could not be saved", plan.beside.name))?;
            snapshots.push((index, self.before.clone()));
        }
        Ok(self.control.set(Vcp::Brightness, brightness)?)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Something the user should know that does not stop the match.
    Notice(String),
    /// The display, an index into the plan, can be moved, and stands like this.
    Ready {
        display: usize,
        start: Setting,
        /// False in the sRGB mode, which fixes the color. The brightness can still be moved.
        color: bool,
    },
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
    // A snapshot of the display that looks right has the index after the others.
    let all: Vec<DisplayPlan> = plan.displays.iter().chain([&plan.beside]).cloned().collect();
    restore_leftovers(rig, &all, &plan.dirs.recovery)?;
    if let Some(text) = setup::keep_before(rig, &all, &plan.dirs.data) {
        let _ = ch.events.send(Event::Notice(text));
    }
    let mut snapshots = Vec::new();
    let result = moves(plan, rig, ch, &mut snapshots);
    session::finish(result, rig, &all, &snapshots, &plan.dirs.recovery, &ch.cancel)
}

fn moves(plan: &Plan, rig: &mut dyn Rig, ch: &Channels, snapshots: &mut Vec<(usize, Snapshot)>) -> Result<Ending> {
    let mut records = Vec::new();
    let mut beside = Beside::new(plan, rig);
    // How the display that looks right stands, once the first one is matched to it.
    let mut beside_state = None;
    for (index, display) in plan.displays.iter().enumerate() {
        let cannot = || {
            format!(
                "{} cannot be adjusted from the computer. Start again and choose it as the one that looks right.",
                display.name
            )
        };
        let mut control = rig.control(display)?.with_context(cannot)?;
        let slot = capture(&mut control, index, display, &plan.dirs.recovery, snapshots)?.with_context(cannot)?;
        // Leaving the sRGB mode would lose its smaller color range, and any calibration made in it.
        let taken = snapshots.iter().find(|(i, _)| *i == index);
        let color = taken.is_none_or(|(_, s)| s.original.preset != SRGB_PRESET);
        control.set(Vcp::Preset, if color { slot.preset } else { SRGB_PRESET })?;
        let start = Setting {
            look: Look::default(),
            brightness: control.get(Vcp::Brightness)?,
            beside: beside.as_ref().map(|b| b.before.original.brightness),
        };
        let _ = ch.events.send(Event::Ready {
            display: index,
            start,
            color,
        });
        let gains = color.then_some(slot.gains);
        let mut set_beside = |brightness| match &mut beside {
            Some(b) => b.set(brightness, plan, snapshots),
            None => Ok(()),
        };
        let (setting, ended) = follow(&mut control, gains, start, &mut set_beside, ch)?;
        if let Some(b) = &mut beside {
            beside_state = PanelState::read(&mut b.control).ok();
        }
        let pair = beside_state.zip(PanelState::read(&mut control).ok());
        records.push((
            display,
            ByEye {
                taken_at: now(),
                beside: Some(plan.beside.sized_name()),
                brightness: setting.brightness,
                gains: gains.map(|g| setting.look.gains(g)),
                pair: pair.map(|(beside_state, state)| Pair {
                    beside: plan.beside.key.clone(),
                    beside_state,
                    state,
                }),
            },
        ));
        // A change now would undo the match just made.
        if let Some(b) = beside.take()
            && let Some(brightness) = setting.beside.filter(|now| *now != b.before.original.brightness)
        {
            let original = b.before.original;
            records.push((
                &plan.beside,
                ByEye {
                    taken_at: now(),
                    beside: None,
                    brightness,
                    gains: (original.preset != SRGB_PRESET).then_some(original.gains),
                    pair: None,
                },
            ));
        }
        match ended {
            Command::Undo => return Ok(Ending::Undone),
            Command::Keep => break,
            _ => {}
        }
    }
    let mut written = Vec::new();
    for (display, record) in records {
        match store::add_by_eye(&plan.dirs.data, &display.key, &record) {
            Ok(path) => written.push(path),
            Err(e) => {
                // Every display is put back, so none of them is matched.
                for path in written {
                    let _ = std::fs::remove_file(path);
                }
                return Err(e).context("the match could not be saved");
            }
        }
    }
    Ok(Ending::Kept)
}

/// Sets the display as the user moves it, and its color only with `gains`. Returns how it was
/// left, and what ended it.
fn follow(
    control: &mut Box<dyn MonitorControl>,
    gains: Option<[u16; 3]>,
    start: Setting,
    set_beside: &mut dyn FnMut(u16) -> Result<()>,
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
            if let Some(gains) = gains {
                let (from, to) = (now.look.gains(gains), wanted.look.gains(gains));
                if from != to {
                    control.set_gains(to)?;
                }
            }
            if wanted.brightness != now.brightness {
                control.set(Vcp::Brightness, wanted.brightness)?;
            }
            if let Some(brightness) = wanted.beside.filter(|b| now.beside != Some(*b)) {
                set_beside(brightness)?;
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

    use super::*;
    use crate::fake::FakeRig;

    fn setting(warmth: i16, green: i16, brightness: u16) -> Setting {
        Setting {
            look: Look { warmth, green },
            brightness,
            beside: None,
        }
    }

    /// Runs with every command already given, on the simulated displays from `first` on.
    fn play(test: &str, first: usize, commands: &[Command]) -> (Result<Ending>, FakeRig, Plan) {
        play_on(FakeRig::two_displays(), test, first, commands)
    }

    fn play_on(mut rig: FakeRig, test: &str, first: usize, commands: &[Command]) -> (Result<Ending>, FakeRig, Plan) {
        let root = std::env::temp_dir().join(format!("meridian-eye-{}-{test}", std::process::id()));
        let mut displays = rig.displays();
        let mut beside = displays[0].clone();
        if first == 0 {
            // One that is not connected, and so cannot be changed.
            beside.connector = "GONE".into();
            beside.identity = "gone".into();
        }
        let plan = Plan {
            displays: displays.split_off(first),
            beside,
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
        for d in plan.displays.iter().chain([&plan.beside]) {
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
        assert_eq!((now.brightness, Some(now.gains)), (33, kept.gains));
        assert_eq!((kept.brightness, kept.beside), (33, Some(plan.beside.sized_name())));
        assert!(store::by_eye(&plan.dirs.data, &plan.beside.key).is_none());
        assert_eq!(now.gains, last.look.gains(state(&FakeRig::two_displays(), 1).gains));
        clean(&plan);
    }

    #[test]
    fn the_display_that_looks_right_can_be_made_brighter_and_is_put_back_too() {
        let before = state(&FakeRig::two_displays(), 0);
        let both = Command::Set(Setting {
            beside: Some(91),
            ..setting(0, 0, 88)
        });
        for (name, end, kept) in [("both", Some(Command::Keep), true), ("both-closed", None, false)] {
            let commands: Vec<Command> = [both].into_iter().chain(end).collect();
            let (result, rig, plan) = play(name, 1, &commands);
            assert_eq!(result.is_ok(), kept);
            let brightness = if kept { 91 } else { before.brightness };
            assert_eq!(state(&rig, 0), PanelState { brightness, ..before }, "{name}");
            let keys = [plan.beside.key.as_str(), plan.displays[0].key.as_str()];
            let seen = store::seen_alike(&plan.dirs.data, &keys);
            assert_eq!(seen.len(), usize::from(kept));
            if let Some(pair) = seen.get(&plan.displays[0].key) {
                assert_eq!((pair.beside_state, pair.state), (state(&rig, 0), state(&rig, 1)));
            }
            let record = store::by_eye(&plan.dirs.data, &plan.beside.key);
            assert_eq!(
                record.map(|r| (r.brightness, r.beside)),
                kept.then_some((91, None)),
                "{name}"
            );
            clean(&plan);
        }
    }

    #[test]
    fn the_display_that_looks_right_stays_once_another_is_matched_to_it() {
        let both = Command::Set(Setting {
            beside: Some(91),
            ..setting(0, 0, 40)
        });
        let later = Command::Set(Setting {
            beside: Some(12),
            ..setting(0, 0, 41)
        });
        let commands = [both, Command::Next, later, Command::Keep];
        let (result, rig, plan) = play_on(FakeRig::three_displays(), "third", 1, &commands);
        assert_eq!(result.unwrap(), Ending::Kept);
        assert_eq!([0, 1, 2].map(|i| state(&rig, i).brightness), [91, 40, 41]);
        let keys = ["SIM-WIDE", "SIM-STANDARD", "SIM-THIRD"];
        let seen = store::seen_alike(&plan.dirs.data, &keys);
        assert!(seen.len() == 2 && seen.values().all(|p| p.beside_state.brightness == 91));
        clean(&plan);
    }

    #[test]
    fn a_match_first_saves_how_both_displays_were() {
        let before = [0, 1].map(|i| state(&FakeRig::two_displays(), i));
        let (_, _, plan) = play("setup-before", 1, &[Command::Set(setting(9, 9, 9)), Command::Keep]);
        let saved = crate::setup::load(&plan.dirs.data).unwrap();
        assert_eq!(saved.len(), 1);
        let keys = [&plan.beside.key, &plan.displays[0].key];
        assert_eq!(keys.map(|k| saved[0].displays[k]), before);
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
    fn an_srgb_mode_is_kept_and_only_its_brightness_moves() {
        let rig = FakeRig::two_displays();
        rig.panel(0).with(|m| m.preset = SRGB_PRESET);
        let before = state(&rig, 0);
        let moved = Command::Set(setting(20, 20, 41));
        let (result, rig, plan) = play_on(rig, "srgb", 0, &[moved, Command::Keep]);
        assert_eq!(result.unwrap(), Ending::Kept);
        let after = state(&rig, 0);
        assert_eq!(
            after,
            PanelState {
                brightness: 41,
                ..before
            }
        );
        let kept = store::by_eye(&plan.dirs.data, &plan.displays[0].key).unwrap();
        assert_eq!((kept.brightness, kept.gains), (41, None));
        clean(&plan);
    }

    #[test]
    fn a_record_that_cannot_be_written_takes_the_others_with_it() {
        let rig = FakeRig::two_displays();
        let before = [0, 1].map(|i| state(&rig, i));
        let data = std::env::temp_dir().join(format!("meridian-eye-{}-unsaved/data", std::process::id()));
        std::fs::create_dir_all(&data).unwrap();
        // A file where the second display's folder belongs.
        std::fs::write(data.join(&rig.displays()[1].key), "").unwrap();
        let set = Command::Set(setting(5, 5, 20));
        let (result, rig, plan) = play_on(rig, "unsaved", 0, &[set, Command::Next, set, Command::Keep]);
        assert!(result.is_err());
        assert_eq!([0, 1].map(|i| state(&rig, i)), before);
        assert!(store::by_eye(&data, &plan.displays[0].key).is_none());
        clean(&plan);
    }

    #[test]
    fn cancel_puts_the_display_back_while_the_user_is_still_moving_it() {
        let mut rig = FakeRig::two_displays();
        let before = state(&rig, 0);
        let (_, _, plan) = play("cancel", 0, &[Command::Undo]);
        let (events, shown) = channel();
        let (answers, commands) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let user = std::thread::spawn(move || {
            shown.recv().unwrap();
            answers.send(Command::Set(setting(9, 0, 10))).unwrap();
            stop.store(true, Ordering::Relaxed);
            // The window stays open until the run is over.
            shown.iter().count();
            drop(answers);
        });
        let ch = Channels {
            events,
            commands,
            cancel,
        };
        assert_eq!(run(&plan, &mut rig, &ch).unwrap(), Ending::Canceled);
        drop(ch);
        user.join().unwrap();
        assert_eq!(state(&rig, 0), before);
        clean(&plan);
    }

    #[test]
    fn settings_an_interrupted_run_left_are_restored_before_anything_is_saved() {
        let rig = FakeRig::two_displays();
        let before = state(&rig, 0);
        let display = &rig.displays()[0];
        let root = std::env::temp_dir().join(format!("meridian-eye-{}-left", std::process::id()));
        let dir = root.join("restore");
        Snapshot::capture(&mut rig.panel(0).control(), &mut |s| {
            recovery::save(&dir, display, s).unwrap();
            Ok(())
        })
        .unwrap();
        rig.panel(0).with(|m| m.brightness = 3);
        let (result, rig, plan) = play_on(rig, "left", 0, &[Command::Undo]);
        assert_eq!(result.unwrap(), Ending::Undone);
        assert_eq!(state(&rig, 0), before);
        let saved = crate::setup::load(&plan.dirs.data).unwrap();
        assert_eq!(saved[0].displays[&plan.displays[0].key], before);
        clean(&plan);
    }

    #[test]
    fn a_display_without_controls_is_named_and_nothing_stays_changed() {
        let rig = FakeRig::two_displays();
        let before = state(&rig, 0);
        rig.remove_control(1);
        let set = Command::Set(setting(9, 9, 9));
        let (result, rig, plan) = play_on(rig, "fixed", 0, &[set, Command::Next]);
        let why = result.unwrap_err().to_string();
        assert!(why.contains(&plan.displays[1].name), "{why}");
        assert_eq!(state(&rig, 0), before);
        clean(&plan);
    }
}
