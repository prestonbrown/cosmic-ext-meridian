//! Measurements in plain words.

use meridian_core::color::{Chromaticity, Xyz};
use meridian_core::goal::{Goal, Target};
use meridian_hw::session::{Balance, balance};
use meridian_hw::store::{Kind, Record};

pub const GOALS: [&str; 4] = ["Vivid", "Accurate", "Photo editing", "Print matching"];

pub fn goal_detail(goal: Goal) -> &'static str {
    match goal {
        Goal::Vivid => "Bright, with every color the display can show",
        Goal::Accurate => "Colors as the web and most apps intend them",
        Goal::Photo => "Full color range with a detailed profile, for photo apps",
        Goal::Print => "Warmer and dimmer, like paper under a viewing lamp",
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

/// The state of a display, from its history (oldest first).
pub fn status(history: &[Record], now: u64) -> (bool, String) {
    let Some(calibration) = history.iter().rfind(|r| r.kind == Kind::Calibration) else {
        return (false, "Not calibrated yet".into());
    };
    let calibrated = format!("Calibrated {}", age(now.saturating_sub(calibration.taken_at)));
    if let Some(check) = history.last().filter(|r| r.kind == Kind::Check) {
        let checked = age(now.saturating_sub(check.taken_at));
        return if holds(check, calibration) {
            (true, format!("{calibrated}, still accurate when checked {checked}"))
        } else {
            (false, format!("Drifted when checked {checked}. Calibrate it again."))
        };
    }
    match calibration.matched_with.as_slice() {
        [] => (true, calibrated),
        names => (true, format!("{calibrated}, matched with {}", names.join(" and "))),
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

/// What to turn on the monitor, for the control that is furthest off.
pub fn advice(b: &Balance) -> String {
    if b.luminance < 0.95 {
        return "Raise the brightness".into();
    }
    let top = b.rgb.iter().copied().fold(f64::MIN, f64::max);
    let low = b.rgb.iter().copied().fold(f64::MAX, f64::min);
    if top - low > 0.03 {
        let name = ["red", "green", "blue"][b.rgb.iter().position(|c| *c == top).unwrap_or(0)];
        return format!("Lower {name} a little");
    }
    if b.luminance > 1.05 {
        return "Lower the brightness".into();
    }
    "On target".into()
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
            brightness: None,
            gains: None,
            profile: "p.icc".into(),
            meter_type: "e".into(),
            patches: 90,
            matched_with: vec![],
        }
    }

    #[test]
    fn status_follows_the_latest_result() {
        let day = 86_400;
        assert!(!status(&[], 0).0);
        let mut first = record(0, Kind::Calibration);
        first.matched_with = vec!["U3415W".into()];
        assert_eq!(
            status(std::slice::from_ref(&first), 3 * day),
            (true, "Calibrated 3 days ago, matched with U3415W".into())
        );
        let good = record(2 * day, Kind::Check);
        assert!(status(&[first.clone(), good.clone()], 3 * day).0);
        let mut warm = good.clone();
        warm.white = D50.at_luminance(120.0);
        let (ok, text) = status(&[first.clone(), warm], 3 * day);
        assert!(!ok && text.starts_with("Drifted"), "{text}");
        let mut dim = good;
        dim.white = D65.at_luminance(100.0);
        assert!(!status(&[first, dim], 3 * day).0);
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
    fn ages_read_naturally() {
        assert_eq!(age(5), "just now");
        assert_eq!(age(60), "1 minute ago");
        assert_eq!(age(7300), "2 hours ago");
        assert_eq!(age(86_400), "1 day ago");
    }

    #[test]
    fn advice_names_one_control_at_a_time() {
        let b = |rgb, luminance| advice(&Balance { rgb, luminance });
        assert_eq!(b([1.0, 1.12, 0.98], 1.3), "Lower green a little");
        assert_eq!(b([1.0, 1.01, 1.0], 1.3), "Lower the brightness");
        assert_eq!(b([1.0, 1.2, 1.0], 0.8), "Raise the brightness");
        assert_eq!(b([1.0, 1.01, 0.99], 1.01), "On target");
    }
}
