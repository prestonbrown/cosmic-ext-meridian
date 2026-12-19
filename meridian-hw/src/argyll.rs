//! Argyll's patch, profile and lookup tools.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use meridian_core::argyll::cgats::{Sample, parse_ti1, write_ti3};
use meridian_core::color::Xyz;
use serde::{Deserialize, Serialize};

/// How much of the display's behavior the profile describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProfileKind {
    /// Three primaries and tone curves. Every color-managed app reads it.
    Matrix,
    /// A table of measured colors, with a matrix for apps that need one.
    Table,
}

/// Runs a tool to its end, or stops it when `cancel` is set.
fn run(mut command: Command, work: &Path, cancel: &AtomicBool) -> Result<()> {
    let name = command.get_program().to_string_lossy().into_owned();
    let log = work.join("argyll.log");
    let said = fs::File::create(&log)?;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(said.try_clone()?)
        .stderr(said)
        .spawn()
        .with_context(|| format!("could not start Argyll's {name}"))?;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("canceled");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    if !status.success() {
        let said = fs::read(&log).unwrap_or_default();
        let said = String::from_utf8_lossy(&said);
        let last = said.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("no message");
        bail!("{name} failed: {last}");
    }
    Ok(())
}

/// The patches measured when `asked` are asked for. Fewer than 60 describe a display poorly.
pub fn patch_count(asked: usize) -> usize {
    asked.max(60)
}

/// `patch_count(count)` patches spread over the display's colors.
pub fn patches(work: &Path, count: usize, cancel: &AtomicBool) -> Result<Vec<[u8; 3]>> {
    let mut c = Command::new("targen");
    // 2 white, 2 black, 10 steps of each channel and 13 of gray; the rest fill the space.
    c.args(["-d3", "-G", "-e2", "-B2", "-s10", "-g13", "-f"])
        .arg(patch_count(count).to_string())
        .arg(work.join("patches"));
    run(c, work, cancel)?;
    let text = fs::read_to_string(work.join("patches.ti1"))?;
    parse_ti1(&text).context("targen wrote a patch file Meridian cannot read")
}

/// Builds `<work>/profile.icc` from measurements.
pub fn profile(work: &Path, samples: &[Sample], kind: ProfileKind, name: &str, cancel: &AtomicBool) -> Result<PathBuf> {
    fs::write(work.join("profile.ti3"), write_ti3(samples, "Meridian"))?;
    let icc = work.join("profile.icc");
    let mut c = Command::new("colprof");
    c.arg("-qm")
        .arg(match kind {
            ProfileKind::Matrix => "-as",
            ProfileKind::Table => "-aX",
        })
        .args(["-C", "No copyright, use freely", "-A", "Meridian", "-D", name, "-O"])
        .arg(&icc)
        .arg(work.join("profile"));
    run(c, work, cancel)?;
    Ok(icc)
}

/// The colors the profile expects for each patch, with white at Y = 1.
pub fn predict(icc: &Path, patches: &[[u8; 3]]) -> Result<Vec<Xyz>> {
    let mut child = Command::new("xicclu")
        .args(["-v0", "-ff", "-ia", "-px", "-s255"])
        .arg(icc)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("could not start Argyll's xicclu")?;
    let input: String = patches.iter().map(|[r, g, b]| format!("{r} {g} {b}\n")).collect();
    // A few hundred bytes: they fit the pipe, so this cannot block on unread output.
    child.stdin.take().context("no stdin")?.write_all(input.as_bytes())?;
    let out = child.wait_with_output()?;
    let found: Vec<Xyz> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let n: Vec<f64> = l.split_whitespace().map_while(|w| w.parse().ok()).collect();
            <[f64; 3]>::try_from(n).ok().map(|[x, y, z]| Xyz::new(x, y, z))
        })
        .collect();
    if found.len() != patches.len() {
        bail!("xicclu answered {} of {} colors", found.len(), patches.len());
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn cancel_stops_a_running_tool_and_failures_carry_its_last_words() {
        let work = std::env::temp_dir().join(format!("meridian-argyll-{}", std::process::id()));
        fs::create_dir_all(&work).unwrap();
        let begun = Instant::now();
        let mut slow = Command::new("sleep");
        slow.arg("30");
        assert!(run(slow, &work, &AtomicBool::new(true)).is_err());
        assert!(begun.elapsed() < Duration::from_secs(5));
        let mut bad = Command::new("sh");
        bad.args(["-c", "echo first; echo no such patch >&2; exit 3"]);
        let e = run(bad, &work, &AtomicBool::new(false)).unwrap_err();
        assert_eq!(e.to_string(), "sh failed: no such patch");
        fs::remove_dir_all(work).unwrap();
    }
}
