//! What Meridian remembers about each display: one file per calibration or check, each with
//! its own time. Everything the app shows about the past is rebuilt from these files.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use meridian_core::color::{Chromaticity, Xyz};
use meridian_core::goal::{Goal, Target};
use serde::{Deserialize, Serialize};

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
    /// The brightness and gain settings, on monitors Meridian can control.
    pub brightness: Option<u16>,
    pub gains: Option<[u16; 3]>,
    pub profile: PathBuf,
    pub meter_type: String,
    pub patches: usize,
    /// Names of the displays this one was matched with.
    pub matched_with: Vec<String>,
}

impl Record {
    /// The white point is where it was aimed, as far as an eye can tell.
    pub fn white_on_target(&self) -> bool {
        self.delta_uv <= 0.004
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
    let dir = dir.join(display);
    fs::create_dir_all(&dir)?;
    let kind = match record.kind {
        Kind::Calibration => "calibration",
        Kind::Check => "check",
    };
    let path = dir.join(format!("{:012}-{kind}.json", record.taken_at));
    let partial = path.with_extension("partial");
    fs::write(&partial, serde_json::to_vec_pretty(record)?)?;
    fs::rename(partial, &path)?;
    Ok(path)
}

/// Every readable record for a display, oldest first.
pub fn history(dir: &Path, display: &str) -> Vec<Record> {
    let mut all: Vec<Record> = fs::read_dir(dir.join(display))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| serde_json::from_slice(&fs::read(e.path()).ok()?).ok())
        .collect();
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
        brightness: Some(40),
        gains: Some([100, 94, 99]),
        profile: "/tmp/x.icc".into(),
        meter_type: "e".into(),
        patches: 90,
        matched_with: vec![],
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
        let times: Vec<u64> = history(&dir, "A").iter().map(|r| r.taken_at).collect();
        assert_eq!(times, [900_000_000, 1_900_000_000]);
        assert!(history(&dir, "B").is_empty());
        fs::remove_dir_all(dir).unwrap();
    }
}
