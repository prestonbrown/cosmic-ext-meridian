//! A simulated monitor and meter, for tests and for running the app without hardware.
//!
//! The panel's white is the sum of its three primaries, each scaled by its channel gain
//! (with a slightly nonlinear response) and by a brightness factor. Fixed presets have a
//! hidden look of their own and report 100/100/100. Every gain write
//! switches to User 2 and is stored there, as on the Dell U4025QW.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use crate::adjust::{Meter, MeterError};
use crate::color::{Chromaticity, Xyz};
use crate::ddc::{DdcError, MonitorControl, Vcp, is_user_preset};

const USER2: u16 = 0x0C;

#[derive(Debug, Clone)]
pub struct SimMonitor {
    pub preset: u16,
    pub brightness: u16,
    pub contrast: u16,
    /// The one preset every gain write lands in, or `None` when each user preset keeps its own.
    pub gain_slot: Option<u16>,
    /// Stored gains of each user preset.
    pub user_gains: BTreeMap<u16, [u16; 3]>,
    /// Hidden channel multipliers of each fixed preset.
    pub fixed_looks: BTreeMap<u16, [f64; 3]>,
    /// XYZ of each primary at full drive and brightness 100.
    pub primaries: [Xyz; 3],
    /// What the panel is showing, 0 to 255.
    pub patch: [u8; 3],
    /// Exponent of the brightness control's response; 1 is linear.
    pub brightness_response: f64,
    /// Relative loss of blue from full brightness to none.
    pub white_drift: f64,
    /// Exponent of the gain response; 1 is linear.
    pub gain_response: f64,
    /// Relative meter noise amplitude, 0 for exact readings.
    pub noise: f64,
    noise_state: u64,
    pub readings: usize,
    /// The next write of this feature fails once.
    pub fail_next_write: Option<Vcp>,
    /// This many more writes succeed; the one after them finds the monitor gone.
    pub dies_after_writes: Option<usize>,
    /// The monitor does not answer.
    pub gone: bool,
    /// Until it settles, the monitor reports the preset a gain write switched it away from.
    pub slow_preset_report: bool,
    /// Until it settles, the monitor reports the preset that was selected before.
    pub slow_preset_select: bool,
    /// Gains that apply in every preset, on a monitor without user presets.
    pub shared_gains: Option<[u16; 3]>,
    stale_preset: Option<u16>,
}

/// Everything restore must put back, for comparing before and after.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimState {
    pub preset: u16,
    pub brightness: u16,
    pub contrast: u16,
    pub user_gains: BTreeMap<u16, [u16; 3]>,
    pub shared_gains: Option<[u16; 3]>,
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
            gain_slot: Some(USER2),
            user_gains: BTreeMap::from([(0x0B, [100, 100, 100]), (USER2, [100, 100, 100])]),
            fixed_looks: BTreeMap::from([
                (0x01, [0.97, 0.93, 0.95]),
                (0x05, [1.0, 1.0, 1.0]),
                (0x04, [1.0, 0.92, 0.70]),
            ]),
            primaries,
            patch: [255; 3],
            brightness_response: 1.0,
            white_drift: 0.0,
            gain_response: 1.1,
            noise: 0.0,
            noise_state: 0x2545_F491_4F6C_DD1D,
            readings: 0,
            fail_next_write: None,
            dies_after_writes: None,
            gone: false,
            slow_preset_report: false,
            slow_preset_select: false,
            shared_gains: None,
            stale_preset: None,
        }
    }

    pub fn state(&self) -> SimState {
        SimState {
            preset: self.preset,
            brightness: self.brightness,
            contrast: self.contrast,
            user_gains: self.user_gains.clone(),
            shared_gains: self.shared_gains,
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
        self.shown([255; 3])
    }

    /// What the panel shows for a patch, without meter noise: gamma 2.2 over a faint black.
    pub fn shown(&self, patch: [u8; 3]) -> Xyz {
        const BLACK: f64 = 0.001;
        let drive = self.channel_drive();
        let dim = (f64::from(self.brightness) / 100.0).powf(self.brightness_response);
        let level = 0.15 + 0.85 * dim;
        let mut out = Xyz::new(0.0, 0.0, 0.0);
        for (i, p) in self.primaries.iter().enumerate() {
            let light = BLACK + (1.0 - BLACK) * (f64::from(patch[i]) / 255.0).powf(2.2);
            let drift = if i == 2 {
                1.0 - self.white_drift * (1.0 - dim)
            } else {
                1.0
            };
            let k = drive[i] * level * light * drift;
            out.x += p.x * k;
            out.y += p.y * k;
            out.z += p.z * k;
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
        let w = self.shown(self.patch);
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
        if m.gone {
            return Err(DdcError::Io("simulated monitor is gone".into()));
        }
        let gain = |i: usize| {
            if let Some(shared) = m.shared_gains {
                shared[i]
            } else if is_user_preset(m.preset) {
                m.user_gains[&m.preset][i]
            } else {
                100
            }
        };
        Ok(match vcp {
            Vcp::Brightness => m.brightness,
            Vcp::Contrast => m.contrast,
            Vcp::Preset => m.stale_preset.unwrap_or(m.preset),
            Vcp::GainRed => gain(0),
            Vcp::GainGreen => gain(1),
            Vcp::GainBlue => gain(2),
        })
    }

    fn set(&mut self, vcp: Vcp, value: u16) -> Result<(), DdcError> {
        let mut m = self.0.borrow_mut();
        match &mut m.dies_after_writes {
            Some(0) => m.gone = true,
            Some(n) => *n -= 1,
            None => {}
        }
        if m.gone {
            return Err(DdcError::Io("simulated monitor is gone".into()));
        }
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
                // A preset the monitor does not have is ignored, without an error.
                if m.user_gains.contains_key(&value) || m.fixed_looks.contains_key(&value) {
                    m.stale_preset = (m.slow_preset_select && m.preset != value).then_some(m.preset);
                    m.preset = value;
                }
                return Ok(());
            }
            Vcp::GainRed => 0,
            Vcp::GainGreen => 1,
            Vcp::GainBlue => 2,
        };
        if let Some(shared) = &mut m.shared_gains {
            shared[channel] = value.min(100);
            return Ok(());
        }
        if let Some(slot) = m.gain_slot {
            if m.slow_preset_report && m.preset != slot {
                m.stale_preset = Some(m.preset);
            }
            m.preset = slot;
        }
        let preset = m.preset;
        if let Some(gains) = m.user_gains.get_mut(&preset) {
            gains[channel] = value.min(100);
        }
        Ok(())
    }

    fn settle(&mut self) {
        self.0.borrow_mut().stale_preset = None;
    }
}

pub struct SimMeter(Rc<RefCell<SimMonitor>>);

impl Meter for SimMeter {
    fn read(&mut self) -> Result<Xyz, MeterError> {
        Ok(self.0.borrow_mut().measure())
    }
}
