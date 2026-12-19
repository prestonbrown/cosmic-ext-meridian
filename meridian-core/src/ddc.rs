//! Monitor control over DDC/CI, and putting every setting back afterward.
//!
//! A monitor may keep adjustable gains in only one of its presets. The Dell U4025QW stores
//! every gain write in User 2 and switches to it, whether 6500 K or even User 1 was active.
//! So [`Snapshot::capture`] records the gains of every user preset, then asks the monitor
//! where a gain write lands, and restore writes the original preset after the gains.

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
    #[error("monitor has no preset with adjustable gains")]
    NoAdjustablePreset,
    #[error("could not save the monitor's settings: {0}")]
    NotSaved(String),
    #[error("the monitor did not accept its earlier settings")]
    NotRestored,
    #[error("the monitor did not accept the new settings")]
    NotAccepted,
}

pub trait MonitorControl {
    fn get(&mut self, vcp: Vcp) -> Result<u16, DdcError>;
    fn set(&mut self, vcp: Vcp, value: u16) -> Result<(), DdcError>;

    /// Waits until the monitor reports the preset a gain write may have switched it to.
    fn settle(&mut self) {}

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

impl MonitorControl for Box<dyn MonitorControl> {
    fn get(&mut self, vcp: Vcp) -> Result<u16, DdcError> {
        (**self).get(vcp)
    }
    fn set(&mut self, vcp: Vcp, value: u16) -> Result<(), DdcError> {
        (**self).set(vcp, value)
    }
    fn settle(&mut self) {
        (**self).settle();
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

    /// The same picture on the same monitor. Gains count only in the presets that use them.
    pub fn looks_like(&self, other: &Self) -> bool {
        self.preset == other.preset
            && self.brightness == other.brightness
            && self.contrast == other.contrast
            && (!is_user_preset(self.preset) || self.gains == other.gains)
    }

    /// Sets the monitor like this. `save` works as in [`Snapshot::capture`]: the last copy it
    /// got is enough to put the monitor back, also after an error.
    pub fn apply(
        &self,
        ctrl: &mut impl MonitorControl,
        save: &mut dyn FnMut(&Snapshot) -> Result<(), DdcError>,
    ) -> Result<(), DdcError> {
        let before = Snapshot::without_gains(ctrl)?;
        save(&before)?;
        if !select(ctrl, self.preset)? {
            return Err(DdcError::NotAccepted);
        }
        if is_user_preset(self.preset) && ctrl.gains()? != self.gains {
            // Where gain writes land must be known before the first one.
            ctrl.set(Vcp::Preset, before.original.preset)?;
            ctrl.settle();
            let snapshot = Snapshot::capture_in(ctrl, Some(self.preset), save)?;
            if snapshot.adjustable != Some(self.preset) {
                return Err(DdcError::NotAccepted);
            }
            ctrl.set_gains(self.gains)?;
            ctrl.settle();
        }
        ctrl.set(Vcp::Brightness, self.brightness)?;
        ctrl.set(Vcp::Contrast, self.contrast)?;
        if Self::read(ctrl)?.looks_like(self) {
            Ok(())
        } else {
            Err(DdcError::NotAccepted)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserSlot {
    pub preset: u16,
    pub gains: [u16; 3],
}

/// Selects a preset and waits for the monitor to report it. `false` means it has no such
/// preset: a monitor that is only slow has answered by then.
fn select(ctrl: &mut impl MonitorControl, preset: u16) -> Result<bool, DdcError> {
    ctrl.set(Vcp::Preset, preset)?;
    for _ in 0..2 {
        if ctrl.get(Vcp::Preset)? == preset {
            return Ok(true);
        }
        ctrl.settle();
    }
    Ok(ctrl.get(Vcp::Preset)? == preset)
}

/// Everything needed to put a monitor back as it was.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub original: PanelState,
    /// Every user preset the monitor has, with the gains it held before.
    pub user_slots: Vec<UserSlot>,
    /// The user preset where gain writes land, once that is known.
    pub adjustable: Option<u16>,
    /// No gain was written since, so none may be written to restore either: the gains a fixed
    /// preset reports are not its own, and writing them would land in a user preset.
    #[serde(default)]
    pub gains_untouched: bool,
}

impl Snapshot {
    /// Enough to put the monitor back as long as no gain is written. Writes nothing.
    pub fn without_gains(ctrl: &mut impl MonitorControl) -> Result<Self, DdcError> {
        Ok(Self {
            original: PanelState::read(ctrl)?,
            user_slots: Vec::new(),
            adjustable: None,
            gains_untouched: true,
        })
    }

    /// Records the monitor's settings and leaves it in the preset where gain writes land.
    ///
    /// `save` gets the snapshot before the first write and again each time it knows more, so
    /// at every moment the saved copy is enough to restore the monitor. When capture fails,
    /// it has tried to put everything back; keep the saved copy until a restore is confirmed.
    pub fn capture(
        ctrl: &mut impl MonitorControl,
        save: &mut dyn FnMut(&Self) -> Result<(), DdcError>,
    ) -> Result<Self, DdcError> {
        Self::capture_in(ctrl, None, save)
    }

    /// Like [`Self::capture`], trying `preferred` first as the preset for adjustment.
    fn capture_in(
        ctrl: &mut impl MonitorControl,
        preferred: Option<u16>,
        save: &mut dyn FnMut(&Self) -> Result<(), DdcError>,
    ) -> Result<Self, DdcError> {
        let mut snap = Self {
            gains_untouched: false,
            ..Self::without_gains(ctrl)?
        };
        save(&snap)?;
        match snap.find_adjustable(ctrl, preferred, save) {
            Ok(()) => Ok(snap),
            Err(e) => {
                let _ = snap.restore(ctrl);
                Err(e)
            }
        }
    }

    /// The preset used for adjustment, with the gains it held before.
    pub fn slot(&self) -> Option<UserSlot> {
        self.user_slots
            .iter()
            .find(|s| Some(s.preset) == self.adjustable)
            .copied()
    }

    fn find_adjustable(
        &mut self,
        ctrl: &mut impl MonitorControl,
        preferred: Option<u16>,
        save: &mut dyn FnMut(&Self) -> Result<(), DdcError>,
    ) -> Result<(), DdcError> {
        for preset in USER_PRESETS {
            // A monitor ignores a preset it does not have.
            if select(ctrl, preset)? {
                let gains = ctrl.gains()?;
                self.user_slots.push(UserSlot { preset, gains });
            }
        }
        let first = preferred.unwrap_or(self.original.preset);
        let candidate = self
            .user_slots
            .iter()
            .find(|s| s.preset == first)
            .or(self.user_slots.first())
            .copied()
            .ok_or(DdcError::NoAdjustablePreset)?;
        save(self)?;
        ctrl.set(Vcp::Preset, candidate.preset)?;
        ctrl.set(GAINS[0], candidate.gains[0])?;
        ctrl.settle();
        self.adjustable = Some(ctrl.get(Vcp::Preset)?);
        // A write into a preset nobody recorded cannot be undone, so the run must not go on.
        let slot = self.slot().ok_or(DdcError::NotRestored)?;
        if slot != candidate {
            // The write above put the candidate's gain into this slot.
            ctrl.set_gains(slot.gains)?;
        }
        save(self)
    }

    /// The user presets whose gains a run may have changed.
    fn touched(&self) -> Vec<UserSlot> {
        self.slot().map_or_else(|| self.user_slots.clone(), |s| vec![s])
    }

    /// Puts the gains back, then the original preset, then brightness and contrast. Every
    /// write is attempted even after one fails; the first error is returned, and running
    /// restore again is safe.
    pub fn restore(&self, ctrl: &mut impl MonitorControl) -> Result<(), DdcError> {
        let mut first_error = None;
        let mut attempt = |r: Result<(), DdcError>| {
            if let Err(e) = r {
                first_error.get_or_insert(e);
            }
        };
        for slot in self.touched() {
            attempt(ctrl.set(Vcp::Preset, slot.preset));
            for (vcp, value) in GAINS.into_iter().zip(slot.gains) {
                attempt(ctrl.set(vcp, value));
            }
            ctrl.settle();
            // Writes to a preset without gains of its own land in another one.
            let landed = ctrl.get(Vcp::Preset).unwrap_or(slot.preset);
            if let Some(other) = self.user_slots.iter().find(|s| s.preset == landed && **s != slot) {
                attempt(ctrl.set_gains(other.gains));
            }
        }
        attempt(ctrl.set(Vcp::Preset, self.original.preset));
        // Without user presets, the only gains are the ones every preset shares.
        if self.user_slots.is_empty() && !self.gains_untouched && ctrl.gains().ok() != Some(self.original.gains) {
            attempt(ctrl.set_gains(self.original.gains));
        }
        attempt(ctrl.set(Vcp::Brightness, self.original.brightness));
        attempt(ctrl.set(Vcp::Contrast, self.original.contrast));
        first_error.map_or(Ok(()), Err)
    }

    /// Restores, and reads every setting back. `Ok` means the monitor is as it was.
    pub fn restore_confirmed(&self, ctrl: &mut impl MonitorControl) -> Result<(), DdcError> {
        let mut outcome = Err(DdcError::NotRestored);
        for _ in 0..2 {
            outcome = self.restore(ctrl).and_then(|()| self.confirm(ctrl));
            if outcome.is_ok() {
                break;
            }
        }
        outcome
    }

    fn confirm(&self, ctrl: &mut impl MonitorControl) -> Result<(), DdcError> {
        let slots = self.slots_hold(ctrl);
        // Whatever the slots said, the monitor must not be left in one of them.
        let selected = select(ctrl, self.original.preset)?;
        let same = slots? && selected && PanelState::read(ctrl)? == self.original;
        // A gain write that landed in an unrecorded preset may have changed it for good.
        let accounted_for = self.adjustable.is_none() || self.slot().is_some();
        if same && accounted_for {
            Ok(())
        } else {
            Err(DdcError::NotRestored)
        }
    }

    fn slots_hold(&self, ctrl: &mut impl MonitorControl) -> Result<bool, DdcError> {
        for slot in &self.user_slots {
            if !select(ctrl, slot.preset)? || ctrl.gains()? != slot.gains {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::SimPanel;

    const P6500K: u16 = 0x05;
    const USER1: u16 = 0x0B;
    const USER2: u16 = 0x0C;

    fn capture(ctrl: &mut impl MonitorControl) -> Result<Snapshot, DdcError> {
        Snapshot::capture(ctrl, &mut |_| Ok(()))
    }

    /// A panel whose user presets all hold different gains.
    fn distinct() -> SimPanel {
        let panel = SimPanel::u4025qw();
        panel.with(|p| p.user_gains = [(USER1, [96, 100, 98]), (USER2, [90, 95, 99])].into());
        panel
    }

    /// Writes what a calibration run writes.
    fn adjust(ctrl: &mut impl MonitorControl) {
        ctrl.set_gains([91, 97, 100]).unwrap();
        ctrl.set(Vcp::Brightness, 40).unwrap();
        ctrl.set(Vcp::Contrast, 60).unwrap();
    }

    fn adjust_and_restore(panel: &SimPanel) -> Snapshot {
        let mut ctrl = panel.control();
        let snap = capture(&mut ctrl).unwrap();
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
        adjust_and_restore(&panel);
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
        let snap = adjust_and_restore(&panel);
        assert_eq!(snap.adjustable, Some(USER2), "should not leave the user's own preset");
        assert_eq!(panel.with(|p| p.state()), before);
    }

    #[test]
    fn capture_that_fails_partway_returns_to_the_original_preset() {
        let panel = SimPanel::u4025qw();
        panel.with(|p| p.fail_next_write = Some(Vcp::GainRed));
        let before = panel.with(|p| p.state());
        assert!(capture(&mut panel.control()).is_err());
        assert_eq!(panel.with(|p| p.state()), before);
    }

    #[test]
    fn a_kill_after_any_write_of_capture_is_recoverable_from_the_saved_copy() {
        for slot in [None, Some(USER1), Some(USER2)] {
            for writes in 0.. {
                let panel = distinct();
                panel.with(|p| p.gain_slot = slot);
                let before = panel.with(|p| p.state());
                panel.with(|p| p.dies_after_writes = Some(writes));
                let mut saved = None;
                let done = Snapshot::capture(&mut panel.control(), &mut |s| {
                    saved = Some(s.clone());
                    Ok(())
                });
                panel.with(|p| {
                    p.dies_after_writes = None;
                    p.gone = false;
                });
                let saved = saved.expect("nothing was saved");
                saved.restore_confirmed(&mut panel.control()).unwrap();
                assert_eq!(panel.with(|p| p.state()), before, "{writes} writes, slot {slot:?}");
                if done.is_ok() {
                    assert!(writes > 4, "capture wrote almost nothing");
                    break;
                }
            }
        }
    }

    #[test]
    fn nothing_is_written_when_the_first_save_fails() {
        let panel = distinct();
        panel.with(|p| p.dies_after_writes = Some(0));
        let refuse = &mut |_: &Snapshot| Err(DdcError::NotSaved("disk full".into()));
        let e = Snapshot::capture(&mut panel.control(), refuse).unwrap_err();
        assert_eq!(
            e,
            DdcError::NotSaved("disk full".into()),
            "a write came before the save"
        );
    }

    #[test]
    fn a_monitor_slow_to_report_its_preset_keeps_its_gains() {
        let panel = distinct();
        panel.with(|p| p.slow_preset_report = true);
        let before = panel.with(|p| p.state());
        assert_eq!(adjust_and_restore(&panel).adjustable, Some(USER2));
        assert_eq!(panel.with(|p| p.state()), before);
    }

    #[test]
    fn a_monitor_slow_to_report_a_selected_preset_keeps_its_gains() {
        let panel = distinct();
        let before = panel.with(|p| p.state());
        panel.with(|p| p.slow_preset_select = true);
        let snap = adjust_and_restore(&panel);
        assert_eq!(snap.user_slots.len(), 2, "a preset was taken for missing");
        snap.confirm(&mut panel.control()).unwrap();
        assert_eq!(panel.with(|p| p.state()), before);
    }

    #[test]
    fn a_probe_that_lands_in_an_unrecorded_preset_never_counts_as_restored() {
        let panel = distinct();
        let mut snap = capture(&mut panel.control()).unwrap();
        snap.user_slots.retain(|s| s.preset != USER2);
        assert_eq!(snap.restore_confirmed(&mut panel.control()), Err(DdcError::NotRestored));
    }

    #[test]
    fn gains_shared_by_every_preset_are_put_back() {
        let panel = SimPanel::u4025qw();
        panel.with(|p| {
            p.user_gains.clear();
            p.shared_gains = Some([97, 98, 99]);
        });
        let before = panel.with(|p| p.state());
        let mut saved = None;
        let e = Snapshot::capture(&mut panel.control(), &mut |s| {
            saved = Some(s.clone());
            Ok(())
        });
        assert_eq!(e, Err(DdcError::NoAdjustablePreset));
        // The user turns the monitor's own controls.
        adjust(&mut panel.control());
        assert_ne!(panel.with(|p| p.state()), before);
        saved.unwrap().restore_confirmed(&mut panel.control()).unwrap();
        assert_eq!(panel.with(|p| p.state()), before);
    }

    #[test]
    fn confirm_notices_gains_hidden_behind_the_original_preset() {
        let panel = distinct();
        let snap = capture(&mut panel.control()).unwrap();
        snap.restore_confirmed(&mut panel.control()).unwrap();
        panel.with(|p| p.user_gains.insert(USER2, [1, 2, 3]));
        assert_eq!(snap.confirm(&mut panel.control()), Err(DdcError::NotRestored));
        snap.restore_confirmed(&mut panel.control()).unwrap();
    }

    #[test]
    fn user_preset_without_its_own_gains_does_not_cost_the_real_one() {
        // The U4025QW in User 1: gain writes land in User 2.
        let panel = SimPanel::u4025qw();
        panel.with(|p| {
            p.preset = USER1;
            p.user_gains.insert(USER1, [96, 100, 98]);
            p.user_gains.insert(USER2, [90, 95, 99]);
        });
        let before = panel.with(|p| p.state());
        let snap = capture(&mut panel.control()).unwrap();
        assert_eq!(
            snap.slot(),
            Some(UserSlot {
                preset: USER2,
                gains: [90, 95, 99]
            })
        );
        assert_eq!(
            panel.with(|p| p.state()).user_gains,
            before.user_gains,
            "capture changed stored gains"
        );
        adjust(&mut panel.control());
        snap.restore(&mut panel.control()).unwrap();
        assert_eq!(panel.with(|p| p.state()), before);
    }

    #[test]
    fn monitor_whose_user_presets_each_hold_gains_stays_in_the_current_one() {
        let panel = SimPanel::u4025qw();
        panel.with(|p| {
            p.gain_slot = None;
            p.preset = USER2;
            p.user_gains.insert(USER1, [80, 81, 82]);
        });
        let before = panel.with(|p| p.state());
        let snap = adjust_and_restore(&panel);
        assert_eq!(snap.adjustable, Some(USER2));
        assert_eq!(panel.with(|p| p.state()), before);
    }

    #[test]
    fn monitor_without_user_presets_is_refused_and_left_as_found() {
        let panel = SimPanel::u4025qw();
        panel.with(|p| p.user_gains.clear());
        let before = panel.with(|p| p.state());
        let err = capture(&mut panel.control()).unwrap_err();
        assert_eq!(err, DdcError::NoAdjustablePreset);
        assert_eq!(panel.with(|p| p.state()), before);
    }

    #[test]
    fn snapshot_saved_before_gain_writes_recovers_after_a_crash() {
        let panel = SimPanel::u4025qw();
        panel.with(|p| p.user_gains.insert(USER1, [96, 100, 98]));
        let before = panel.with(|p| p.state());
        let saved = serde_json::to_string(&capture(&mut panel.control()).unwrap()).unwrap();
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
        let snap = capture(&mut ctrl).unwrap();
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

    fn applied(panel: &SimPanel, wanted: PanelState) -> (Result<(), DdcError>, Snapshot) {
        let mut last = None;
        let done = wanted.apply(&mut panel.control(), &mut |s| {
            last = Some(s.clone());
            Ok(())
        });
        (done, last.unwrap())
    }

    const WANTED: PanelState = PanelState {
        preset: USER2,
        brightness: 33,
        contrast: 60,
        gains: [80, 81, 82],
    };

    #[test]
    fn applied_settings_hold_and_the_saved_copy_undoes_them() {
        // Gain writes land in User 2 on the first one, and where they are made on the other.
        for own_gains in [false, true] {
            for from in [P6500K, USER1, USER2] {
                let panel = distinct();
                panel.with(|p| {
                    p.preset = from;
                    if own_gains {
                        p.gain_slot = None;
                    }
                });
                let before = panel.with(|p| p.state());
                let (done, saved) = applied(&panel, WANTED);
                assert_eq!(done, Ok(()), "{own_gains} {from:#x}");
                assert_eq!(PanelState::read(&mut panel.control()).unwrap(), WANTED);
                saved.restore_confirmed(&mut panel.control()).unwrap();
                assert_eq!(panel.with(|p| p.state()), before, "{own_gains} {from:#x}");
            }
        }
    }

    #[test]
    fn settings_a_monitor_cannot_hold_are_an_error_and_can_be_undone() {
        let panel = distinct();
        let before = panel.with(|p| p.state());
        // User 1 cannot hold its own gains, the other does not exist.
        for preset in [USER1, 0x0D] {
            let (done, saved) = applied(&panel, PanelState { preset, ..WANTED });
            assert_eq!(done, Err(DdcError::NotAccepted), "{preset:#x}");
            saved.restore_confirmed(&mut panel.control()).unwrap();
            assert_eq!(panel.with(|p| p.state()), before);
        }
        // A brightness past the end of the control is cut off.
        let (done, _) = applied(
            &panel,
            PanelState {
                brightness: 130,
                ..WANTED
            },
        );
        assert_eq!(done, Err(DdcError::NotAccepted));
    }

    #[test]
    fn restoring_a_brightness_never_writes_the_gains_a_fixed_preset_reports() {
        let panel = distinct();
        panel.with(|p| p.preset = USER1);
        let before = panel.with(|p| p.state());
        let mut saved = Snapshot::without_gains(&mut panel.control()).unwrap();
        panel.control().set(Vcp::Brightness, 5).unwrap();
        // As after a late answer: what was read is not what the monitor says now.
        saved.original.gains = [100; 3];
        saved.restore(&mut panel.control()).unwrap();
        assert_eq!(panel.with(|p| p.state()), before);
    }

    #[test]
    fn contrast_and_the_gains_in_use_count_for_the_look() {
        let change = |f: fn(&mut PanelState)| {
            let mut s = WANTED;
            f(&mut s);
            s
        };
        assert!(!WANTED.looks_like(&change(|s| s.contrast = 61)));
        assert!(!WANTED.looks_like(&change(|s| s.gains[1] = 80)));
        let fixed = change(|s| s.preset = 1);
        assert!(fixed.looks_like(&PanelState { gains: [1; 3], ..fixed }));
    }
}
