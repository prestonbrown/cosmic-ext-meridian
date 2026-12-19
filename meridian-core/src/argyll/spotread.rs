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

/// Ends every request to set the meter up for zeroing.
const ZERO: &str = "or hit Esc or Q to abort";
/// Printed after a zeroing fails.
const ZERO_AGAIN: &str = "Hit any key to retry, or Esc or Q to abort:";

/// What a meter needs around it while it finds its own zero.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Zeroing {
    /// No light: a cap, a dark surface or its own base.
    Dark,
    /// Its white reference tile.
    Tile,
    /// Its dial turned to the calibration mark.
    Dial,
    /// Anything else, in spotread's own words.
    Other(String),
}

/// What spotread has said since the last key was sent.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    /// Still working.
    Pending,
    /// Ready for a key; the reading it just took, if any.
    Ready(Option<Xyz>),
    /// The reading failed, with spotread's own words.
    Failed(String),
    /// Waiting for a key once the meter is set up for zeroing.
    Zero(Zeroing),
    /// The zeroing failed. A key tries it again.
    ZeroFailed,
}

fn zeroing(asked: &str) -> Zeroing {
    let has = |words: &str| asked.contains(words);
    if has("cap on the instrument") || has("on light trap") {
        Zeroing::Dark
    } else if has("reflective white reference") {
        Zeroing::Tile
    } else if has("calibration position") {
        Zeroing::Dial
    } else {
        let lines = asked.lines().map(str::trim);
        let said: Vec<&str> = lines
            .filter(|l| !l.is_empty() && !l.contains("hit any key") && !l.contains("Hit any key"))
            .collect();
        Zeroing::Other(said.join(" ").trim_end_matches(',').to_string())
    }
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
    if text.contains(ZERO_AGAIN) {
        return Reply::ZeroFailed;
    }
    if let Some(end) = text.find(ZERO) {
        return Reply::Zero(zeroing(&text[..end]));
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

    /// What Argyll 3.3 prints in `inst_handle_calibrate`.
    #[test]
    fn a_meter_that_needs_zeroing_says_how() {
        let asks = [
            (
                "Place cap on the instrument, or place on a dark surface,\nor place on the calibration reference,\n and then hit any key to continue,\n",
                Zeroing::Dark,
            ),
            (
                "Place the instrument on its reflective white reference S/N 1234,\n and then hit any key to continue,\n",
                Zeroing::Tile,
            ),
            (
                "Set instrument sensor to calibration position,\n and then hit any key to continue,\n",
                Zeroing::Dial,
            ),
            (
                "Place the instrument on a 80% white test patch,\n and then hit any key to continue,\n",
                Zeroing::Other("Place the instrument on a 80% white test patch".into()),
            ),
        ];
        for (asked, expected) in asks {
            let text = format!("Init instrument success !\n\n{asked}");
            assert_eq!(parse_reply(&text), Reply::Pending, "before the question ends");
            for end in [
                " or hit Esc or Q to abort: ",
                " or hit Esc or Q to abort, or S to skip: ",
            ] {
                let asked = format!("\n{asked}{end}");
                assert_eq!(parse_reply(&asked), Reply::Zero(expected.clone()));
            }
        }
        let failed =
            "\nCalibration failed with 'Dark reading is too light' (x)\nHit any key to retry, or Esc or Q to abort:\n";
        assert_eq!(parse_reply(failed), Reply::ZeroFailed);
        let done = format!("\nCalibration complete\n\nPlace instrument on spot\nHit ESC or Q to exit, {READY} ");
        assert_eq!(parse_reply(&done), Reply::Ready(None));
    }
}
