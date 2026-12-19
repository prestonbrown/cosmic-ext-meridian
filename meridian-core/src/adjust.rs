//! Bringing a monitor to a target white point and luminance with its own controls.
//!
//! White point: measure the response of each gain once (a 3×3 sensitivity matrix), then
//! solve for the gains that give the target chromaticity with the highest gain at its
//! maximum, so no brightness is given up. The panel's response is not quite linear, so
//! the solve repeats from each new reading until the white is within tolerance.
//!
//! Luminance: interpolation between measured ends of the brightness control, which is close
//! to linear on most monitors and always monotonic.
//!
//! A panel's white shifts a little with its brightness, so [`adjust_display`] settles the
//! two together.

use thiserror::Error;

use crate::color::{Chromaticity, Xyz};
use crate::ddc::{DdcError, MonitorControl, Vcp};

#[derive(Debug, Error, Clone, PartialEq)]
pub enum MeterError {
    #[error("meter failed: {0}")]
    Failed(String),
    #[error("meter reading is not usable: {0:?}")]
    Invalid(Xyz),
}

/// A reading with positive luminance and finite values, or an error.
fn checked(xyz: Xyz) -> Result<Xyz, MeterError> {
    let finite = xyz.x.is_finite() && xyz.y.is_finite() && xyz.z.is_finite();
    if finite && xyz.y > 0.0 && xyz.x + xyz.y + xyz.z > 0.0 {
        Ok(xyz)
    } else {
        Err(MeterError::Invalid(xyz))
    }
}

fn read(meter: &mut impl Meter) -> Result<Xyz, MeterError> {
    checked(meter.read()?)
}

pub trait Meter {
    /// One reading of whatever the meter is placed on.
    fn read(&mut self) -> Result<Xyz, MeterError>;
}

impl Meter for Box<dyn Meter> {
    fn read(&mut self) -> Result<Xyz, MeterError> {
        (**self).read()
    }
}

#[derive(Debug, Error, Clone, PartialEq)]
pub enum AdjustError {
    #[error(transparent)]
    Ddc(#[from] DdcError),
    #[error(transparent)]
    Meter(#[from] MeterError),
    #[error("the gains have no measurable effect on the white point")]
    NoResponse,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WhiteConfig {
    /// Done when the white is this close to the target in u'v'.
    pub tolerance_uv: f64,
    pub max_iterations: usize,
    /// How far each gain is moved to measure its effect.
    pub probe_step: u16,
    pub max_gain: u16,
}

impl Default for WhiteConfig {
    fn default() -> Self {
        Self {
            tolerance_uv: 0.002,
            max_iterations: 6,
            probe_step: 10,
            max_gain: 100,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WhiteOutcome {
    /// Within tolerance.
    Converged,
    /// Not within tolerance; the closest gains found are set.
    BestEffort,
    /// The target needs a negative gain on some channel. The starting gains are set again.
    /// Only decided from the first solve; later solves that leave the gamut end as
    /// [`WhiteOutcome::BestEffort`].
    Unreachable,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WhiteResult {
    pub outcome: WhiteOutcome,
    pub gains: [u16; 3],
    pub measured: Xyz,
    pub delta_uv: f64,
}

type Mat3 = [[f64; 3]; 3];

fn invert(m: Mat3) -> Option<Mat3> {
    let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
    if !det.is_finite() || det.abs() < 1e-12 {
        return None;
    }
    let mut inv = [[0.0; 3]; 3];
    for (r, row) in inv.iter_mut().enumerate() {
        for (c, cell) in row.iter_mut().enumerate() {
            let (r1, r2) = ((c + 1) % 3, (c + 2) % 3);
            let (c1, c2) = ((r + 1) % 3, (r + 2) % 3);
            *cell = (m[r1][c1] * m[r2][c2] - m[r1][c2] * m[r2][c1]) / det;
        }
    }
    Some(inv)
}

fn mul(m: &Mat3, v: [f64; 3]) -> [f64; 3] {
    [0, 1, 2].map(|r| m[r][0] * v[0] + m[r][1] * v[1] + m[r][2] * v[2])
}

fn vec(xyz: Xyz) -> [f64; 3] {
    [xyz.x, xyz.y, xyz.z]
}

/// Moves the monitor's gains until its white is at `target`. The monitor must already be in
/// a preset whose gains can be written (see [`crate::ddc::Snapshot::capture`]), with the
/// meter on a full white patch. On error the gains may be left anywhere; restore the
/// snapshot.
pub fn adjust_white(
    ctrl: &mut impl MonitorControl,
    meter: &mut impl Meter,
    target: Chromaticity,
    cfg: WhiteConfig,
) -> Result<WhiteResult, AdjustError> {
    let start = ctrl.gains()?;
    let shown = read(meter)?;
    let response = probe_gains(ctrl, meter, start, shown, cfg)?;
    solve_white(ctrl, meter, target, &response, (start, shown), cfg)
}

/// Measures how XYZ answers to each gain around `start`, and returns the inverse: how the
/// gains answer to XYZ.
fn probe_gains(
    ctrl: &mut impl MonitorControl,
    meter: &mut impl Meter,
    start: [u16; 3],
    start_xyz: Xyz,
    cfg: WhiteConfig,
) -> Result<Mat3, AdjustError> {
    // Sensitivity of XYZ to each gain, column per channel.
    let mut jac = [[0.0; 3]; 3];
    for ch in 0..3 {
        let mut probe = start;
        probe[ch] = if start[ch] >= cfg.probe_step {
            start[ch] - cfg.probe_step
        } else {
            (start[ch] + cfg.probe_step).min(cfg.max_gain)
        };
        ctrl.set_gains(probe)?;
        let xyz = vec(read(meter)?);
        let dg = f64::from(probe[ch]) - f64::from(start[ch]);
        let base = vec(start_xyz);
        for row in 0..3 {
            jac[row][ch] = (xyz[row] - base[row]) / dg;
        }
    }
    ctrl.set_gains(start)?;
    invert(jac).ok_or(AdjustError::NoResponse)
}

/// Iterates from `(gains, reading)` to the target white.
fn solve_white(
    ctrl: &mut impl MonitorControl,
    meter: &mut impl Meter,
    target: Chromaticity,
    inv: &Mat3,
    (start, start_xyz): ([u16; 3], Xyz),
    cfg: WhiteConfig,
) -> Result<WhiteResult, AdjustError> {
    let unit = vec(target.at_luminance(1.0));
    let b = mul(inv, unit);

    let mut gains = start;
    let mut xyz = start_xyz;
    let mut best = (start, start_xyz, start_xyz.chromaticity().delta_uv(target));
    for iteration in 0..cfg.max_iterations {
        // Linear model around the latest reading: XYZ(g) = xyz + J (g - gains).
        // Gains giving k·target: g = a + k·b with a = gains - J⁻¹ xyz.
        let jx = mul(inv, vec(xyz));
        let a = [0, 1, 2].map(|i| f64::from(gains[i]) - jx[i]);
        let k = (0..3)
            .filter(|&i| b[i] > 0.0)
            .map(|i| (f64::from(cfg.max_gain) - a[i]) / b[i])
            .fold(f64::INFINITY, f64::min);
        let solved = [0, 1, 2].map(|i| a[i] + k * b[i]);
        // Below -0.5 a gain does not round to 0: the target is outside the panel's gamut.
        if !k.is_finite() || solved.iter().any(|&g| g < -0.5) {
            if iteration > 0 {
                break;
            }
            return Ok(WhiteResult {
                outcome: WhiteOutcome::Unreachable,
                gains: start,
                measured: start_xyz,
                delta_uv: start_xyz.chromaticity().delta_uv(target),
            });
        }
        let next = solved.map(|g| g.round().clamp(0.0, f64::from(cfg.max_gain)) as u16);
        if next == gains {
            break;
        }
        ctrl.set_gains(next)?;
        gains = next;
        xyz = read(meter)?;
        let d = xyz.chromaticity().delta_uv(target);
        if d < best.2 {
            best = (gains, xyz, d);
        }
        if d <= cfg.tolerance_uv {
            return Ok(WhiteResult {
                outcome: WhiteOutcome::Converged,
                gains,
                measured: xyz,
                delta_uv: d,
            });
        }
    }
    if gains != best.0 {
        ctrl.set_gains(best.0)?;
    }
    let outcome = if best.2 <= cfg.tolerance_uv {
        WhiteOutcome::Converged
    } else {
        WhiteOutcome::BestEffort
    };
    Ok(WhiteResult {
        outcome,
        gains: best.0,
        measured: best.1,
        delta_uv: best.2,
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LuminanceResult {
    pub brightness: u16,
    pub measured: Xyz,
    /// The luminance at full brightness.
    pub max: f64,
    /// False when the target is outside what the brightness control can reach.
    pub reached: bool,
}

/// Sets the brightness control whose reading is closest to `target` cd/m².
pub fn adjust_luminance(
    ctrl: &mut impl MonitorControl,
    meter: &mut impl Meter,
    target: f64,
    max_brightness: u16,
) -> Result<LuminanceResult, AdjustError> {
    fn read_at(ctrl: &mut impl MonitorControl, meter: &mut impl Meter, b: u16) -> Result<(u16, Xyz), AdjustError> {
        ctrl.set(Vcp::Brightness, b)?;
        Ok((b, read(meter)?))
    }
    let mut hi = read_at(ctrl, meter, max_brightness)?;
    let max = hi.1.y;
    let done = |at: (u16, Xyz), reached| LuminanceResult {
        brightness: at.0,
        measured: at.1,
        max,
        reached,
    };
    if max < target {
        return Ok(done(hi, false));
    }
    let mut lo = read_at(ctrl, meter, 0)?;
    if lo.1.y > target {
        return Ok(done(lo, false));
    }
    let mut last = lo.0;
    while hi.0 - lo.0 > 1 {
        let per_step = (hi.1.y - lo.1.y) / f64::from(hi.0 - lo.0);
        let nearest = if hi.1.y - target < target - lo.1.y { hi } else { lo };
        if (nearest.1.y - target).abs() <= per_step / 2.0 {
            break;
        }
        let guess = f64::from(lo.0) + (target - lo.1.y) / per_step;
        let next = read_at(ctrl, meter, (guess.round() as u16).clamp(lo.0 + 1, hi.0 - 1))?;
        last = next.0;
        if next.1.y < target { lo = next } else { hi = next }
    }
    let best = if hi.1.y - target < target - lo.1.y { hi } else { lo };
    if last != best.0 {
        ctrl.set(Vcp::Brightness, best.0)?;
    }
    Ok(done(best, true))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayResult {
    /// `None` when the gains were not to be touched.
    pub white: Option<WhiteOutcome>,
    /// The final white, at the final brightness.
    pub measured: Xyz,
    pub delta_uv: f64,
    pub luminance: LuminanceResult,
}

/// Brings a monitor to a white point and luminance together. With `gains` false only the
/// brightness is adjusted, for presets that fix their own white.
pub fn adjust_display(
    ctrl: &mut impl MonitorControl,
    meter: &mut impl Meter,
    white: Chromaticity,
    luminance: f64,
    gains: bool,
    cfg: WhiteConfig,
) -> Result<DisplayResult, AdjustError> {
    const ROUNDS: usize = 3;
    let mut lum = adjust_luminance(ctrl, meter, luminance, 100)?;
    if !gains {
        return Ok(DisplayResult {
            white: None,
            measured: lum.measured,
            delta_uv: lum.measured.chromaticity().delta_uv(white),
            luminance: lum,
        });
    }
    let above = f64::from(100 - lum.brightness).max(1.0);
    let per_step = ((lum.max - lum.measured.y) / above).max(lum.max / 400.0);
    let mut now = (ctrl.gains()?, lum.measured);
    let mut inv = probe_gains(ctrl, meter, now.0, now.1, cfg)?;
    let mut outcome = WhiteOutcome::BestEffort;
    for _ in 0..ROUNDS {
        let before = now.1.y;
        let w = solve_white(ctrl, meter, white, &inv, now, cfg)?;
        outcome = w.outcome;
        now = (w.gains, w.measured);
        lum.max *= now.1.y / before;

        // The gains took some light; give it back with brightness.
        let steps = ((luminance - now.1.y) / per_step).round();
        let brightness = (f64::from(lum.brightness) + steps).clamp(0.0, 100.0) as u16;
        if brightness != lum.brightness {
            ctrl.set(Vcp::Brightness, brightness)?;
            lum.brightness = brightness;
            let dimmer = now.1.y;
            now.1 = read(meter)?;
            // Every channel's response grew with the brightness.
            let grew = now.1.y / dimmer;
            inv = inv.map(|row| row.map(|v| v / grew));
        }
        let settled = now.1.chromaticity().delta_uv(white) <= cfg.tolerance_uv;
        let close = (now.1.y - luminance).abs() <= (per_step * 0.6).max(luminance * 0.005) || brightness == 100;
        if (settled && close) || outcome == WhiteOutcome::Unreachable {
            break;
        }
    }
    let delta_uv = now.1.chromaticity().delta_uv(white);
    if outcome != WhiteOutcome::Unreachable {
        outcome = if delta_uv <= cfg.tolerance_uv {
            WhiteOutcome::Converged
        } else {
            WhiteOutcome::BestEffort
        };
    }
    lum.measured = now.1;
    lum.reached = lum.reached && lum.max >= luminance * 0.99;
    Ok(DisplayResult {
        white: Some(outcome),
        measured: now.1,
        delta_uv,
        luminance: lum,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::{D50, D65};
    use crate::ddc::Snapshot;
    use crate::sim::SimPanel;

    fn adjustable_panel(noise: f64) -> SimPanel {
        let panel = SimPanel::u4025qw();
        panel.with(|p| p.noise = noise);
        Snapshot::capture(&mut panel.control(), &mut |_| Ok(())).unwrap();
        panel
    }

    fn true_white(panel: &SimPanel) -> Xyz {
        panel.with(|p| p.white())
    }

    #[test]
    fn green_tinted_panel_converges_to_d65_and_d50() {
        for target in [D65, D50] {
            let panel = adjustable_panel(0.0);
            assert!(
                true_white(&panel).chromaticity().delta_uv(target) > 0.005,
                "start must be off target"
            );
            let r = adjust_white(&mut panel.control(), &mut panel.meter(), target, WhiteConfig::default()).unwrap();
            assert_eq!(r.outcome, WhiteOutcome::Converged, "{r:?}");
            let actual = true_white(&panel).chromaticity().delta_uv(target);
            assert!(actual <= 0.002, "panel shows {actual} off target");
            assert!(
                panel.with(|p| p.readings) <= 4 + 6,
                "too many readings: {}",
                panel.with(|p| p.readings)
            );
        }
    }

    #[test]
    fn white_keeps_one_gain_at_maximum() {
        let panel = adjustable_panel(0.0);
        let r = adjust_white(&mut panel.control(), &mut panel.meter(), D65, WhiteConfig::default()).unwrap();
        assert_eq!(r.outcome, WhiteOutcome::Converged);
        assert_ne!(r.gains, [100, 100, 100], "nothing was adjusted");
        let top = *r.gains.iter().max().unwrap();
        assert!(top >= 99, "gave up luminance: {:?}", r.gains);
        assert!(r.gains.iter().all(|&g| g <= 100));
    }

    #[test]
    fn converges_through_meter_noise() {
        let panel = adjustable_panel(0.003);
        let r = adjust_white(&mut panel.control(), &mut panel.meter(), D65, WhiteConfig::default()).unwrap();
        assert_ne!(r.outcome, WhiteOutcome::Unreachable);
        let actual = true_white(&panel).chromaticity().delta_uv(D65);
        assert!(actual <= 0.003, "panel shows {actual} off target");
    }

    #[test]
    fn converged_means_within_the_requested_tolerance() {
        // A strongly nonlinear panel, so the first solve lands outside the tolerance.
        for tolerance_uv in [0.0006, 0.0008, 0.001, 0.0015] {
            let panel = adjustable_panel(0.0);
            panel.with(|p| p.gain_response = 1.8);
            let cfg = WhiteConfig {
                tolerance_uv,
                ..WhiteConfig::default()
            };
            let r = adjust_white(&mut panel.control(), &mut panel.meter(), D50, cfg).unwrap();
            assert_eq!(r.outcome, WhiteOutcome::Converged, "tolerance {tolerance_uv}");
            let actual = true_white(&panel).chromaticity().delta_uv(D50);
            assert!(
                actual <= tolerance_uv,
                "converged at {actual}, asked for {tolerance_uv}"
            );
        }
    }

    #[test]
    fn best_effort_leaves_the_reported_gains_on_the_monitor() {
        let mut best_effort_runs = 0;
        for noise in [0.004, 0.008, 0.012, 0.016, 0.02] {
            let panel = adjustable_panel(noise);
            let cfg = WhiteConfig {
                tolerance_uv: 0.00005,
                ..WhiteConfig::default()
            };
            let r = adjust_white(&mut panel.control(), &mut panel.meter(), D65, cfg).unwrap();
            if r.outcome == WhiteOutcome::BestEffort {
                best_effort_runs += 1;
                assert_eq!(panel.control().gains().unwrap(), r.gains, "noise {noise}");
            }
        }
        assert!(best_effort_runs >= 3, "test no longer exercises best effort");
    }

    #[test]
    fn target_outside_the_gamut_is_unreachable_and_puts_gains_back() {
        let panel = adjustable_panel(0.0);
        let before = panel.control().gains().unwrap();
        let deep_cyan = Chromaticity { x: 0.10, y: 0.50 };
        let r = adjust_white(
            &mut panel.control(),
            &mut panel.meter(),
            deep_cyan,
            WhiteConfig::default(),
        )
        .unwrap();
        assert_eq!(r.outcome, WhiteOutcome::Unreachable);
        assert_eq!(panel.control().gains().unwrap(), before);
    }

    #[test]
    fn luminance_lands_on_the_closest_brightness_step() {
        let panel = adjustable_panel(0.0);
        // One brightness step on the simulated panel is about 2.1 cd/m².
        let r = adjust_luminance(&mut panel.control(), &mut panel.meter(), 120.0, 100).unwrap();
        assert!(r.reached);
        let shown = true_white(&panel).y;
        assert!((shown - 120.0).abs() <= 1.1, "shows {shown} cd/m²");
        assert_eq!(panel.control().get(Vcp::Brightness).unwrap(), r.brightness);
    }

    #[test]
    fn luminance_above_maximum_reports_not_reached_at_full_brightness() {
        let panel = adjustable_panel(0.0);
        let r = adjust_luminance(&mut panel.control(), &mut panel.meter(), 400.0, 100).unwrap();
        assert!(!r.reached);
        assert_eq!(r.brightness, 100);
        assert_eq!(panel.control().get(Vcp::Brightness).unwrap(), 100);
    }

    #[test]
    fn luminance_below_the_minimum_reports_not_reached_at_brightness_zero() {
        let panel = adjustable_panel(0.0);
        let r = adjust_luminance(&mut panel.control(), &mut panel.meter(), 5.0, 100).unwrap();
        assert!(!r.reached);
        assert_eq!(r.brightness, 0);
        assert_eq!(panel.control().get(Vcp::Brightness).unwrap(), 0);
    }

    struct Fixed(Xyz);
    impl Meter for Fixed {
        fn read(&mut self) -> Result<Xyz, MeterError> {
            Ok(self.0)
        }
    }

    #[test]
    fn unusable_readings_are_meter_errors_not_outcomes() {
        for bad in [
            Xyz::new(0.0, 0.0, 0.0),
            Xyz::new(f64::NAN, 1.0, 1.0),
            Xyz::new(1.0, f64::INFINITY, 1.0),
        ] {
            let panel = adjustable_panel(0.0);
            let err = adjust_white(&mut panel.control(), &mut Fixed(bad), D65, WhiteConfig::default()).unwrap_err();
            assert!(
                matches!(err, AdjustError::Meter(MeterError::Invalid(_))),
                "{bad:?}: {err:?}"
            );
        }
    }

    /// Records the largest gain ever written.
    struct Recording<C>(C, u16);
    impl<C: MonitorControl> MonitorControl for Recording<C> {
        fn get(&mut self, vcp: Vcp) -> Result<u16, DdcError> {
            self.0.get(vcp)
        }
        fn set(&mut self, vcp: Vcp, value: u16) -> Result<(), DdcError> {
            if crate::ddc::GAINS.contains(&vcp) {
                self.1 = self.1.max(value);
            }
            self.0.set(vcp, value)
        }
    }

    #[test]
    fn probes_never_write_above_max_gain() {
        let panel = adjustable_panel(0.0);
        panel.with(|p| p.user_gains.insert(0x0C, [3, 4, 5]));
        let mut ctrl = Recording(panel.control(), 0);
        let cfg = WhiteConfig {
            max_gain: 5,
            ..WhiteConfig::default()
        };
        let _ = adjust_white(&mut ctrl, &mut panel.meter(), D65, cfg);
        assert!(ctrl.1 <= 5, "wrote gain {}", ctrl.1);
    }

    #[test]
    fn zero_probe_step_is_no_response() {
        let panel = adjustable_panel(0.0);
        let cfg = WhiteConfig {
            probe_step: 0,
            ..WhiteConfig::default()
        };
        let err = adjust_white(&mut panel.control(), &mut panel.meter(), D65, cfg).unwrap_err();
        assert_eq!(err, AdjustError::NoResponse);
    }

    #[test]
    fn white_still_matches_at_the_final_brightness_on_a_panel_that_drifts() {
        let panel = adjustable_panel(0.0);
        panel.with(|p| p.white_drift = 0.08);
        let cfg = WhiteConfig::default();
        let r = adjust_display(&mut panel.control(), &mut panel.meter(), D65, 120.0, true, cfg).unwrap();
        let shown = true_white(&panel);
        assert!(shown.chromaticity().delta_uv(D65) <= 0.002, "{r:?}");
        assert!((shown.y - 120.0).abs() <= 1.2, "{r:?}");
        assert_eq!(r.measured, shown);
        let max = panel.with(|p| {
            p.brightness = 100;
            p.white().y
        });
        assert!((r.luminance.max - max).abs() < max * 0.03, "{r:?} but shows {max}");
        assert!(
            panel.with(|p| p.readings) <= 14,
            "{} readings",
            panel.with(|p| p.readings)
        );
    }

    #[test]
    fn brightness_only_leaves_gains_alone() {
        let panel = adjustable_panel(0.0);
        let before = panel.control().gains().unwrap();
        let cfg = WhiteConfig::default();
        let r = adjust_display(&mut panel.control(), &mut panel.meter(), D65, 120.0, false, cfg).unwrap();
        assert_eq!(panel.control().gains().unwrap(), before);
        assert_eq!(r.white, None);
        assert!((true_white(&panel).y - 120.0).abs() <= 1.1);
    }

    #[test]
    fn luminance_takes_few_readings_even_on_a_curved_control() {
        for curve in [1.0, 1.6, 0.7] {
            let panel = adjustable_panel(0.0);
            panel.with(|p| p.brightness_response = curve);
            let r = adjust_luminance(&mut panel.control(), &mut panel.meter(), 120.0, 100).unwrap();
            assert!((true_white(&panel).y - 120.0).abs() <= 2.0, "curve {curve}: {r:?}");
            assert!(
                panel.with(|p| p.readings) <= 8,
                "curve {curve}: {} readings",
                panel.with(|p| p.readings)
            );
        }
    }

    #[test]
    fn invert_gives_identity() {
        let m = [[2.0, 0.5, 0.1], [0.3, 1.5, 0.2], [0.05, 0.1, 3.0]];
        let inv = invert(m).unwrap();
        for (r, row) in m.iter().enumerate() {
            for c in 0..3 {
                let v: f64 = row.iter().zip(&inv).map(|(a, inv_row)| a * inv_row[c]).sum();
                let want = if r == c { 1.0 } else { 0.0 };
                assert!((v - want).abs() < 1e-12, "({r},{c}) = {v}");
            }
        }
        assert_eq!(invert([[1.0, 2.0, 3.0], [2.0, 4.0, 6.0], [0.0, 1.0, 1.0]]), None);
    }
}
