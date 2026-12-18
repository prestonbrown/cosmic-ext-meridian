//! What the user is going for, and the numbers each goal stands for.

use serde::{Deserialize, Serialize};

use crate::color::{Chromaticity, D50, D65};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Goal {
    Vivid,
    Accurate,
    Photo,
    Print,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum ToneCurve {
    Srgb,
    Gamma(f64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Gamut {
    /// Everything the panel can show.
    Native,
    /// Limited to sRGB, through the monitor's sRGB mode where it has one.
    Srgb,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Target {
    pub white: Chromaticity,
    /// cd/m².
    pub luminance: f64,
    pub tone: ToneCurve,
    pub gamut: Gamut,
}

impl Goal {
    pub const ALL: [Goal; 4] = [Goal::Vivid, Goal::Accurate, Goal::Photo, Goal::Print];

    /// The default target for this goal. Expert details can override any field.
    pub fn target(self) -> Target {
        match self {
            Goal::Vivid => Target {
                white: D65,
                luminance: 160.0,
                tone: ToneCurve::Srgb,
                gamut: Gamut::Native,
            },
            Goal::Accurate => Target {
                white: D65,
                luminance: 120.0,
                tone: ToneCurve::Srgb,
                gamut: Gamut::Srgb,
            },
            Goal::Photo => Target {
                white: D65,
                luminance: 120.0,
                tone: ToneCurve::Gamma(2.2),
                gamut: Gamut::Native,
            },
            Goal::Print => Target {
                white: D50,
                luminance: 100.0,
                tone: ToneCurve::Gamma(2.2),
                gamut: Gamut::Native,
            },
        }
    }
}
