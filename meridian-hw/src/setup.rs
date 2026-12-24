//! Named sets of monitor settings, for going from one to another without a new calibration.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::{fs, io};

use anyhow::{Context, Result, bail};
use meridian_core::ddc::{PanelState, Snapshot};
use serde::{Deserialize, Serialize};

use crate::recovery::write_to_disk;
use crate::session::{self, Dirs, DisplayPlan, Ending, Rig, keep_safe, now, restore_leftovers};

/// Monitor settings by display key.
pub type States = BTreeMap<String, PanelState>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Setup {
    pub name: String,
    pub saved_at: u64,
    pub displays: States,
}

impl Setup {
    pub fn new(name: &str, displays: States) -> Self {
        Self {
            name: name.into(),
            saved_at: now(),
            displays,
        }
    }

    /// Every display of this setup that is connected stands as it says, and one is.
    pub fn in_use(&self, states: &States) -> bool {
        let mut here = self
            .displays
            .iter()
            .filter_map(|(key, wanted)| Some((wanted, states.get(key)?)))
            .peekable();
        here.peek().is_some() && here.all(|(wanted, is)| wanted.looks_like(is))
    }
}

fn file(data: &Path) -> PathBuf {
    data.join("setups.json")
}

/// The saved setups in the order they were made.
pub fn load(data: &Path) -> io::Result<Vec<Setup>> {
    match fs::read(file(data)) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// Adds a setup, in place of one with the same name. Displays only the old one knew are kept.
pub fn add(data: &Path, mut setup: Setup) -> io::Result<Vec<Setup>> {
    let mut all = load(data)?;
    match all.iter_mut().find(|s| s.name == setup.name) {
        Some(same) => {
            for (key, state) in std::mem::take(&mut same.displays) {
                setup.displays.entry(key).or_insert(state);
            }
            *same = setup;
        }
        None => all.push(setup),
    }
    save(data, all)
}

pub fn remove(data: &Path, name: &str) -> io::Result<Vec<Setup>> {
    let mut all = load(data)?;
    all.retain(|s| s.name != name);
    save(data, all)
}

/// Setups taken out of the list that can still be put back, each with where it stood, in the
/// order they were taken out. Kept on disk, so closing the app loses none of them.
fn removed_file(data: &Path) -> PathBuf {
    data.join("removed-setups.json")
}

fn load_removed(data: &Path) -> io::Result<Vec<(usize, Setup)>> {
    match fs::read(removed_file(data)) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

fn save_removed(data: &Path, removed: &[(usize, Setup)]) -> io::Result<()> {
    if removed.is_empty() {
        return forget_removed(data);
    }
    fs::create_dir_all(data)?;
    write_to_disk(&removed_file(data), &serde_json::to_vec_pretty(removed)?)
}

/// Like [`remove`], keeping the setup for [`put_back_removed`].
pub fn set_aside(data: &Path, name: &str) -> io::Result<Vec<Setup>> {
    let mut all = load(data)?;
    let Some(at) = all.iter().position(|s| s.name == name) else {
        return Ok(all);
    };
    let mut removed = load_removed(data)?;
    removed.retain(|(_, s)| s.name != name);
    removed.push((at, all.remove(at)));
    save_removed(data, &removed)?;
    save(data, all)
}

/// The names of the setups that can be put back.
pub fn removed(data: &Path) -> Vec<String> {
    let all = load(data).unwrap_or_default();
    let removed = load_removed(data).unwrap_or_default();
    let gone = removed
        .into_iter()
        .filter(|(_, r)| all.iter().all(|s| s.name != r.name));
    gone.map(|(_, r)| r.name).collect()
}

/// Puts every removed setup back where it stood.
pub fn put_back_removed(data: &Path) -> io::Result<Vec<Setup>> {
    let mut all = load(data)?;
    for (at, setup) in load_removed(data)?.into_iter().rev() {
        if all.iter().all(|s| s.name != setup.name) {
            all.insert(at.min(all.len()), setup);
        }
    }
    let all = save(data, all)?;
    forget_removed(data)?;
    Ok(all)
}

/// Makes every removal final.
pub fn forget_removed(data: &Path) -> io::Result<()> {
    match fs::remove_file(removed_file(data)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn save(data: &Path, all: Vec<Setup>) -> io::Result<Vec<Setup>> {
    fs::create_dir_all(data)?;
    write_to_disk(&file(data), &serde_json::to_vec_pretty(&all)?)?;
    Ok(all)
}

/// The setup that leads back to how the displays were before Meridian first changed them.
pub const BEFORE: &str = "Before calibration";

/// Adds how each display is set to [`BEFORE`], unless that setup has the display already.
/// Returns what to tell the user when it cannot be saved.
pub fn keep_before(rig: &mut dyn Rig, displays: &[DisplayPlan], data: &Path) -> Option<String> {
    let all = match load(data) {
        Ok(all) => all,
        Err(e) => return Some(format!("“{BEFORE}” was not saved: your setups cannot be read ({e}).")),
    };
    let kept = all.iter().find(|s| s.name == BEFORE).map(|s| &s.displays);
    let missing = displays.iter().filter(|d| kept.is_none_or(|k| !k.contains_key(&d.key)));
    let missing: Vec<DisplayPlan> = missing.cloned().collect();
    let states = read(rig, &missing);
    let silent = missing.iter().filter(|d| !states.contains_key(&d.key));
    let silent: Vec<String> = silent.map(DisplayPlan::sized_name).collect();
    if !states.is_empty()
        && let Err(e) = add(data, Setup::new(BEFORE, states))
    {
        return Some(format!("“{BEFORE}” was not saved: {e}."));
    }
    (!silent.is_empty()).then(|| {
        format!(
            "The settings of the {} could not be read, so they are not in “{BEFORE}”.",
            silent.join(" and the ")
        )
    })
}

/// How the displays are set now. Those that cannot tell are left out.
pub fn read(rig: &mut dyn Rig, displays: &[DisplayPlan]) -> States {
    let state = |d: &DisplayPlan| PanelState::read(&mut rig.control(d).ok()??).ok();
    let states: Vec<_> = displays.iter().map(state).collect();
    let found = displays.iter().zip(states);
    found.filter_map(|(d, s)| Some((d.key.clone(), s?))).collect()
}

/// Sets the connected displays as the setup has them: all of them, or after an error none.
pub fn apply(setup: &Setup, rig: &mut dyn Rig, displays: &[DisplayPlan], dirs: &Dirs) -> Result<()> {
    restore_leftovers(rig, displays, &dirs.recovery)?;
    let mut snapshots = Vec::new();
    let result = set_all(setup, rig, displays, &dirs.recovery, &mut snapshots);
    let never = AtomicBool::new(false);
    session::finish(result, rig, displays, &snapshots, &dirs.recovery, &never).map(|_| ())
}

fn set_all(
    setup: &Setup,
    rig: &mut dyn Rig,
    displays: &[DisplayPlan],
    dir: &Path,
    snapshots: &mut Vec<(usize, Snapshot)>,
) -> Result<Ending> {
    let mut any = false;
    for (index, display) in displays.iter().enumerate() {
        let Some(wanted) = setup.displays.get(&display.key) else {
            continue;
        };
        any = true;
        let mut control = rig
            .control(display)?
            .with_context(|| format!("{} cannot be adjusted from the computer", display.name))?;
        if PanelState::read(&mut control)?.looks_like(wanted) {
            continue;
        }
        keep_safe(index, display, dir, snapshots, |save| wanted.apply(&mut control, save))
            .with_context(|| format!("{} did not take the settings", display.name))?;
    }
    if !any {
        bail!("none of the displays in “{}” is connected", setup.name);
    }
    Ok(Ending::Kept)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::FakeRig;
    use crate::recovery;

    fn dirs(test: &str) -> Dirs {
        let root = std::env::temp_dir().join(format!("meridian-setup-{}-{test}", std::process::id()));
        Dirs {
            data: root.join("data"),
            profiles: root.join("icc"),
            recovery: root.join("restore"),
        }
    }

    fn clean(dirs: &Dirs, displays: &[DisplayPlan]) {
        for d in displays {
            assert!(recovery::load(&dirs.recovery, d).unwrap().is_none());
        }
        let _ = fs::remove_dir_all(dirs.data.parent().unwrap());
    }

    /// A vivid and a matched setup, with the displays left in the matched one.
    fn two_setups(rig: &mut FakeRig) -> [Setup; 2] {
        let displays = rig.displays();
        let set = |rig: &FakeRig, i: usize, preset, brightness, gains| {
            rig.panel(i).with(|m| {
                m.preset = preset;
                m.brightness = brightness;
                m.user_gains.insert(0x0C, gains);
            });
        };
        set(rig, 0, 0x0C, 81, [97, 91, 100]);
        set(rig, 1, 0x0C, 100, [93, 94, 96]);
        let vivid = Setup::new("Vivid", read(rig, &displays));
        set(rig, 0, 0x01, 60, [97, 91, 100]);
        set(rig, 1, 0x0C, 90, [91, 98, 98]);
        [vivid, Setup::new("Matched", read(rig, &displays))]
    }

    #[test]
    fn going_from_one_setup_to_another_and_back_sets_every_display() {
        let mut rig = FakeRig::two_displays();
        let displays = rig.displays();
        let dirs = dirs("switch");
        let [vivid, matched] = two_setups(&mut rig);
        for (to, from) in [(&vivid, &matched), (&matched, &vivid)] {
            apply(to, &mut rig, &displays, &dirs).unwrap();
            let states = read(&mut rig, &displays);
            assert!(to.in_use(&states), "{}", to.name);
            assert!(!from.in_use(&states), "{}", from.name);
        }
        clean(&dirs, &displays);
    }

    #[test]
    fn a_display_that_fails_takes_the_others_back_with_it() {
        let mut rig = FakeRig::two_displays();
        let displays = rig.displays();
        let dirs = dirs("fails");
        let [vivid, _] = two_setups(&mut rig);
        let before = [0, 1].map(|i| rig.panel(i).with(|m| m.state()));
        rig.remove_control(1);
        let why = apply(&vivid, &mut rig, &displays, &dirs).unwrap_err().to_string();
        assert!(why.contains(&displays[1].name), "{why}");
        assert_eq!([0, 1].map(|i| rig.panel(i).with(|m| m.state())), before);
        clean(&dirs, &displays);
    }

    #[test]
    fn the_setup_from_before_is_saved_once_and_never_replaced() {
        let mut rig = FakeRig::two_displays();
        let displays = rig.displays();
        let dirs = dirs("before");
        let first = [0, 1].map(|i| PanelState::read(&mut rig.panel(i).control()).unwrap());
        assert_eq!(keep_before(&mut rig, &displays, &dirs.data), None);
        rig.panel(0).with(|m| m.brightness = 7);
        assert_eq!(keep_before(&mut rig, &displays, &dirs.data), None);
        let all = load(&dirs.data).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].name, "Before calibration");
        assert_eq!([0, 1].map(|i| all[0].displays[&displays[i].key]), first);
        clean(&dirs, &displays);
    }

    #[test]
    fn a_display_first_calibrated_later_joins_the_setup_from_before() {
        let mut rig = FakeRig::two_displays();
        let displays = rig.displays();
        let dirs = dirs("before-later");
        let first = [0, 1].map(|i| PanelState::read(&mut rig.panel(i).control()).unwrap());
        assert_eq!(keep_before(&mut rig, &displays[..1], &dirs.data), None);
        rig.panel(0).with(|m| m.brightness = 7);
        assert_eq!(keep_before(&mut rig, &displays, &dirs.data), None);
        rig.panel(1).with(|m| m.brightness = 8);
        let all = load(&dirs.data).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!([0, 1].map(|i| all[0].displays[&displays[i].key]), first);
        apply(&all[0], &mut rig, &displays, &dirs).unwrap();
        let now = [0, 1].map(|i| PanelState::read(&mut rig.panel(i).control()).unwrap());
        assert_eq!(now, first);
        clean(&dirs, &displays);
    }

    #[test]
    fn a_display_that_cannot_be_read_is_named_and_the_other_is_saved() {
        let mut rig = FakeRig::two_displays();
        let displays = rig.displays();
        let dirs = dirs("before-silent");
        rig.remove_control(1);
        let said = keep_before(&mut rig, &displays, &dirs.data).unwrap();
        assert!(
            said.contains(&displays[1].name) && !said.contains(&displays[0].name),
            "{said}"
        );
        let all = load(&dirs.data).unwrap();
        assert_eq!(all[0].displays.keys().collect::<Vec<_>>(), [&displays[0].key]);
        fs::write(file(&dirs.data), "[").unwrap();
        assert!(keep_before(&mut rig, &displays[..1], &dirs.data).is_some());
        assert_eq!(fs::read(file(&dirs.data)).unwrap(), b"[");
        clean(&dirs, &[]);
    }

    #[test]
    fn displays_that_are_not_connected_are_left_out() {
        let mut rig = FakeRig::two_displays();
        let displays = rig.displays();
        let dirs = dirs("away");
        let [vivid, _] = two_setups(&mut rig);
        let here = &displays[..1];
        apply(&vivid, &mut rig, here, &dirs).unwrap();
        assert!(vivid.in_use(&read(&mut rig, here)));
        assert!(!vivid.in_use(&States::new()));
        let elsewhere = Setup::new("Office", States::from([("OTHER".into(), vivid.displays["SIM-WIDE"])]));
        assert!(apply(&elsewhere, &mut rig, &displays, &dirs).is_err());
        clean(&dirs, &displays);
    }

    #[test]
    fn removed_setups_come_back_where_they_stood_until_forgotten() {
        let dirs = dirs("removed");
        let data = &dirs.data;
        let setup = |name: &str, brightness| {
            let state = PanelState {
                preset: 1,
                brightness,
                contrast: 75,
                gains: [100; 3],
            };
            Setup::new(name, States::from([("A".into(), state)]))
        };
        let names = || load(data).unwrap().into_iter().map(|s| s.name).collect::<Vec<_>>();
        for s in [setup("Day", 90), setup("Desk", 50), setup("Night", 20)] {
            add(data, s).unwrap();
        }
        let before = load(data).unwrap();

        set_aside(data, "Desk").unwrap();
        set_aside(data, "Day").unwrap();
        assert_eq!(names(), ["Night"]);
        assert_eq!(removed(data), ["Desk", "Day"]);
        assert_eq!(put_back_removed(data).unwrap(), before);
        assert!(removed(data).is_empty());

        set_aside(data, "Desk").unwrap();
        forget_removed(data).unwrap();
        assert_eq!(put_back_removed(data).unwrap().len(), 2, "a forgotten removal stays");

        set_aside(data, "Day").unwrap();
        add(data, setup("Day", 10)).unwrap();
        assert!(
            removed(data).is_empty(),
            "a new setup of that name replaces the removed one"
        );
        put_back_removed(data).unwrap();
        assert_eq!(names(), ["Night", "Day"]);
        assert_eq!(load(data).unwrap()[1].displays["A"].brightness, 10);
        clean(&dirs, &[]);
    }

    #[test]
    fn a_name_is_used_once_and_a_damaged_file_is_not_replaced() {
        let dirs = dirs("file");
        let setup = |name: &str, brightness| {
            let state = PanelState {
                preset: 1,
                brightness,
                contrast: 75,
                gains: [100; 3],
            };
            Setup::new(name, States::from([("A".into(), state)]))
        };
        assert!(load(&dirs.data).unwrap().is_empty());
        for s in [setup("Day", 90), setup("Night", 20), setup("Day", 80)] {
            add(&dirs.data, s).unwrap();
        }
        let all = load(&dirs.data).unwrap();
        let shown: Vec<_> = all
            .iter()
            .map(|s| (s.name.as_str(), s.displays["A"].brightness))
            .collect();
        assert_eq!(shown, [("Day", 80), ("Night", 20)]);
        assert_eq!(remove(&dirs.data, "Day").unwrap(), all[1..]);
        let away = Setup::new("Night", States::from([("B".into(), all[1].displays["A"])]));
        assert_eq!(add(&dirs.data, away).unwrap()[0].displays.len(), 2);
        fs::write(file(&dirs.data), "[").unwrap();
        assert!(add(&dirs.data, setup("Day", 90)).is_err());
        assert_eq!(fs::read(file(&dirs.data)).unwrap(), b"[");
        clean(&dirs, &[]);
    }
}
