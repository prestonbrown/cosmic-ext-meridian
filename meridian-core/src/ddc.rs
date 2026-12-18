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
    #[error("preset 0x{0:02X} is not a user preset")]
    NotUserPreset(u16),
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

/// Everything needed to put a monitor back as it was.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub original: PanelState,
    /// The user preset used for adjustment, with the gains it held before.
    pub user_slot: UserSlot,
}

impl Snapshot {
    /// Records the monitor's settings and selects a preset whose gains can be written: the
    /// current one if it is a user preset, otherwise `preferred`, whose stored gains are
    /// recorded too. The only write is that preset switch; save the snapshot to disk before
    /// writing gains, so a crash can be recovered on the next launch.
    pub fn capture(ctrl: &mut impl MonitorControl, preferred: u16) -> Result<Self, DdcError> {
        if !is_user_preset(preferred) {
            return Err(DdcError::NotUserPreset(preferred));
        }
        let original = PanelState::read(ctrl)?;
        let preset = if is_user_preset(original.preset) {
            original.preset
        } else {
            preferred
        };
        if preset != original.preset {
            ctrl.set(Vcp::Preset, preset)?;
        }
        let gains = ctrl.gains()?;
        Ok(Self {
            original,
            user_slot: UserSlot { preset, gains },
        })
    }

    /// Puts the user preset's gains back, then the original preset, then brightness and
    /// contrast. Every write is attempted even after one fails; the first error is returned,
    /// and running restore again is safe.
    pub fn restore(&self, ctrl: &mut impl MonitorControl) -> Result<(), DdcError> {
        let slot = self.user_slot;
        let mut first_error = None;
        let mut attempt = |r: Result<(), DdcError>| {
            if let Err(e) = r {
                first_error.get_or_insert(e);
            }
        };
        attempt(ctrl.set(Vcp::Preset, slot.preset));
        for (vcp, value) in GAINS.into_iter().zip(slot.gains) {
            attempt(ctrl.set(vcp, value));
        }
        attempt(ctrl.set(Vcp::Preset, self.original.preset));
        attempt(ctrl.set(Vcp::Brightness, self.original.brightness));
        attempt(ctrl.set(Vcp::Contrast, self.original.contrast));
        first_error.map_or(Ok(()), Err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::SimPanel;

    const P6500K: u16 = 0x05;
    const USER1: u16 = 0x0B;
    const USER2: u16 = 0x0C;

    /// Writes what a calibration run writes.
    fn adjust(ctrl: &mut impl MonitorControl) {
        ctrl.set_gains([91, 97, 100]).unwrap();
        ctrl.set(Vcp::Brightness, 40).unwrap();
        ctrl.set(Vcp::Contrast, 60).unwrap();
    }

    fn adjust_and_restore(panel: &SimPanel, preferred: u16) -> Snapshot {
        let mut ctrl = panel.control();
        let snap = Snapshot::capture(&mut ctrl, preferred).unwrap();
        adjust(&mut ctrl);
        snap.restore(&mut ctrl).unwrap();
        snap
    }

    #[test]
    fn restore_from_fixed_preset_leaves_every_preset_as_found() {
        let panel = SimPanel::u4025qw();
        panel.with(|p| p.user_gains.insert(USER1, [96, 100, 98]));
        panel.with(|p| p.user_gains.insert(USER2, [90, 95, 99]));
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
        assert_eq!(snap.user_slot.preset, USER2, "should not leave the user's own preset");
        assert_eq!(panel.with(|p| p.state()), before);
    }

    #[test]
    fn fixed_preset_is_refused_as_the_adjustment_preset() {
        let panel = SimPanel::u4025qw();
        let before = panel.with(|p| p.state());
        let err = Snapshot::capture(&mut panel.control(), P6500K).unwrap_err();
        assert_eq!(err, DdcError::NotUserPreset(P6500K));
        assert_eq!(panel.with(|p| p.state()), before, "nothing may be written");
    }

    #[test]
    fn snapshot_saved_before_gain_writes_recovers_after_a_crash() {
        let panel = SimPanel::u4025qw();
        panel.with(|p| p.user_gains.insert(USER1, [96, 100, 98]));
        let before = panel.with(|p| p.state());
        let saved = serde_json::to_string(&Snapshot::capture(&mut panel.control(), USER1).unwrap()).unwrap();
        adjust(&mut panel.control());
        // The process dies here; the next launch finds the saved snapshot.
        let recovered: Snapshot = serde_json::from_str(&saved).unwrap();
        recovered.restore(&mut panel.control()).unwrap();
        assert_eq!(panel.with(|p| p.state()), before);
    }

    #[test]
    fn a_failed_write_does_not_stop_the_rest_of_restore() {
        let panel = SimPanel::u4025qw();
        let before = panel.with(|p| p.state());
        let mut ctrl = panel.control();
        let snap = Snapshot::capture(&mut ctrl, USER1).unwrap();
        adjust(&mut ctrl);
        panel.with(|p| p.fail_next_write = Some(Vcp::GainGreen));
        assert!(snap.restore(&mut ctrl).is_err());
        let after = panel.with(|p| p.state());
        assert_eq!(
            (after.preset, after.brightness, after.contrast),
            (before.preset, before.brightness, before.contrast)
        );
        snap.restore(&mut ctrl).unwrap();
        assert_eq!(panel.with(|p| p.state()), before);
    }

    #[test]
    fn writing_gains_on_a_fixed_preset_is_what_the_simulator_punishes() {
        // Guards the simulator: without a user preset selected, gain writes leak into User 2.
        let panel = SimPanel::u4025qw();
        let before = panel.with(|p| p.state());
        let mut ctrl = panel.control();
        ctrl.set(Vcp::GainRed, 90).unwrap();
        ctrl.set(Vcp::Preset, P6500K).unwrap();
        assert_ne!(panel.with(|p| p.state()), before);
    }
}
