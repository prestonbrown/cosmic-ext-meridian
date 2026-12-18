//! One shared target for displays that should match.

use crate::goal::Target;

/// What one display can reach at the goal's white point.
#[derive(Debug, Clone, PartialEq)]
pub struct DisplayCapability {
    pub id: String,
    /// Brightest white, cd/m², with the white point already adjusted to the target.
    pub max_luminance: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SharedTarget {
    pub target: Target,
    /// The display whose maximum set the luminance, when it is below the goal's.
    pub limited_by: Option<String>,
}

/// The goal's target with its luminance capped at the dimmest display's maximum.
pub fn shared_target(goal: Target, displays: &[DisplayCapability]) -> SharedTarget {
    let dimmest = displays
        .iter()
        .min_by(|a, b| a.max_luminance.total_cmp(&b.max_luminance));
    match dimmest {
        Some(d) if d.max_luminance < goal.luminance => SharedTarget {
            target: Target {
                luminance: d.max_luminance,
                ..goal
            },
            limited_by: Some(d.id.clone()),
        },
        _ => SharedTarget {
            target: goal,
            limited_by: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::goal::Goal;

    fn cap(id: &str, max: f64) -> DisplayCapability {
        DisplayCapability {
            id: id.into(),
            max_luminance: max,
        }
    }

    #[test]
    fn goal_luminance_kept_when_every_display_reaches_it() {
        let s = shared_target(Goal::Accurate.target(), &[cap("a", 300.0), cap("b", 250.0)]);
        assert_eq!(s.target.luminance, 120.0);
        assert_eq!(s.limited_by, None);
    }

    #[test]
    fn dimmest_display_caps_luminance_and_is_named() {
        let s = shared_target(
            Goal::Vivid.target(),
            &[cap("bright", 400.0), cap("dim", 140.0), cap("mid", 150.0)],
        );
        assert_eq!(s.target.luminance, 140.0);
        assert_eq!(s.limited_by.as_deref(), Some("dim"));
        assert_eq!(s.target.white, Goal::Vivid.target().white);
    }

    #[test]
    fn display_exactly_at_goal_does_not_limit() {
        let s = shared_target(Goal::Photo.target(), &[cap("a", 120.0)]);
        assert_eq!(s.limited_by, None);
    }

    #[test]
    fn no_displays_leaves_goal_unchanged() {
        let s = shared_target(Goal::Print.target(), &[]);
        assert_eq!(s.target, Goal::Print.target());
    }
}
