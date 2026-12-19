//! Moving a display's white by eye, with the same gains a meter would set.

/// Furthest a look can move each way, in gain steps.
pub const REACH: i16 = 30;
/// The highest gain a monitor takes.
const MAX_GAIN: f64 = 100.0;

/// How far a display's white is moved from where it began, in gain steps.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Look {
    /// Above zero is more red and less blue.
    pub warmth: i16,
    /// Above zero is more green.
    pub green: i16,
}

impl Look {
    /// The gains for this look. Where a gain would pass its maximum, all three come down
    /// together, which keeps the color and gives up some brightness.
    pub fn gains(self, start: [u16; 3]) -> [u16; 3] {
        let moves = [self.warmth, self.green, -self.warmth];
        let wanted = [0, 1, 2].map(|i| f64::from(start[i]) + f64::from(moves[i]));
        let top = wanted.iter().copied().fold(MAX_GAIN, f64::max);
        wanted.map(|g| (g * MAX_GAIN / top).round().max(0.0) as u16)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_look_moves_color_and_never_passes_the_top_gain() {
        let start = [97, 91, 100];
        let look = |warmth, green| Look { warmth, green }.gains(start);
        assert_eq!(look(0, 0), start);
        assert_eq!(look(3, 0), [100, 91, 97]);
        assert_eq!(look(0, 9), [97, 100, 100]);
        // Cooler than blue can go: red and green come down instead.
        assert_eq!(look(-10, 0), [79, 83, 100]);
        for warmth in [-REACH, 0, REACH] {
            for green in [-REACH, 0, REACH] {
                assert!(look(warmth, green).iter().all(|g| *g <= 100));
            }
        }
        assert_eq!(Look { warmth: 30, green: 0 }.gains([90, 90, 10]), [100, 75, 0]);
    }
}
