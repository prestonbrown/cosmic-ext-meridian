//! Colorimetry: XYZ, chromaticity, CIE 1976 u'v' and CIEDE2000.

use serde::{Deserialize, Serialize};

/// A CIE 1931 XYZ measurement. Y is luminance in cd/m² for display readings.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Xyz {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

/// CIE 1931 xy chromaticity.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Chromaticity {
    pub x: f64,
    pub y: f64,
}

/// CIE L*a*b*.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lab {
    pub l: f64,
    pub a: f64,
    pub b: f64,
}

pub const D65: Chromaticity = Chromaticity { x: 0.3127, y: 0.3290 };
pub const D50: Chromaticity = Chromaticity { x: 0.3457, y: 0.3585 };

impl Xyz {
    pub const fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }

    pub fn chromaticity(self) -> Chromaticity {
        let sum = self.x + self.y + self.z;
        Chromaticity {
            x: self.x / sum,
            y: self.y / sum,
        }
    }

    pub fn to_lab(self, white: Xyz) -> Lab {
        fn f(t: f64) -> f64 {
            const E: f64 = 216.0 / 24389.0;
            const K: f64 = 24389.0 / 27.0;
            if t > E { t.cbrt() } else { (K * t + 16.0) / 116.0 }
        }
        let fx = f(self.x / white.x);
        let fy = f(self.y / white.y);
        let fz = f(self.z / white.z);
        Lab {
            l: 116.0 * fy - 16.0,
            a: 500.0 * (fx - fy),
            b: 200.0 * (fy - fz),
        }
    }
}

impl Chromaticity {
    /// The XYZ of this chromaticity at luminance `y`.
    pub fn at_luminance(self, y: f64) -> Xyz {
        Xyz {
            x: self.x * y / self.y,
            y,
            z: (1.0 - self.x - self.y) * y / self.y,
        }
    }

    /// CIE 1976 u'v'.
    pub fn uv_prime(self) -> (f64, f64) {
        let d = -2.0 * self.x + 12.0 * self.y + 3.0;
        (4.0 * self.x / d, 9.0 * self.y / d)
    }

    /// Distance to `other` in u'v'. A white point within 0.002 looks the same side by side.
    pub fn delta_uv(self, other: Chromaticity) -> f64 {
        let (u1, v1) = self.uv_prime();
        let (u2, v2) = other.uv_prime();
        ((u1 - u2).powi(2) + (v1 - v2).powi(2)).sqrt()
    }
}

/// CIEDE2000 color difference.
pub fn delta_e2000(p: Lab, q: Lab) -> f64 {
    use std::f64::consts::PI;
    let deg = |r: f64| r * 180.0 / PI;
    let rad = |d: f64| d * PI / 180.0;

    let c1 = p.a.hypot(p.b);
    let c2 = q.a.hypot(q.b);
    let c_bar = (c1 + c2) / 2.0;
    let g = 0.5 * (1.0 - (c_bar.powi(7) / (c_bar.powi(7) + 25f64.powi(7))).sqrt());
    let a1 = (1.0 + g) * p.a;
    let a2 = (1.0 + g) * q.a;
    let c1p = a1.hypot(p.b);
    let c2p = a2.hypot(q.b);
    let hue = |b: f64, a: f64| {
        if b == 0.0 && a == 0.0 {
            0.0
        } else {
            let h = deg(b.atan2(a));
            if h < 0.0 { h + 360.0 } else { h }
        }
    };
    let h1p = hue(p.b, a1);
    let h2p = hue(q.b, a2);

    let dl = q.l - p.l;
    let dc = c2p - c1p;
    let dh_angle = if c1p * c2p == 0.0 {
        0.0
    } else if (h2p - h1p).abs() <= 180.0 {
        h2p - h1p
    } else if h2p - h1p > 180.0 {
        h2p - h1p - 360.0
    } else {
        h2p - h1p + 360.0
    };
    let dh = 2.0 * (c1p * c2p).sqrt() * (rad(dh_angle) / 2.0).sin();

    let l_bar = (p.l + q.l) / 2.0;
    let cp_bar = (c1p + c2p) / 2.0;
    let hp_bar = if c1p * c2p == 0.0 {
        h1p + h2p
    } else if (h1p - h2p).abs() <= 180.0 {
        (h1p + h2p) / 2.0
    } else if h1p + h2p < 360.0 {
        (h1p + h2p + 360.0) / 2.0
    } else {
        (h1p + h2p - 360.0) / 2.0
    };
    let t =
        1.0 - 0.17 * rad(hp_bar - 30.0).cos() + 0.24 * rad(2.0 * hp_bar).cos() + 0.32 * rad(3.0 * hp_bar + 6.0).cos()
            - 0.20 * rad(4.0 * hp_bar - 63.0).cos();
    let d_theta = 30.0 * (-((hp_bar - 275.0) / 25.0).powi(2)).exp();
    let rc = 2.0 * (cp_bar.powi(7) / (cp_bar.powi(7) + 25f64.powi(7))).sqrt();
    let sl = 1.0 + 0.015 * (l_bar - 50.0).powi(2) / (20.0 + (l_bar - 50.0).powi(2)).sqrt();
    let sc = 1.0 + 0.045 * cp_bar;
    let sh = 1.0 + 0.015 * cp_bar * t;
    let rt = -(rad(2.0 * d_theta)).sin() * rc;

    ((dl / sl).powi(2) + (dc / sc).powi(2) + (dh / sh).powi(2) + rt * (dc / sc) * (dh / sh)).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lab(l: f64, a: f64, b: f64) -> Lab {
        Lab { l, a, b }
    }

    #[test]
    fn ciede2000_matches_sharma_reference_pairs() {
        // Sharma, Wu, Dalal (2005), test data pairs 1, 7, 13, 17, 25 and 31.
        let cases = [
            (lab(50.0, 2.6772, -79.7751), lab(50.0, 0.0, -82.7485), 2.0425),
            (lab(50.0, 0.0, 0.0), lab(50.0, -1.0, 2.0), 2.3669),
            (lab(50.0, 2.4900, -0.0010), lab(50.0, -2.4900, 0.0011), 7.2195),
            (lab(50.0, 2.5, 0.0), lab(73.0, 25.0, -18.0), 27.1492),
            (lab(60.2574, -34.0099, 36.2677), lab(60.4626, -34.1751, 39.4387), 1.2644),
            (lab(90.9257, -0.5406, -0.9208), lab(88.6381, -0.8985, -0.7239), 1.5381),
        ];
        for (p, q, want) in cases {
            let got = delta_e2000(p, q);
            assert!((got - want).abs() < 1e-4, "{p:?} vs {q:?}: got {got}, want {want}");
            assert!((delta_e2000(q, p) - want).abs() < 1e-4, "not symmetric for {p:?}");
        }
    }

    #[test]
    fn d65_xyz_has_d65_chromaticity_and_uv() {
        let c = Xyz::new(95.047, 100.0, 108.883).chromaticity();
        assert!((c.x - 0.31271).abs() < 1e-4 && (c.y - 0.32902).abs() < 1e-4, "{c:?}");
        let (u, v) = D65.uv_prime();
        assert!((u - 0.1978).abs() < 1e-4 && (v - 0.4683).abs() < 1e-4, "{u} {v}");
    }

    #[test]
    fn at_luminance_round_trips_chromaticity() {
        let xyz = D50.at_luminance(120.0);
        assert!((xyz.y - 120.0).abs() < 1e-9);
        assert!(xyz.chromaticity().delta_uv(D50) < 1e-9);
    }

    #[test]
    fn measured_green_tint_is_visibly_off_d65() {
        // The U4025QW's factory 6500 K preset, as measured on 2026-12-18.
        let measured = Chromaticity { x: 0.3073, y: 0.3370 };
        let d = measured.delta_uv(D65);
        assert!(d > 0.004 && d < 0.008, "{d}");
    }

    #[test]
    fn lab_of_reference_white_is_100_0_0() {
        let w = D65.at_luminance(100.0);
        let l = w.to_lab(w);
        assert!((l.l - 100.0).abs() < 1e-9 && l.a.abs() < 1e-9 && l.b.abs() < 1e-9);
    }
}
