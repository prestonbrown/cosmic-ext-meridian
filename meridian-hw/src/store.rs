//! What Meridian remembers about each display: one file per calibration or check, each with
//! its own time. Everything the app shows about the past is rebuilt from these files.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use meridian_core::color::{Chromaticity, Xyz};
use meridian_core::ddc::{PanelState, is_user_preset};
use meridian_core::goal::{Gamut, Goal, Target};
use serde::{Deserialize, Serialize};

use crate::session::SRGB_PRESET;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Calibration,
    Check,
}

/// How far measured colors were from what the profile expects, in ΔE2000.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Accuracy {
    pub average: f64,
    pub worst: f64,
}

impl Accuracy {
    /// Differences this small are not visible outside a side-by-side test.
    pub fn is_good(self) -> bool {
        self.average <= 2.0 && self.worst <= 5.0
    }
}

/// A color measured to check the profile, with white at Y = 1.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Checked {
    /// What the profile expects.
    pub wanted: Xyz,
    pub measured: Xyz,
    pub delta_e: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    /// When the measurements were finished, in seconds since 1970.
    pub taken_at: u64,
    pub kind: Kind,
    pub goal: Goal,
    /// What was aimed for, after any limit from matching.
    pub target: Target,
    pub white: Xyz,
    /// The display's white before anything was adjusted.
    pub before: Option<Xyz>,
    pub delta_uv: f64,
    pub accuracy: Accuracy,
    #[serde(default)]
    pub checked: Vec<Checked>,
    /// Full red, green and blue as measured.
    #[serde(default)]
    pub primaries: Option<[Xyz; 3]>,
    /// The color preset, brightness and gain settings, on monitors Meridian can control.
    #[serde(default)]
    pub preset: Option<u16>,
    pub brightness: Option<u16>,
    pub gains: Option<[u16; 3]>,
    pub profile: PathBuf,
    pub meter_type: String,
    pub patches: usize,
    /// Names of the displays this one was matched with.
    pub matched_with: Vec<String>,
    /// Aimed at what looked the same to the user, not at the same readings.
    #[serde(default)]
    pub as_seen: bool,
}

impl Record {
    /// The white point is where it was aimed, as far as an eye can tell.
    pub fn white_on_target(&self) -> bool {
        self.delta_uv <= 0.004
    }

    /// Whether a monitor set like this is in the color mode that was measured.
    pub fn in_mode(&self, state: &PanelState) -> bool {
        match self.preset {
            Some(preset) => preset == state.preset,
            // A record without it still tells that the display's full range was measured.
            None => self.target.gamut == Gamut::Srgb || state.preset != SRGB_PRESET,
        }
    }

    /// Whether a monitor set like this is set as it was measured.
    pub fn stands(&self, state: &PanelState) -> bool {
        self.in_mode(state)
            && self.brightness.is_none_or(|b| b == state.brightness)
            && (!is_user_preset(state.preset) || self.gains.is_none_or(|g| g == state.gains))
    }

    pub fn white_point(&self) -> Chromaticity {
        self.white.chromaticity()
    }
}

/// `$<var>` when it is an absolute path, otherwise `fallback` under the home directory.
pub fn xdg_dir(var: &str, fallback: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(fallback)))
}

/// Returns the record's file.
pub fn add(dir: &Path, display: &str, record: &Record) -> io::Result<PathBuf> {
    let kind = match record.kind {
        Kind::Calibration => "calibration",
        Kind::Check => "check",
    };
    write(dir, display, &format!("{:012}-{kind}.json", record.taken_at), record)
}

fn write(dir: &Path, display: &str, name: &str, record: &impl Serialize) -> io::Result<PathBuf> {
    let dir = dir.join(display);
    fs::create_dir_all(&dir)?;
    let path = dir.join(name);
    let partial = path.with_extension("partial");
    fs::write(&partial, serde_json::to_vec_pretty(record)?)?;
    fs::rename(partial, &path)?;
    Ok(path)
}

/// Every readable file in `dir` whose name ends in one of `kinds`.
fn read_all<T: for<'a> Deserialize<'a>>(dir: &Path, kinds: &[&str]) -> Vec<T> {
    let files = fs::read_dir(dir).into_iter().flatten().flatten();
    let wanted = |name: &str| kinds.iter().any(|k| name.ends_with(k));
    files
        .filter(|e| e.file_name().to_str().is_some_and(wanted))
        .filter_map(|e| serde_json::from_slice(&fs::read(e.path()).ok()?).ok())
        .collect()
}

/// A display the user matched with another by looking at both.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ByEye {
    pub taken_at: u64,
    /// The display it was compared with, or `None` when it was the one that looked right and
    /// only its brightness was changed.
    pub beside: Option<String>,
    pub brightness: u16,
    /// `None` in a mode that fixes them.
    pub gains: Option<[u16; 3]>,
    #[serde(default)]
    pub pair: Option<Pair>,
}

/// Two displays set so that they looked the same to the user. Measured again like this, they
/// tell how the readings differ when they do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pair {
    /// The key of the display that looked right.
    pub beside: String,
    pub beside_state: PanelState,
    pub state: PanelState,
}

pub fn add_by_eye(dir: &Path, display: &str, record: &ByEye) -> io::Result<PathBuf> {
    write(dir, display, &format!("{:012}-eye.json", record.taken_at), record)
}

/// The last time this display was matched by eye.
pub fn by_eye(dir: &Path, display: &str) -> Option<ByEye> {
    by_eyes(dir, display).into_iter().max_by_key(|r| r.taken_at)
}

fn by_eyes(dir: &Path, display: &str) -> Vec<ByEye> {
    read_all(&dir.join(display), &["-eye.json"])
}

/// What the user last matched by eye among these displays, by the key of the display that was
/// moved. All of them were compared with the same one.
pub fn seen_alike(dir: &Path, displays: &[&str]) -> BTreeMap<String, Pair> {
    let mut all: Vec<(u64, &str, Pair)> = Vec::new();
    for display in displays {
        let pairs = by_eyes(dir, display).into_iter();
        let pairs = pairs.filter_map(|e| Some((e.taken_at, *display, e.pair?)));
        all.extend(pairs.filter(|(_, _, p)| displays.contains(&p.beside.as_str())));
    }
    all.sort_by_key(|(taken_at, ..)| *taken_at);
    let Some(beside) = all.last().map(|(_, _, p)| p.beside.clone()) else {
        return BTreeMap::new();
    };
    // Later ones replace earlier ones.
    let same = all.into_iter().filter(|(_, d, p)| p.beside == beside && *d != beside);
    same.map(|(_, display, pair)| (display.to_string(), pair)).collect()
}

/// The calibration that tells most about a display set like this: the newest one made with
/// these settings, or else in this color mode, or else of all.
pub fn calibration_for<'a>(history: &'a [Record], state: Option<&PanelState>) -> Option<&'a Record> {
    let newest = |fits: &dyn Fn(&Record) -> bool| {
        let mut made = history.iter().rev().filter(|r| r.kind == Kind::Calibration);
        made.find(|r| fits(r))
    };
    let of_state = state.and_then(|s| newest(&|r| r.stands(s)).or_else(|| newest(&|r| r.in_mode(s))));
    of_state.or_else(|| newest(&|_| true))
}

/// Every readable calibration and check of a display, oldest first.
pub fn history(dir: &Path, display: &str) -> Vec<Record> {
    let mut all: Vec<Record> = read_all(&dir.join(display), &["-calibration.json", "-check.json"]);
    all.sort_by_key(|r| r.taken_at);
    all
}

#[cfg(test)]
pub(crate) fn sample(taken_at: u64, kind: Kind) -> Record {
    Record {
        taken_at,
        kind,
        goal: Goal::Accurate,
        target: Goal::Accurate.target(),
        white: Xyz::new(114.0, 120.0, 130.7),
        before: Some(Xyz::new(220.0, 250.0, 250.0)),
        delta_uv: 0.001,
        accuracy: Accuracy {
            average: 0.5,
            worst: 1.5,
        },
        checked: Vec::new(),
        primaries: None,
        preset: Some(0x0C),
        brightness: Some(40),
        gains: Some([100, 94, 99]),
        profile: "/tmp/x.icc".into(),
        meter_type: "e".into(),
        patches: 90,
        matched_with: vec![],
        as_seen: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_comes_back_in_time_order_and_skips_damage() {
        let dir = std::env::temp_dir().join(format!("meridian-store-{}", std::process::id()));
        add(&dir, "A", &sample(1_900_000_000, Kind::Check)).unwrap();
        add(&dir, "A", &sample(900_000_000, Kind::Calibration)).unwrap();
        fs::write(dir.join("A/junk.json"), "{").unwrap();
        for (taken_at, beside) in [(2_000_000_000, "new"), (1_000_000_000, "old")] {
            let eye = ByEye {
                taken_at,
                beside: Some(beside.into()),
                brightness: 40,
                gains: None,
                pair: None,
            };
            add_by_eye(&dir, "A", &eye).unwrap();
        }
        add(&dir, "B", &sample(1, Kind::Calibration)).unwrap();
        assert_eq!(by_eye(&dir, "B"), None);
        assert_eq!(by_eye(&dir, "A").unwrap().beside.as_deref(), Some("new"));
        let times: Vec<u64> = history(&dir, "A").iter().map(|r| r.taken_at).collect();
        assert_eq!(times, [900_000_000, 1_900_000_000]);
        assert!(history(&dir, "C").is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_newest_match_by_eye_decides_which_display_the_others_follow() {
        let dir = std::env::temp_dir().join(format!("meridian-seen-{}", std::process::id()));
        let state = |brightness| PanelState {
            preset: 0x0C,
            brightness,
            contrast: 75,
            gains: [100; 3],
        };
        // (display, taken at, beside)
        let made = [
            ("A", 10, Some("B")),
            ("B", 20, Some("A")),
            ("C", 15, Some("A")),
            ("C", 18, Some("A")),
            ("C", 30, None),
            ("A", 40, Some("AWAY")),
        ];
        for (display, taken_at, beside) in made {
            let eye = ByEye {
                taken_at,
                beside: None,
                brightness: 1,
                gains: None,
                pair: beside.map(|b| Pair {
                    beside: b.into(),
                    beside_state: state(50),
                    state: state(taken_at as u16),
                }),
            };
            add_by_eye(&dir, display, &eye).unwrap();
        }
        let seen = seen_alike(&dir, &["A", "B", "C"]);
        let shown: Vec<_> = seen
            .iter()
            .map(|(d, p)| (d.as_str(), p.beside.as_str(), p.state.brightness))
            .collect();
        assert_eq!(shown, [("B", "A", 20), ("C", "A", 18)]);
        assert!(seen_alike(&dir, &["C"]).is_empty());
        fs::remove_dir_all(dir).unwrap();
    }
}
