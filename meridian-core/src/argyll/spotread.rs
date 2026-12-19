//! `spotread` output.

use crate::color::Xyz;

/// The XYZ of a ` Result is XYZ: X Y Z, ...` line, or `None` for any other line.
pub fn parse_result(line: &str) -> Option<Xyz> {
    let rest = line.trim_start().strip_prefix("Result is XYZ:")?;
    let triple = rest.split(',').next()?;
    let mut nums = triple.split_whitespace().map(str::parse::<f64>);
    let xyz = Xyz::new(nums.next()?.ok()?, nums.next()?.ok()?, nums.next()?.ok()?);
    nums.next().is_none().then_some(xyz)
}

/// Printed when spotread is ready for the next key.
const READY: &str = "any other key to take a reading:";
/// Printed instead after a reading fails.
const RETRY: &str = "any other key to retry:";

/// What spotread has said since the last key was sent.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    /// Still working.
    Pending,
    /// Ready for a key; the reading it just took, if any.
    Ready(Option<Xyz>),
    /// The reading failed, with spotread's own words.
    Failed(String),
}

pub fn parse_reply(text: &str) -> Reply {
    if let Some(end) = text.find(RETRY) {
        let said = text[..end].lines().map(str::trim).filter(|l| !l.is_empty());
        // The last line is the start of the retry prompt itself.
        let mut lines: Vec<&str> = said.collect();
        lines.pop();
        return Reply::Failed(lines.join(" "));
    }
    if text.contains(READY) {
        return Reply::Ready(text.lines().find_map(parse_result));
    }
    Reply::Pending
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_spyder5_readings() {
        let lines = include_str!("../../tests/fixtures/spotread-results.txt");
        let got: Vec<Xyz> = lines.lines().filter_map(parse_result).collect();
        assert_eq!(got.len(), 4);
        assert_eq!(got[0], Xyz::new(216.495770, 237.413196, 250.681705));
        // spotread's own Yxy for that reading.
        let c = got[0].chromaticity();
        assert!((c.x - 0.307265).abs() < 1e-6 && (c.y - 0.336952).abs() < 1e-6, "{c:?}");
    }

    #[test]
    fn other_lines_are_not_results() {
        for line in [
            "Place instrument on spot to be measured,",
            "",
            " Result is XYZ: 1.0 2.0, Yxy: 2.0 0.3 0.3",
            " Result is XYZ: 1.0 two 3.0, Yxy: 2.0 0.3 0.3",
            " Result is XYZ: 1.0 2.0 3.0 4.0, Yxy: 2.0 0.3 0.3",
        ] {
            assert_eq!(parse_result(line), None, "{line:?}");
        }
    }

    #[test]
    fn lab_mode_suffix_is_ignored() {
        let line = " Result is XYZ: 95.047000 100.000000 108.883000, D50 Lab: 100.0 0.0 0.0";
        assert_eq!(parse_result(line), Some(Xyz::new(95.047, 100.0, 108.883)));
    }

    const SESSION: &str = include_str!("../../tests/fixtures/spotread-session.txt");

    #[test]
    fn real_session_is_ready_then_returns_a_reading() {
        let first = SESSION.find(READY).unwrap() + READY.len();
        assert_eq!(parse_reply(&SESSION[..first - 1]), Reply::Pending);
        assert_eq!(parse_reply(&SESSION[..first]), Reply::Ready(None));
        // The meter was in the dark: zero is a reading, not a failure.
        let dark = Xyz::new(0.0, 0.0, 0.0);
        assert_eq!(parse_reply(&SESSION[first..]), Reply::Ready(Some(dark)));
    }

    #[test]
    fn failed_reading_carries_spotreads_words() {
        let text = "\n\nSpot read stopped at user request!\nHit Esc or Q to give up, any other key to retry:";
        assert_eq!(
            parse_reply(text),
            Reply::Failed("Spot read stopped at user request!".into())
        );
    }
}
