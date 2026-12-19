//! The range of colors a display can show, as a triangle in CIE 1976 u'v'.

use crate::color::Chromaticity;

pub type Point = (f64, f64);
/// The u'v' of red, green and blue.
pub type Triangle = [Point; 3];

pub const SRGB: [Chromaticity; 3] = [
    Chromaticity { x: 0.64, y: 0.33 },
    Chromaticity { x: 0.30, y: 0.60 },
    Chromaticity { x: 0.15, y: 0.06 },
];

pub fn triangle(primaries: [Chromaticity; 3]) -> Triangle {
    primaries.map(Chromaticity::uv_prime)
}

/// Twice the signed area of the triangle `a`, `b`, `p`: positive when `p` is left of `a`→`b`.
fn side(a: Point, b: Point, p: Point) -> f64 {
    (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0)
}

pub fn area(polygon: &[Point]) -> f64 {
    let next = polygon.iter().cycle().skip(1);
    let twice: f64 = polygon.iter().zip(next).map(|(a, b)| a.0 * b.1 - b.0 * a.1).sum();
    (twice / 2.0).abs()
}

pub fn contains(t: &Triangle, p: Point) -> bool {
    let turns = side(t[0], t[1], t[2]).signum();
    (0..3).all(|i| side(t[i], t[(i + 1) % 3], p) * turns >= 0.0)
}

/// The part of `goal` that `shown` covers, 0 to 1.
pub fn coverage(shown: &Triangle, goal: &Triangle) -> f64 {
    let turns = side(shown[0], shown[1], shown[2]).signum();
    let mut left = goal.to_vec();
    for i in 0..3 {
        let (a, b) = (shown[i], shown[(i + 1) % 3]);
        let mut kept = Vec::new();
        for (j, &p) in left.iter().enumerate() {
            let q = left[(j + 1) % left.len()];
            let (dp, dq) = (side(a, b, p) * turns, side(a, b, q) * turns);
            if dp >= 0.0 {
                kept.push(p);
            }
            if dp * dq < 0.0 {
                let t = dp / (dp - dq);
                kept.push((p.0 + (q.0 - p.0) * t, p.1 + (q.1 - p.1) * t));
            }
        }
        left = kept;
    }
    area(&left) / area(goal)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_counts_only_the_shared_part() {
        let unit = [(0.0, 0.0), (2.0, 0.0), (0.0, 2.0)];
        assert!((coverage(&unit, &unit) - 1.0).abs() < 1e-12);
        let big = [(-1.0, -1.0), (9.0, -1.0), (-1.0, 9.0)];
        assert!((coverage(&big, &unit) - 1.0).abs() < 1e-12);
        assert!((coverage(&unit, &big) - 0.04).abs() < 1e-12);
        // Shifted by 1, a quarter is shared, whichever way around the corners are listed.
        let moved = [(1.0, 0.0), (1.0, 2.0), (3.0, 0.0)];
        assert!((coverage(&moved, &unit) - 0.25).abs() < 1e-12);
        assert_eq!(coverage(&[(5.0, 5.0), (6.0, 5.0), (5.0, 6.0)], &unit), 0.0);
        assert!(contains(&moved, (1.5, 0.5)) && !contains(&moved, (0.5, 0.5)));
    }
}
