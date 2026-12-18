//! A simulated monitor and meter, for tests and for running the app without hardware.
//!
//! The panel's white is the sum of its three primaries, each scaled by its channel gain
//! (with a slightly nonlinear response) and by a brightness factor. Fixed presets have a
//! hidden look of their own and report 100/100/100. A gain write on a fixed preset switches
//! to User 2 and stores the gain there, as the Dell U4025QW does.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use crate::adjust::{Meter, MeterError};
use crate::color::{Chromaticity, Xyz};
use crate::ddc::{DdcError, MonitorControl, Vcp, is_user_preset};

const FALLBACK_USER_PRESET: u16 = 0x0C;

#[derive(Debug, Clone)]
pub struct SimMonitor {
    pub preset: u16,
    pub brightness: u16,
    pub contrast: u16,
    /// Stored gains of each user preset.
    pub user_gains: BTreeMap<u16, [u16; 3]>,
    /// Hidden channel multipliers of each fixed preset.
    pub fixed_looks: BTreeMap<u16, [f64; 3]>,
    /// XYZ of each primary at full drive and brightness 100.
    pub primaries: [Xyz; 3],
    /// Exponent of the gain response; 1 is linear.
    pub gain_response: f64,
    /// Relative meter noise amplitude, 0 for exact readings.
    pub noise: f64,
    noise_state: u64,
    pub readings: usize,
    /// The next write of this feature fails once.
    pub fail_next_write: Option<Vcp>,
}

/// Everything restore must put back, for comparing before and after.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimState {
    pub preset: u16,
    pub brightness: u16,
    pub contrast: u16,
    pub user_gains: BTreeMap<u16, [u16; 3]>,
}

fn primary(c: Chromaticity, y: f64) -> Xyz {
    c.at_luminance(y)
}

impl SimMonitor {
    /// A wide-gamut panel shaped like the U4025QW: P3 primaries, a green-tinted 6500 K
    /// preset, about 250 cd/m² at brightness 100.
    pub fn u4025qw() -> Self {
        let scale = 250.0;
        let primaries = [
            primary(Chromaticity { x: 0.680, y: 0.320 }, 0.2290 * scale),
            primary(Chromaticity { x: 0.265, y: 0.690 }, 0.6917 * scale * 1.10),
            primary(Chromaticity { x: 0.150, y: 0.060 }, 0.0793 * scale),
        ];
        Self {
            preset: 0x05,
            brightness: 75,
            contrast: 75,
            user_gains: BTreeMap::from([
                (0x0B, [100, 100, 100]),
                (0x0C, [100, 100, 100]),
                (0x0D, [100, 100, 100]),
            ]),
            fixed_looks: BTreeMap::from([
                (0x01, [0.97, 0.93, 0.95]),
                (0x05, [1.0, 1.0, 1.0]),
                (0x04, [1.0, 0.92, 0.70]),
            ]),
            primaries,
            gain_response: 1.1,
            noise: 0.0,
            noise_state: 0x2545_F491_4F6C_DD1D,
            readings: 0,
            fail_next_write: None,
        }
    }

    pub fn state(&self) -> SimState {
        SimState {
            preset: self.preset,
            brightness: self.brightness,
            contrast: self.contrast,
            user_gains: self.user_gains.clone(),
        }
    }

    fn channel_drive(&self) -> [f64; 3] {
        if is_user_preset(self.preset) {
            let g = self.user_gains[&self.preset];
            g.map(|v| (f64::from(v) / 100.0).powf(self.gain_response))
        } else {
            self.fixed_looks[&self.preset]
        }
    }

    /// The white the panel shows right now, without meter noise.
    pub fn white(&self) -> Xyz {
        let drive = self.channel_drive();
        let level = 0.15 + 0.85 * f64::from(self.brightness) / 100.0;
        let mut out = Xyz::new(0.0, 0.0, 0.0);
        for (p, d) in self.primaries.iter().zip(drive) {
            out.x += p.x * d * level;
            out.y += p.y * d * level;
            out.z += p.z * d * level;
        }
        out
    }

    fn next_noise(&mut self) -> f64 {
        // xorshift64: deterministic, so noisy tests are reproducible.
        let mut s = self.noise_state;
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        self.noise_state = s;
        (s as f64 / u64::MAX as f64 * 2.0 - 1.0) * self.noise
    }

    fn measure(&mut self) -> Xyz {
        self.readings += 1;
        let w = self.white();
        Xyz::new(
            w.x * (1.0 + self.next_noise()),
            w.y * (1.0 + self.next_noise()),
            w.z * (1.0 + self.next_noise()),
        )
    }
}

/// A shared simulated monitor, handing out a control and a meter that both act on it.
#[derive(Debug, Clone)]
pub struct SimPanel(Rc<RefCell<SimMonitor>>);

impl SimPanel {
    pub fn u4025qw() -> Self {
        Self(Rc::new(RefCell::new(SimMonitor::u4025qw())))
    }

    pub fn with<R>(&self, f: impl FnOnce(&mut SimMonitor) -> R) -> R {
        f(&mut self.0.borrow_mut())
    }

    pub fn control(&self) -> SimControl {
        SimControl(self.0.clone())
    }

    pub fn meter(&self) -> SimMeter {
        SimMeter(self.0.clone())
    }
}

pub struct SimControl(Rc<RefCell<SimMonitor>>);

impl MonitorControl for SimControl {
    fn get(&mut self, vcp: Vcp) -> Result<u16, DdcError> {
        let m = self.0.borrow();
        let gain = |i: usize| {
            if is_user_preset(m.preset) {
                m.user_gains[&m.preset][i]
            } else {
                100
            }
        };
        Ok(match vcp {
            Vcp::Brightness => m.brightness,
            Vcp::Contrast => m.contrast,
            Vcp::Preset => m.preset,
            Vcp::GainRed => gain(0),
            Vcp::GainGreen => gain(1),
            Vcp::GainBlue => gain(2),
        })
    }

    fn set(&mut self, vcp: Vcp, value: u16) -> Result<(), DdcError> {
        let mut m = self.0.borrow_mut();
        if m.fail_next_write == Some(vcp) {
            m.fail_next_write = None;
            return Err(DdcError::Io(format!("simulated failure writing 0x{:02X}", vcp.code())));
        }
        let channel = match vcp {
            Vcp::Brightness => {
                m.brightness = value.min(100);
                return Ok(());
            }
            Vcp::Contrast => {
                m.contrast = value.min(100);
                return Ok(());
            }
            Vcp::Preset => {
                if !is_user_preset(value) && !m.fixed_looks.contains_key(&value) {
                    return Err(DdcError::Io(format!("preset 0x{value:02X} not offered")));
                }
                m.preset = value;
                return Ok(());
            }
            Vcp::GainRed => 0,
            Vcp::GainGreen => 1,
            Vcp::GainBlue => 2,
        };
        if !is_user_preset(m.preset) {
            m.preset = FALLBACK_USER_PRESET;
            m.user_gains.insert(FALLBACK_USER_PRESET, [100, 100, 100]);
        }
        let preset = m.preset;
        m.user_gains.get_mut(&preset).expect("user preset has gains")[channel] = value.min(100);
        Ok(())
    }
}

pub struct SimMeter(Rc<RefCell<SimMonitor>>);

impl Meter for SimMeter {
    fn read(&mut self) -> Result<Xyz, MeterError> {
        Ok(self.0.borrow_mut().measure())
    }
}
