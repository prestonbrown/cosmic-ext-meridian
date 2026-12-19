//! Argyll's patch, profile and lookup tools.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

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

fn run(mut command: Command) -> Result<Output> {
    let name = command.get_program().to_string_lossy().into_owned();
    let out = command
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("could not start Argyll's {name}"))?;
    if !out.status.success() {
        let said = [out.stdout, out.stderr].concat();
        let said = String::from_utf8_lossy(&said);
        let last = said.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("no message");
        bail!("{name} failed: {last}");
    }
    Ok(out)
}

/// `count` patches spread over the display's colors, at least 60.
pub fn patches(work: &Path, count: usize) -> Result<Vec<[u8; 3]>> {
    let mut c = Command::new("targen");
    // 2 white, 2 black, 10 steps of each channel and 13 of gray; the rest fill the space.
    c.args(["-d3", "-G", "-e2", "-B2", "-s10", "-g13", "-f"])
        .arg(count.max(60).to_string())
        .arg(work.join("patches"));
    run(c)?;
    let text = fs::read_to_string(work.join("patches.ti1"))?;
    parse_ti1(&text).context("targen wrote a patch file Meridian cannot read")
}

/// Builds `<work>/profile.icc` from measurements.
pub fn profile(work: &Path, samples: &[Sample], kind: ProfileKind, name: &str) -> Result<std::path::PathBuf> {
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
    run(c)?;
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
