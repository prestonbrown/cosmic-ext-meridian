//! Monitor control over DDC/CI, and putting every setting back afterward.
//!
//! Dell monitors (and others) treat a gain write on a fixed preset such as 6500 K as a
//! switch to a user preset, and store the written gain in that preset. So adjustment
//! happens in a user preset chosen up front, its stored gains are recorded first, and
//! restore writes the original preset after the user preset's gains.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The MCCS features Meridian reads and writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Vcp {
    Brightness,
    Contrast,
    Preset,
    GainRed,
    GainGreen,
    GainBlue,
}

pub const GAINS: [Vcp; 3] = [Vcp::GainRed, Vcp::GainGreen, Vcp::GainBlue];

impl Vcp {
    pub fn code(self) -> u8 {
        match self {
            Vcp::Brightness => 0x10,
            Vcp::Contrast => 0x12,
            Vcp::Preset => 0x14,
            Vcp::GainRed => 0x16,
            Vcp::GainGreen => 0x18,
            Vcp::GainBlue => 0x1A,
        }
    }
}

/// MCCS color preset values for User 1, User 2 and User 3.
pub const USER_PRESETS: [u16; 3] = [0x0B, 0x0C, 0x0D];

pub fn is_user_preset(preset: u16) -> bool {
    USER_PRESETS.contains(&preset)
}

#[derive(Debug, Error, Clone, PartialEq)]
pub enum DdcError {
    #[error("monitor did not answer: {0}")]
    Io(String),
    #[error("monitor does not support VCP 0x{0:02X}")]
    Unsupported(u8),
}

pub trait MonitorControl {
    fn get(&mut self, vcp: Vcp) -> Result<u16, DdcError>;
    fn set(&mut self, vcp: Vcp, value: u16) -> Result<(), DdcError>;

    fn gains(&mut self) -> Result<[u16; 3], DdcError> {
        Ok([self.get(GAINS[0])?, self.get(GAINS[1])?, self.get(GAINS[2])?])
    }

    fn set_gains(&mut self, gains: [u16; 3]) -> Result<(), DdcError> {
        for (vcp, value) in GAINS.into_iter().zip(gains) {
            self.set(vcp, value)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelState {
    pub preset: u16,
    pub brightness: u16,
    pub contrast: u16,
    pub gains: [u16; 3],
}

impl PanelState {
    pub fn read(ctrl: &mut impl MonitorControl) -> Result<Self, DdcError> {
        Ok(Self {
            preset: ctrl.get(Vcp::Preset)?,
            brightness: ctrl.get(Vcp::Brightness)?,
            contrast: ctrl.get(Vcp::Contrast)?,
            gains: ctrl.gains()?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserSlot {
    pub preset: u16,
    pub gains: [u16; 3],
}

/// Everything needed to put a monitor back as it was. Saved to disk before the first write
/// so a crash can be recovered on the next launch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub original: PanelState,
    /// The user preset used for adjustment, with the gains it held before.
    pub user_slot: Option<UserSlot>,
}

impl Snapshot {
    pub fn capture(ctrl: &mut impl MonitorControl) -> Result<Self, DdcError> {
        Ok(Self {
            original: PanelState::read(ctrl)?,
            user_slot: None,
        })
    }

    /// Selects a preset whose gains can be written: the current one if it is a user preset,
    /// otherwise `preferred`. Records that preset's gains before anything changes them.
    pub fn enter_adjustable(&mut self, ctrl: &mut impl MonitorControl, preferred: u16) -> Result<(), DdcError> {
        let preset = if is_user_preset(self.original.preset) {
            self.original.preset
        } else {
            preferred
        };
        ctrl.set(Vcp::Preset, preset)?;
        self.user_slot = Some(UserSlot {
            preset,
            gains: ctrl.gains()?,
        });
        Ok(())
    }

    /// Puts the user preset's gains back, then the original preset, then brightness and
    /// contrast.
    pub fn restore(&self, ctrl: &mut impl MonitorControl) -> Result<(), DdcError> {
        if let Some(slot) = self.user_slot {
            ctrl.set(Vcp::Preset, slot.preset)?;
            ctrl.set_gains(slot.gains)?;
        }
        ctrl.set(Vcp::Preset, self.original.preset)?;
        ctrl.set(Vcp::Brightness, self.original.brightness)?;
        ctrl.set(Vcp::Contrast, self.original.contrast)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::SimPanel;

    const P6500K: u16 = 0x05;
    const USER1: u16 = 0x0B;
    const USER2: u16 = 0x0C;

    /// Adjusts a monitor the way a calibration run does, then restores it.
    fn adjust_and_restore(panel: &SimPanel, preferred: u16) -> Snapshot {
        let mut ctrl = panel.control();
        let mut snap = Snapshot::capture(&mut ctrl).unwrap();
        snap.enter_adjustable(&mut ctrl, preferred).unwrap();
        ctrl.set_gains([91, 97, 100]).unwrap();
        ctrl.set(Vcp::Brightness, 40).unwrap();
        ctrl.set(Vcp::Contrast, 60).unwrap();
        snap.restore(&mut ctrl).unwrap();
        snap
    }

    #[test]
    fn restore_from_fixed_preset_leaves_every_preset_as_found() {
        let panel = SimPanel::u4025qw();
        panel.with(|p| p.user_gains.insert(USER1, [96, 100, 98]));
        let before = panel.with(|p| p.state());
        adjust_and_restore(&panel, USER1);
        assert_eq!(panel.with(|p| p.state()), before);
        assert_eq!(panel.with(|p| p.preset), P6500K);
    }

    #[test]
    fn restore_from_user_preset_adjusts_that_preset_and_puts_it_back() {
        let panel = SimPanel::u4025qw();
        panel.with(|p| {
            p.preset = USER2;
            p.user_gains.insert(USER2, [100, 99, 100]);
        });
        let before = panel.with(|p| p.state());
        let snap = adjust_and_restore(&panel, USER1);
        assert_eq!(
            snap.user_slot.map(|s| s.preset),
            Some(USER2),
            "should not leave the user's own preset"
        );
        assert_eq!(panel.with(|p| p.state()), before);
    }

    #[test]
    fn writing_gains_on_a_fixed_preset_is_what_the_simulator_punishes() {
        // Guards the simulator: without enter_adjustable, gain writes leak into User 2.
        let panel = SimPanel::u4025qw();
        let before = panel.with(|p| p.state());
        let mut ctrl = panel.control();
        ctrl.set(Vcp::GainRed, 90).unwrap();
        ctrl.set(Vcp::Preset, P6500K).unwrap();
        assert_ne!(panel.with(|p| p.state()), before);
    }

    #[test]
    fn snapshot_survives_a_round_trip_to_disk_format() {
        let panel = SimPanel::u4025qw();
        let snap = adjust_and_restore(&panel, USER1);
        let json = serde_json::to_string(&snap).unwrap();
        assert_eq!(serde_json::from_str::<Snapshot>(&json).unwrap(), snap);
    }
}
