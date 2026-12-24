//! Measurements in plain words.

use meridian_core::color::{Chromaticity, Xyz};
use meridian_core::ddc::{PanelState, is_user_preset};
use meridian_core::gamut::{self, Triangle};
use meridian_core::goal::{Goal, Target};
use meridian_hw::session::{DisplayPlan, SRGB_PRESET, balance};
use meridian_hw::setup::{BEFORE, Setup};
use meridian_hw::store::{self, ByEye, Kind, Record};

pub const GOALS: [&str; 4] = ["Vivid", "Accurate", "Photo editing", "Print matching"];

pub fn goal_detail(goal: Goal) -> &'static str {
    match goal {
        Goal::Vivid => "Bright, with every color the display can show",
        Goal::Accurate => "Colors as the web and most apps intend them",
        Goal::Photo => "Full color range with a detailed profile, for photo apps",
        Goal::Print => "Warmer and dimmer, like paper under a viewing lamp",
    }
}

/// How a chosen brightness compares with the goal's own.
pub fn brightness(chosen: f64, standard: f64) -> String {
    let percent = ((chosen / standard - 1.0) * 100.0).round();
    match percent {
        0.0 => "Standard for this goal".into(),
        p if p > 0.0 => format!("{p:.0}% brighter than standard"),
        p => format!("{:.0}% dimmer than standard", -p),
    }
}

pub fn age(seconds: u64) -> String {
    let count = |n: u64, unit: &str| format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" });
    match seconds {
        0..60 => "just now".into(),
        60..3600 => count(seconds / 60, "minute"),
        3600..86_400 => count(seconds / 3600, "hour"),
        _ => count(seconds / 86_400, "day"),
    }
}

/// What a setup does to each of these displays.
pub fn setup(setup: &Setup, displays: &[&DisplayPlan]) -> String {
    let one = |d: &&DisplayPlan| {
        let state = setup.displays.get(&d.key)?;
        let mode = if state.preset == SRGB_PRESET {
            " in sRGB mode"
        } else {
            ""
        };
        Some(format!("{} at {}{mode}", d.sized_name(), state.brightness))
    };
    let all: Vec<String> = displays.iter().filter_map(one).collect();
    if all.is_empty() {
        "Its displays are not connected".into()
    } else {
        all.join(", ")
    }
}

/// How a display is set now, where it can tell.
#[derive(Debug, Clone, Copy, Default)]
pub struct Standing<'a> {
    pub state: Option<&'a PanelState>,
    /// The setup the displays are in.
    pub setup: Option<&'a str>,
}

/// The state of a display, from its history (oldest first), its last match by eye and how it
/// is set. True when it was measured and can be relied on.
pub fn status(history: &[Record], eye: Option<&ByEye>, is: Standing, now: u64) -> (bool, String) {
    let calibration = store::calibration_for(history, is.state);
    // After a later match by eye or in a setup, the monitor can be back as it was measured.
    let stands = calibration.is_some_and(|c| is.state.is_some_and(|s| c.stands(s)));
    let newest = store::calibration_for(history, None);
    let eye = eye.filter(|e| !stands && newest.is_none_or(|c| e.taken_at >= c.taken_at));
    let eye = eye.filter(|e| {
        is.state.is_none_or(|s| {
            let gains_hold = !is_user_preset(s.preset) || e.gains.is_none_or(|g| g == s.gains);
            e.brightness == s.brightness && gains_hold
        })
    });
    let by_eye = eye.map(|e| {
        let when = age(now.saturating_sub(e.taken_at));
        match &e.beside {
            Some(beside) => format!("matched by eye with the {beside}, {when}"),
            None => format!("brightness set by eye, {when}"),
        }
    });
    let Some(calibration) = calibration else {
        let text = match (is.setup, by_eye) {
            (Some(setup), _) => format!("Not calibrated, set to “{setup}”"),
            (None, Some(matched)) => format!("Not calibrated, {matched}"),
            (None, None) => "Not calibrated yet".into(),
        };
        return (false, text);
    };
    let calibrated = format!("Calibrated {}", age(now.saturating_sub(calibration.taken_at)));
    if let Some(state) = is.state.filter(|_| !stands) {
        if !calibration.in_mode(state) {
            return (
                false,
                format!("{calibrated}, but the monitor is now in another color mode"),
            );
        }
        if let Some(setup) = is.setup {
            return (setup != BEFORE, format!("{calibrated}, now set to “{setup}”"));
        }
        if by_eye.is_none() {
            return (
                false,
                format!("{calibrated}, but the monitor's settings have changed since"),
            );
        }
    }
    if let Some(matched) = by_eye {
        return (true, format!("{calibrated}, then {matched}"));
    }
    // A check made with other settings says nothing about these.
    let same = |r: &Record| (r.brightness, r.gains) == (calibration.brightness, calibration.gains);
    let mut checks = history.iter().rev().filter(|r| r.kind == Kind::Check);
    if let Some(check) = checks.find(|r| r.taken_at >= calibration.taken_at && same(r)) {
        let checked = age(now.saturating_sub(check.taken_at));
        return if holds(check, calibration) {
            (true, format!("{calibrated}, still accurate when checked {checked}"))
        } else {
            (false, format!("Drifted when checked {checked}. Calibrate it again."))
        };
    }
    match calibration.matched_with.as_slice() {
        [] => (true, calibrated),
        names => {
            let how = if calibration.as_seen { " as you saw it" } else { "" };
            (true, format!("{calibrated}, matched with {}{how}", names.join(" and ")))
        }
    }
}

/// Whether a later check still agrees with the calibration it checked.
pub fn holds(check: &Record, calibration: &Record) -> bool {
    let moved = check.white_point().delta_uv(calibration.white_point());
    let dimmer = (check.white.y / calibration.white.y - 1.0).abs();
    check.accuracy.is_good() && moved <= 0.004 && dimmer <= 0.1
}

/// The tint of a white beside the target, or `None` when it looks neutral.
pub fn tint(white: Xyz, target: &Target) -> Option<&'static str> {
    if white.chromaticity().delta_uv(target.white) <= 0.004 {
        return None;
    }
    let [r, g, b] = balance(white, *target).rgb;
    // The channel furthest from the other two names the tint.
    let pulls = [
        (r - (g + b) / 2.0, "red", "cyan"),
        (g - (r + b) / 2.0, "green", "magenta"),
        (b - (r + g) / 2.0, "blue", "yellow"),
    ];
    let (pull, more, less) = pulls
        .into_iter()
        .max_by(|a, b| a.0.abs().total_cmp(&b.0.abs()))
        .unwrap_or(pulls[0]);
    Some(if pull > 0.0 { more } else { less })
}

pub fn white_words(white: Xyz, target: &Target) -> String {
    match tint(white, target) {
        None => "Neutral white".into(),
        Some(t) if white.chromaticity().delta_uv(target.white) > 0.010 => format!("Clearly {t}"),
        Some(t) => format!("Slightly {t}"),
    }
}

/// Screen color for a swatch of `white` as it looks beside the target white.
pub fn swatch(white: Xyz, target: &Target) -> [f32; 3] {
    let rgb = balance(white, *target).rgb;
    let top = rgb.iter().copied().fold(f64::MIN_POSITIVE, f64::max);
    rgb.map(|c| (c / top).clamp(0.0, 1.0).powf(1.0 / 2.2) as f32)
}

/// How a display's colors compare with sRGB, which most pictures and sites are made for.
pub fn range_words(shown: &Triangle) -> String {
    let srgb = gamut::triangle(gamut::SRGB);
    // Rounded down, so only full coverage is called that.
    let covers = (gamut::coverage(shown, &srgb) * 100.0 + 1e-6).floor() as u32;
    let wider = (gamut::area(shown) / gamut::area(&srgb) - 1.0) * 100.0;
    if wider >= 5.0 {
        format!("{covers}% of sRGB, and {wider:.0}% wider")
    } else {
        format!("{covers}% of sRGB")
    }
}

/// How two calibrated displays compare to the eye.
pub fn match_words(a: &Record, b: &Record) -> String {
    if a.as_seen || b.as_seen {
        return "Set to what looked the same to you when you matched them by eye. The readings differ on purpose."
            .into();
    }
    let (low, high) = (a.white.y.min(b.white.y), a.white.y.max(b.white.y));
    side_by_side(a.white_point().delta_uv(b.white_point()), (high / low - 1.0) * 100.0)
}

/// Two matched displays beside each other: the distance between their whites in u'v', and how
/// much brighter the brighter one is, in percent.
fn side_by_side(whites_apart: f64, percent: f64) -> String {
    let brightness = if percent <= 3.0 {
        "Brightness matches".to_string()
    } else {
        format!("Brightness differs by {percent:.0}%")
    };
    let white = match whites_apart {
        ..=0.002 => "White matches",
        ..=0.004 => "White nearly matches",
        ..=0.01 => "White is slightly different",
        _ => "White is different",
    };
    format!("{brightness}. {white}.")
}

/// Screen colors for a color aimed for and the one measured, seen against the display's own
/// white. What the window cannot show is darkened and then grayed, both equally, so a
/// difference stays visible.
pub fn chip(wanted: Xyz, measured: Xyz, white: Chromaticity) -> [[f32; 3]; 2] {
    let own = Target {
        white,
        luminance: 1.0,
        ..Goal::Accurate.target()
    };
    let linear = [wanted, measured].map(|c| (c.y, balance(c, own).rgb.map(|v| v * c.y)));
    let top = linear.iter().flat_map(|(_, rgb)| *rgb).fold(1.0, f64::max);
    let mut keep = 1f64;
    for (gray, rgb) in linear {
        for v in rgb.into_iter().filter(|v| *v < 0.0) {
            keep = keep.min(gray / (gray - v));
        }
    }
    linear.map(|(gray, rgb)| rgb.map(|v| ((gray + (v - gray) * keep) / top).clamp(0.0, 1.0).powf(1.0 / 2.2) as f32))
}

pub fn chromaticity(c: Chromaticity) -> String {
    format!("x {:.4}, y {:.4}", c.x, c.y)
}

#[cfg(test)]
mod tests {
    use super::*;
    use meridian_core::color::{D50, D65};
    use meridian_hw::store::Accuracy;

    fn record(taken_at: u64, kind: Kind) -> Record {
        let target = Goal::Accurate.target();
        Record {
            taken_at,
            kind,
            goal: Goal::Accurate,
            target,
            white: D65.at_luminance(120.0),
            before: None,
            delta_uv: 0.0,
            accuracy: Accuracy {
                average: 0.6,
                worst: 1.8,
            },
            checked: vec![],
            primaries: None,
            preset: None,
            brightness: None,
            gains: None,
            profile: "p.icc".into(),
            meter_type: "e".into(),
            patches: 90,
            matched_with: vec![],
            as_seen: false,
        }
    }

    #[test]
    fn status_follows_the_latest_result() {
        let day = 86_400;
        assert!(!status(&[], None, Standing::default(), 0).0);
        let mut first = record(0, Kind::Calibration);
        first.matched_with = vec!["U3415W".into()];
        assert_eq!(
            status(std::slice::from_ref(&first), None, Standing::default(), 3 * day),
            (true, "Calibrated 3 days ago, matched with U3415W".into())
        );
        let good = record(2 * day, Kind::Check);
        assert!(status(&[first.clone(), good.clone()], None, Standing::default(), 3 * day).0);
        let mut warm = good.clone();
        warm.white = D50.at_luminance(120.0);
        let (ok, text) = status(&[first.clone(), warm], None, Standing::default(), 3 * day);
        assert!(!ok && text.starts_with("Drifted"), "{text}");
        let mut dim = good;
        dim.white = D65.at_luminance(100.0);
        let drifted = [first, dim];
        assert!(!status(&drifted, None, Standing::default(), 3 * day).0);
        let eye = |taken_at| ByEye {
            taken_at,
            beside: Some("Other".into()),
            brightness: 40,
            gains: None,
            pair: None,
        };
        // A match by eye counts from when it was made, until the next calibration.
        let (ok, text) = status(&drifted, Some(&eye(2 * day)), Standing::default(), 3 * day);
        assert!(
            ok && text.ends_with("then matched by eye with the Other, 1 day ago"),
            "{text}"
        );
        let (_, text) = status(
            &[record(day, Kind::Calibration)],
            Some(&eye(0)),
            Standing::default(),
            3 * day,
        );
        assert_eq!(text, "Calibrated 2 days ago");
        let (ok, text) = status(&[], Some(&eye(0)), Standing::default(), day);
        assert!(!ok && text.contains("by eye"), "{text}");
    }

    #[test]
    fn a_monitor_that_was_changed_is_not_called_calibrated() {
        let calibration = Record {
            preset: Some(0x0C),
            brightness: Some(48),
            gains: Some([97, 91, 100]),
            target: Goal::Vivid.target(),
            ..record(0, Kind::Calibration)
        };
        let older = Record {
            preset: None,
            ..calibration.clone()
        };
        let by_eye = ByEye {
            taken_at: 5,
            beside: None,
            brightness: 81,
            gains: Some([97, 91, 100]),
            pair: None,
        };
        let state = |preset, brightness, gains| PanelState {
            preset,
            brightness,
            contrast: 75,
            gains,
        };
        let same = state(0x0C, 48, [97, 91, 100]);
        let brighter = state(0x0C, 81, [97, 91, 100]);
        let other_color = state(0x0C, 48, [97, 91, 99]);
        let srgb = state(SRGB_PRESET, 48, [97, 91, 100]);
        let cases = [
            (&calibration, None, same, true, "ago"),
            (&calibration, None, brighter, false, "settings"),
            (&calibration, Some(&by_eye), brighter, true, "by eye"),
            (&calibration, Some(&by_eye), same, true, "ago"),
            (&calibration, Some(&by_eye), other_color, false, "settings"),
            (&calibration, None, other_color, false, "settings"),
            (&calibration, None, srgb, false, "mode"),
            (&older, Some(&by_eye), srgb, false, "mode"),
            (&older, None, same, true, "ago"),
        ];
        for (record, eye, state, good, word) in cases {
            let is = Standing {
                state: Some(&state),
                setup: None,
            };
            let (ok, text) = status(std::slice::from_ref(record), eye, is, 60);
            assert!(ok == good && text.contains(word), "{state:?}: {text}");
        }
        for (state, word) in [(brighter, "by eye"), (same, "yet")] {
            let is = Standing {
                state: Some(&state),
                setup: None,
            };
            let (ok, text) = status(&[], Some(&by_eye), is, 60);
            assert!(!ok && text.contains(word), "{text}");
        }
        // A setup is how the user wants it, in the mode that was calibrated.
        for (state, good) in [(brighter, true), (srgb, false)] {
            let is = Standing {
                state: Some(&state),
                setup: Some("Day"),
            };
            let (ok, text) = status(std::slice::from_ref(&calibration), None, is, 60);
            assert_eq!((ok, text.contains("Day")), (good, good), "{text}");
        }
        let is = Standing {
            state: Some(&brighter),
            setup: Some("Before calibration"),
        };
        let (ok, text) = status(std::slice::from_ref(&calibration), None, is, 60);
        assert!(!ok && text.contains("Before calibration"), "{text}");
    }

    #[test]
    fn each_calibration_and_check_speaks_for_its_own_settings() {
        let made = |taken_at, kind, preset, brightness| Record {
            preset: Some(preset),
            brightness: Some(brightness),
            gains: Some([97, 91, 100]),
            ..record(taken_at, kind)
        };
        let drifted = |r: Record| Record {
            white: D50.at_luminance(120.0),
            ..r
        };
        let vivid = made(0, Kind::Calibration, 0x0C, 48);
        let accurate = made(100, Kind::Calibration, SRGB_PRESET, 60);
        let state = |preset, brightness| PanelState {
            preset,
            brightness,
            contrast: 75,
            gains: [97, 91, 100],
        };
        let tell = |history: &[Record], state: PanelState| {
            let is = Standing {
                state: Some(&state),
                setup: Some("Day"),
            };
            status(history, None, is, 200)
        };
        // An earlier calibration holds again once its settings do.
        let both = [vivid.clone(), accurate.clone()];
        assert_eq!(tell(&both, state(0x0C, 48)), (true, "Calibrated 3 minutes ago".into()));
        assert_eq!(
            tell(&both, state(SRGB_PRESET, 60)),
            (true, "Calibrated 1 minute ago".into())
        );
        // A setup does not hide that the display drifted.
        let check = drifted(made(150, Kind::Check, 0x0C, 48));
        let (ok, text) = tell(&[vivid.clone(), accurate.clone(), check], state(0x0C, 48));
        assert!(!ok && text.starts_with("Drifted"), "{text}");
        // A check with other settings is not a drift.
        let elsewhere = drifted(made(150, Kind::Check, 0x0C, 90));
        assert!(tell(&[vivid, elsewhere], state(0x0C, 48)).0);
    }

    #[test]
    fn brightness_is_told_against_the_goal() {
        assert_eq!(brightness(160.0, 160.0), "Standard for this goal");
        assert_eq!(brightness(240.0, 160.0), "50% brighter than standard");
        assert_eq!(brightness(90.0, 120.0), "25% dimmer than standard");
    }

    #[test]
    fn measured_factory_white_is_called_green_and_the_fix_neutral() {
        let target = Goal::Accurate.target();
        // The U4025QW before and after its first real adjustment.
        let before = Chromaticity { x: 0.3099, y: 0.3474 }.at_luminance(249.4);
        let after = Chromaticity { x: 0.3111, y: 0.3296 }.at_luminance(117.0);
        assert_eq!(white_words(before, &target), "Clearly green");
        assert_eq!(white_words(after, &target), "Neutral white");
        let [r, g, b] = swatch(before, &target);
        assert!(g > r && g > b);
    }

    #[test]
    fn two_displays_are_compared_with_each_other_not_the_target() {
        let a = record(0, Kind::Calibration);
        let mut b = a.clone();
        b.white = D65.at_luminance(114.0);
        assert_eq!(match_words(&a, &b), "Brightness differs by 5%. White matches.");
        b.white = Chromaticity { x: 0.3110, y: 0.3418 }.at_luminance(120.0);
        assert!(match_words(&a, &b).starts_with("Brightness matches. White is slightly different"));
        b.as_seen = true;
        assert!(match_words(&a, &b).contains("by eye"));
    }

    #[test]
    fn matched_displays_are_compared_without_contradiction() {
        assert_eq!(side_by_side(0.001, 0.0), "Brightness matches. White matches.");
        assert_eq!(side_by_side(0.003, 3.0), "Brightness matches. White nearly matches.");
        assert_eq!(
            side_by_side(0.008, 1.0),
            "Brightness matches. White is slightly different."
        );
        assert_eq!(side_by_side(0.02, 8.0), "Brightness differs by 8%. White is different.");
    }

    #[test]
    fn color_range_is_told_against_srgb() {
        let srgb = gamut::triangle(gamut::SRGB);
        assert_eq!(range_words(&srgb), "100% of sRGB");
        let p3 = [(0.680, 0.320), (0.265, 0.690), (0.150, 0.060)].map(|(x, y)| Chromaticity { x, y });
        let words = range_words(&gamut::triangle(p3));
        assert!(
            words.starts_with("100% of sRGB, and ") && words.ends_with("% wider"),
            "{words}"
        );
    }

    #[test]
    fn a_chip_of_the_display_white_is_white_and_gray_is_neutral() {
        let green = Chromaticity { x: 0.3110, y: 0.3418 };
        let [white, gray] = chip(green.at_luminance(1.0), green.at_luminance(0.2), green);
        assert!(white.iter().all(|c| (c - 1.0).abs() < 0.001), "{white:?}");
        let [r, g, b] = gray;
        assert!((r - g).abs() < 0.001 && (g - b).abs() < 0.001 && (0.4..0.6).contains(&g));
    }

    #[test]
    fn a_white_that_drifted_does_not_look_like_the_one_aimed_for() {
        let [wanted, measured] = chip(D65.at_luminance(1.0), D50.at_luminance(1.0), D50);
        assert!(wanted[2] - wanted[0] > 0.1, "not bluer: {wanted:?}");
        assert!((measured[2] - measured[0]).abs() < 0.001, "{measured:?}");
    }

    #[test]
    fn a_wrong_color_outside_srgb_still_looks_wrong() {
        // Two greens no sRGB window can show, clearly different from each other.
        let a = Chromaticity { x: 0.265, y: 0.690 }.at_luminance(0.6);
        let b = Chromaticity { x: 0.230, y: 0.700 }.at_luminance(0.6);
        let [a, b] = chip(a, b, D65);
        let most = (0..3).map(|i| (a[i] - b[i]).abs()).fold(0.0, f32::max);
        assert!(most > 0.02, "{a:?} and {b:?} look alike");
        assert!(a[1] > a[0] && a[1] > a[2], "no longer green: {a:?}");
    }

    #[test]
    fn ages_read_naturally() {
        assert_eq!(age(5), "just now");
        assert_eq!(age(60), "1 minute ago");
        assert_eq!(age(7300), "2 hours ago");
        assert_eq!(age(86_400), "1 day ago");
    }
}
