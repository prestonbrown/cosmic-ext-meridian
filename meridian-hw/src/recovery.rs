//! Monitor snapshots on disk, so settings survive a crash or power cut mid-calibration.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use meridian_core::ddc::Snapshot;

/// `$XDG_STATE_HOME/meridian/restore`, or its default under the home directory.
pub fn default_dir() -> Option<PathBuf> {
    let state = crate::store::xdg_dir("XDG_STATE_HOME", ".local/state")?;
    Some(state.join("meridian/restore"))
}

fn file(dir: &Path, display: &str) -> PathBuf {
    dir.join(format!("{display}.json"))
}

/// Writes the snapshot and returns once it is on disk.
pub fn save(dir: &Path, display: &str, snapshot: &Snapshot) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let path = file(dir, display);
    let partial = path.with_extension("partial");
    let mut f = File::create(&partial)?;
    f.write_all(&serde_json::to_vec_pretty(snapshot)?)?;
    f.sync_all()?;
    fs::rename(&partial, &path)?;
    File::open(dir)?.sync_all()
}

/// The snapshot left by a run that did not finish. A file that cannot be read is an error,
/// not an absence: it means a monitor may still hold changed settings.
pub fn load(dir: &Path, display: &str) -> io::Result<Option<Snapshot>> {
    match fs::read(file(dir, display)) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Forgets the snapshot, once the monitor is restored or its new settings accepted.
pub fn clear(dir: &Path, display: &str) -> io::Result<()> {
    fs::remove_file(file(dir, display))
}

/// Keeps a monitor as it now is, though it was never restored. The snapshot stays on disk
/// under another name.
pub fn set_aside(dir: &Path, display: &str) -> io::Result<()> {
    let path = file(dir, display);
    fs::rename(&path, path.with_extension("set-aside"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use meridian_core::sim::SimPanel;

    #[test]
    fn snapshot_is_found_until_cleared_and_damage_is_an_error() {
        let dir = std::env::temp_dir().join(format!("meridian-recovery-{}", std::process::id()));
        let snap = Snapshot::capture(&mut SimPanel::u4025qw().control(), &mut |_| Ok(())).unwrap();
        assert_eq!(load(&dir, "A").unwrap(), None);
        save(&dir, "A", &snap).unwrap();
        assert_eq!(load(&dir, "A").unwrap(), Some(snap));
        assert_eq!(load(&dir, "B").unwrap(), None);
        fs::write(file(&dir, "B"), "{").unwrap();
        assert!(load(&dir, "B").is_err());
        set_aside(&dir, "B").unwrap();
        assert_eq!(load(&dir, "B").unwrap(), None);
        clear(&dir, "A").unwrap();
        assert_eq!(load(&dir, "A").unwrap(), None);
        fs::remove_dir_all(&dir).unwrap();
    }
}
