//! Monitor snapshots on disk, so settings survive a crash or power cut mid-calibration.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use meridian_core::ddc::Snapshot;
use serde::{Deserialize, Serialize};

use crate::session::DisplayPlan;

/// A snapshot with what it takes to find its monitor again.
#[derive(Serialize, Deserialize)]
struct Saved {
    identity: String,
    connector: String,
    /// Connectors of the identical monitors there were.
    twins: Vec<String>,
    snapshot: Snapshot,
}

/// A file that may hold a display's settings.
enum Found {
    Ours(PathBuf, Box<Snapshot>),
    /// It cannot be read, or it belongs to one of several identical monitors and nothing
    /// says which.
    Unclear(PathBuf, io::Error),
}

/// `$XDG_STATE_HOME/meridian/restore`, or its default under the home directory.
pub fn default_dir() -> Option<PathBuf> {
    let state = crate::store::xdg_dir("XDG_STATE_HOME", ".local/state")?;
    Some(state.join("meridian/restore"))
}

fn file(dir: &Path, display: &DisplayPlan) -> PathBuf {
    dir.join(format!("{}-{}.json", display.identity, display.connector))
}

fn find(dir: &Path, display: &DisplayPlan) -> io::Result<Option<Found>> {
    let entries = match fs::read_dir(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    let mut unclear = None;
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_none_or(|x| x != "json") {
            continue;
        }
        let saved: Saved = match fs::read(&path).and_then(|b| Ok(serde_json::from_slice(&b)?)) {
            Ok(saved) => saved,
            Err(e) if path == file(dir, display) => return Ok(Some(Found::Unclear(path, e))),
            Err(_) => continue,
        };
        if saved.identity != display.identity || display.twins.contains(&saved.connector) {
            continue;
        }
        // The only monitor of its kind may have moved to another port.
        let only_one = saved.twins.is_empty() && display.twins.is_empty();
        if saved.connector == display.connector || only_one {
            return Ok(Some(Found::Ours(path, Box::new(saved.snapshot))));
        }
        let why = format!(
            "one of several identical monitors was left changed; connect it to {} again",
            saved.connector
        );
        unclear = Some(Found::Unclear(path, io::Error::other(why)));
    }
    Ok(unclear)
}

/// Writes the snapshot and returns once it is on disk.
pub fn save(dir: &Path, display: &DisplayPlan, snapshot: &Snapshot) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let saved = Saved {
        identity: display.identity.clone(),
        connector: display.connector.clone(),
        twins: display.twins.clone(),
        snapshot: snapshot.clone(),
    };
    write_to_disk(&file(dir, display), &serde_json::to_vec_pretty(&saved)?)
}

/// Replaces a file as a whole, and returns once it would survive a power cut.
pub(crate) fn write_to_disk(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let partial = path.with_extension("partial");
    let mut f = File::create(&partial)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    fs::rename(&partial, path)?;
    path.parent().map_or(Ok(()), |dir| File::open(dir)?.sync_all())
}

/// The snapshot left by a run that did not finish. A file that cannot be read, or whose
/// monitor cannot be told, is an error and not an absence: changed settings may remain.
pub fn load(dir: &Path, display: &DisplayPlan) -> io::Result<Option<Snapshot>> {
    match find(dir, display)? {
        Some(Found::Ours(_, snapshot)) => Ok(Some(*snapshot)),
        Some(Found::Unclear(_, e)) => Err(e),
        None => Ok(None),
    }
}

/// Forgets the snapshot, once the monitor is restored or its new settings accepted.
pub fn clear(dir: &Path, display: &DisplayPlan) -> io::Result<()> {
    match find(dir, display)? {
        Some(Found::Ours(path, _)) => fs::remove_file(path),
        Some(Found::Unclear(_, e)) => Err(e),
        None => Ok(()),
    }
}

/// Keeps a monitor as it now is, though it was never restored. The snapshot stays on disk
/// under another name.
pub fn set_aside(dir: &Path, display: &DisplayPlan) -> io::Result<()> {
    while let Some(Found::Ours(path, _) | Found::Unclear(path, _)) = find(dir, display)? {
        fs::rename(&path, path.with_extension("set-aside"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use meridian_core::sim::SimPanel;

    fn display(identity: &str, connector: &str, twins: &[&str]) -> DisplayPlan {
        DisplayPlan {
            key: identity.into(),
            identity: identity.into(),
            name: identity.into(),
            connector: connector.into(),
            twins: twins.iter().map(|t| (*t).to_string()).collect(),
            desk: None,
            meter_type: "e".into(),
        }
    }

    fn snapshot() -> Snapshot {
        Snapshot::capture(&mut SimPanel::u4025qw().control(), &mut |_| Ok(())).unwrap()
    }

    fn dir(test: &str) -> PathBuf {
        std::env::temp_dir().join(format!("meridian-recovery-{}-{test}", std::process::id()))
    }

    #[test]
    fn snapshot_is_found_until_cleared_and_damage_is_an_error() {
        let dir = dir("basic");
        let (a, b) = (display("A", "DP-1", &[]), display("B", "DP-2", &[]));
        assert_eq!(load(&dir, &a).unwrap(), None);
        save(&dir, &a, &snapshot()).unwrap();
        assert_eq!(load(&dir, &a).unwrap(), Some(snapshot()));
        assert_eq!(load(&dir, &b).unwrap(), None);
        fs::write(file(&dir, &b), "{").unwrap();
        assert!(load(&dir, &b).is_err());
        set_aside(&dir, &b).unwrap();
        assert_eq!(load(&dir, &b).unwrap(), None);
        clear(&dir, &a).unwrap();
        assert_eq!(load(&dir, &a).unwrap(), None);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_snapshot_follows_a_single_monitor_but_never_changes_twins() {
        let dir = dir("twins");
        save(&dir, &display("A", "DP-1", &[]), &snapshot()).unwrap();
        // Moved to another port, or joined by a twin later.
        assert!(load(&dir, &display("A", "DP-2", &[])).unwrap().is_some());
        assert!(load(&dir, &display("A", "DP-1", &["DP-3"])).unwrap().is_some());
        assert!(load(&dir, &display("A", "DP-3", &["DP-1"])).unwrap().is_none());
        clear(&dir, &display("A", "DP-2", &[])).unwrap();

        save(&dir, &display("A", "DP-1", &["DP-3"]), &snapshot()).unwrap();
        // Its twin is off: still the same monitor on the same port.
        assert!(load(&dir, &display("A", "DP-1", &[])).unwrap().is_some());
        // Only the other port is in use: it could be either of them.
        let other = display("A", "DP-3", &[]);
        assert!(load(&dir, &other).is_err());
        assert!(clear(&dir, &other).is_err());
        set_aside(&dir, &other).unwrap();
        assert_eq!(load(&dir, &other).unwrap(), None);
        fs::remove_dir_all(&dir).unwrap();
    }
}
