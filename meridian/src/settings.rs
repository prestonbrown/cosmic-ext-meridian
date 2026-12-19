//! The choices the app remembers, in `$XDG_CONFIG_HOME/meridian/settings.json`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::{fs, io};

use meridian_core::color::{Chromaticity, D50, D65};
use meridian_core::goal::{Goal, Target};
use meridian_hw::hardware::DEFAULT_METER_TYPE;
use meridian_hw::store::xdg_dir;
use serde::{Deserialize, Serialize};

pub const WHITES: [(&str, Chromaticity); 4] = [
    ("D50, warm, for print", D50),
    ("D55", Chromaticity { x: 0.3324, y: 0.3474 }),
    ("D65, standard", D65),
    ("D75, cool", Chromaticity { x: 0.2990, y: 0.3149 }),
];

pub const PATCH_COUNTS: [(&str, usize); 2] = [("Fast", 90), ("Thorough", 400)];

/// A goal's numbers as the user changed them, with the default they were changed from, so a
/// later change to the default can be offered instead of hidden.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Custom {
    pub target: Target,
    pub based_on: Target,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub goal: Goal,
    pub matching: bool,
    /// Matching follows the last match by eye.
    pub as_seen: bool,
    pub thorough: bool,
    /// By goal name.
    custom: BTreeMap<String, Custom>,
    /// spotread's display type letter, by display key.
    meter_types: BTreeMap<String, String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            goal: Goal::Accurate,
            matching: true,
            as_seen: true,
            thorough: false,
            custom: BTreeMap::new(),
            meter_types: BTreeMap::new(),
        }
    }
}

impl Settings {
    pub fn path() -> Option<PathBuf> {
        Some(xdg_dir("XDG_CONFIG_HOME", ".config")?.join("meridian/settings.json"))
    }

    pub fn load(path: &Path) -> io::Result<Self> {
        match fs::read(path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let partial = path.with_extension("partial");
        fs::write(&partial, serde_json::to_vec_pretty(self)?)?;
        fs::rename(partial, path)
    }

    fn key(&self) -> String {
        format!("{:?}", self.goal)
    }

    pub fn target(&self) -> Target {
        self.custom.get(&self.key()).map_or(self.goal.target(), |c| c.target)
    }

    pub fn is_custom(&self) -> bool {
        self.custom.contains_key(&self.key())
    }

    /// The default this goal was customized from is no longer the default.
    pub fn default_moved_on(&self) -> bool {
        let current = self.goal.target();
        self.custom.get(&self.key()).is_some_and(|c| c.based_on != current)
    }

    pub fn change_target(&mut self, change: impl FnOnce(&mut Target)) {
        let default = self.goal.target();
        let mut custom = self.custom.get(&self.key()).copied().unwrap_or(Custom {
            target: default,
            based_on: default,
        });
        change(&mut custom.target);
        if custom.target == default {
            self.custom.remove(&self.key());
        } else {
            self.custom.insert(self.key(), custom);
        }
    }

    pub fn use_default_target(&mut self) {
        self.custom.remove(&self.key());
    }

    pub fn patches(&self) -> usize {
        PATCH_COUNTS[usize::from(self.thorough)].1
    }

    pub fn meter_type(&self, display: &str) -> &str {
        self.meter_types.get(display).map_or(DEFAULT_METER_TYPE, String::as_str)
    }

    pub fn set_meter_type(&mut self, display: &str, letter: &str) {
        self.meter_types.insert(display.into(), letter.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_belong_to_one_goal_and_undo_to_the_default() {
        let mut s = Settings::default();
        s.change_target(|t| t.luminance = 90.0);
        assert_eq!(s.target().luminance, 90.0);
        assert!(s.is_custom());
        s.goal = Goal::Vivid;
        assert_eq!(s.target(), Goal::Vivid.target());
        s.goal = Goal::Accurate;
        s.change_target(|t| t.luminance = Goal::Accurate.target().luminance);
        assert!(!s.is_custom());
    }

    #[test]
    fn a_changed_default_surfaces_until_accepted() {
        let mut s = Settings::default();
        s.change_target(|t| t.luminance = 90.0);
        assert!(!s.default_moved_on());
        // The same file, saved by a version whose default was 100.
        s.custom.get_mut("Accurate").unwrap().based_on.luminance = 100.0;
        assert!(s.default_moved_on());
        assert_eq!(s.target().luminance, 90.0);
        s.use_default_target();
        assert!(!s.default_moved_on());
        assert_eq!(s.target(), Goal::Accurate.target());
    }

    #[test]
    fn saved_settings_come_back_and_damage_is_an_error() {
        let dir = std::env::temp_dir().join(format!("meridian-settings-{}", std::process::id()));
        let path = dir.join("settings.json");
        assert_eq!(Settings::load(&path).unwrap(), Settings::default());
        let mut s = Settings {
            goal: Goal::Print,
            thorough: true,
            ..Settings::default()
        };
        s.change_target(|t| t.luminance = 80.0);
        s.set_meter_type("A", "B");
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path).unwrap(), s);
        assert_eq!(s.patches(), 400);
        fs::write(&path, "{").unwrap();
        assert!(Settings::load(&path).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
