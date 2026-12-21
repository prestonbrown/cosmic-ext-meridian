//! Simulated displays and a simulated meter, for tests and for running the app without
//! hardware. Profiles are still built by Argyll.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result};
use meridian_core::adjust::{Meter, MeterError};
use meridian_core::argyll::spotread::Zeroing;
use meridian_core::color::{Chromaticity, Xyz};
use meridian_core::ddc::MonitorControl;
use meridian_core::sim::{SimMeter, SimPanel};

use crate::patch::{Desk, PatchScreen, Scene};
use crate::session::{DisplayPlan, Rig, Screen, Station};
use crate::spotread::Ask;
use crate::tint::{self, Ramp, Ramps};

#[derive(Default)]
struct Faults {
    scenes_left: Cell<Option<usize>>,
    cancel: RefCell<Arc<AtomicBool>>,
    readings_left: Cell<Option<usize>>,
    unplug_on_cancel: Cell<bool>,
    confirm: Cell<bool>,
    /// Readings that see this much light instead of the display's.
    misplaced: Cell<(usize, f64)>,
    unplugged: Cell<usize>,
    zero_tries: Cell<usize>,
    lose_next: Cell<bool>,
    covering: Cell<usize>,
    covered: Cell<usize>,
    /// By display index: the table it shows, or `None` where it cannot be read.
    tables: RefCell<BTreeMap<usize, Option<Ramp>>>,
    /// After this many more patches, sets the shown display's brightness behind Meridian's back.
    bump: Cell<Option<(usize, u16)>>,
    /// After this many more patches, shows this table on this display from then on.
    tint_later: Cell<Option<(usize, usize)>>,
    tint_table: RefCell<Ramp>,
}

#[derive(Default)]
pub struct FakeRig {
    panels: Vec<(String, String, SimPanel)>,
    without_control: RefCell<Vec<usize>>,
    faults: Rc<Faults>,
    /// How long each simulated reading takes.
    pub reading_time: Duration,
    /// Also cover this real output with the patches.
    pub real_output: Option<String>,
}

impl FakeRig {
    /// A wide-gamut display with an sRGB mode beside a standard one without.
    pub fn two_displays() -> Self {
        let standard = SimPanel::u4025qw();
        standard.with(|m| {
            m.fixed_looks.remove(&0x01);
            m.preset = 0x0C;
            m.gain_slot = None;
            m.user_gains = BTreeMap::from([(0x0B, [100, 100, 100]), (0x0C, [100, 99, 100])]);
            let p = |x, y, lum: f64| Chromaticity { x, y }.at_luminance(lum * 280.0);
            m.primaries = [
                p(0.640, 0.330, 0.2126),
                p(0.300, 0.600, 0.7152),
                p(0.150, 0.060, 0.0790),
            ];
        });
        Self {
            panels: vec![
                ("SIM-WIDE".into(), "Wide-gamut display".into(), SimPanel::u4025qw()),
                ("SIM-STANDARD".into(), "Standard display".into(), standard),
            ],
            ..Self::default()
        }
    }

    /// The same two with another standard display.
    pub fn three_displays() -> Self {
        let mut rig = Self::two_displays();
        let third = Self::two_displays().panels.remove(1).2;
        rig.panels.push(("SIM-THIRD".into(), "Third display".into(), third));
        rig
    }

    pub fn displays(&self) -> Vec<DisplayPlan> {
        self.panels
            .iter()
            .enumerate()
            .map(|(i, (key, name, _))| DisplayPlan {
                key: key.clone(),
                identity: key.clone(),
                twins: Vec::new(),
                name: name.clone(),
                connector: format!("SIM-{}", i + 1),
                desk: Some(Desk {
                    at: ([0, 4096][i.min(1)], [0, 288][i.min(1)]),
                    extent: [(4096, 1728), (3440, 1440)][i.min(1)],
                    size: Some([(940, 400), (800, 335)][i.min(1)]),
                }),
                meter_type: "e".into(),
            })
            .collect()
    }

    pub fn panel(&self, index: usize) -> &SimPanel {
        &self.panels[index].2
    }

    pub fn remove_control(&self, index: usize) {
        self.without_control.borrow_mut().push(index);
    }

    /// Cancels as the user would, once this many patches have been shown.
    pub fn cancel_after_scenes(&self, scenes: Option<usize>, cancel: Arc<AtomicBool>) {
        self.faults.scenes_left.set(scenes);
        *self.faults.cancel.borrow_mut() = cancel;
    }

    /// The display being measured stops answering at the moment of the cancel.
    pub fn unplug_on_cancel(&self) {
        self.faults.unplug_on_cancel.set(true);
    }

    /// The meter sees a steady `light` from somewhere else for this many readings.
    pub fn misplace_meter_for(&self, readings: usize, light: f64) {
        self.faults.misplaced.set((readings, light));
    }

    /// The next reading fails, and those after it work again.
    pub fn lose_next_reading(&self) {
        self.faults.lose_next.set(true);
    }

    /// The meter asks this many times for its cap at every start. All but the last try fail.
    pub fn zero_tries(&self, tries: usize) {
        self.faults.zero_tries.set(tries);
    }

    /// The meter cannot be started this many times.
    pub fn unplug_meter_for(&self, starts: usize) {
        self.faults.unplugged.set(starts);
    }

    /// How often a display was covered with patches.
    pub fn times_covered(&self) -> usize {
        self.faults.covered.get()
    }

    /// The display shows this gamma table instead of the identity.
    pub fn tint(&self, index: usize, ramp: Ramp) {
        self.faults.tables.borrow_mut().insert(index, Some(ramp));
    }

    /// The display's gamma table cannot be read.
    pub fn hide_ramp(&self, index: usize) {
        self.faults.tables.borrow_mut().insert(index, None);
    }

    /// Something else sets the brightness of the display being measured to `value` once
    /// `scenes` more patches have been shown.
    pub fn change_brightness_after_scenes(&self, scenes: usize, value: u16) {
        self.faults.bump.set(Some((scenes, value)));
    }

    /// Once `scenes` more patches have been shown, display `index` shows `ramp`.
    pub fn tint_after_scenes(&self, scenes: usize, index: usize, ramp: Ramp) {
        self.faults.tint_later.set(Some((scenes, index)));
        *self.faults.tint_table.borrow_mut() = ramp;
    }

    /// Presses Enter on every patch screen.
    pub fn confirm_on_screen(&self) {
        self.faults.confirm.set(true);
    }

    /// Unplugs the meter after this many readings.
    pub fn fail_meter_after(&self, readings: Option<usize>) {
        self.faults.readings_left.set(readings);
    }

    fn find(&self, display: &DisplayPlan) -> Result<(usize, &SimPanel)> {
        let at = self.panels.iter().position(|(key, ..)| *key == display.key);
        let at = at.context("no such simulated display")?;
        Ok((at, &self.panels[at].2))
    }
}

impl Rig for FakeRig {
    fn open(&mut self, display: &DisplayPlan) -> Result<Station> {
        let panel = self.find(display)?.1.clone();
        self.faults.covered.set(self.faults.covered.get() + 1);
        self.faults.covering.set(self.faults.covering.get() + 1);
        let cancel = self.faults.cancel.borrow().clone();
        let real = self
            .real_output
            .as_ref()
            .map(|o| PatchScreen::open(o, cancel))
            .transpose()?;
        Ok(Station {
            control: self.control(display)?,
            screen: Box::new(FakeScreen {
                panel,
                faults: self.faults.clone(),
                real,
            }),
        })
    }

    fn control(&mut self, display: &DisplayPlan) -> Result<Option<Box<dyn MonitorControl>>> {
        let (at, panel) = self.find(display)?;
        if self.without_control.borrow().contains(&at) {
            return Ok(None);
        }
        Ok(Some(Box::new(panel.control())))
    }

    fn ramps(&mut self, display: &DisplayPlan) -> Box<dyn Ramps> {
        let index = self.find(display).map_or(usize::MAX, |(at, _)| at);
        Box::new(FakeRamps {
            index,
            faults: self.faults.clone(),
        })
    }

    fn meter(&mut self, display: &DisplayPlan, ask: Ask<'_>) -> Result<Box<dyn Meter>> {
        assert_eq!(
            self.faults.covering.get(),
            0,
            "a display was covered while the meter was moved"
        );
        if self.faults.unplugged.get() > 0 {
            self.faults.unplugged.set(self.faults.unplugged.get() - 1);
            anyhow::bail!("no meter");
        }
        for n in 0..self.faults.zero_tries.get() {
            ask(&Zeroing::Dark, n > 0)?;
        }
        Ok(Box::new(FakeMeter {
            meter: self.find(display)?.1.meter(),
            faults: self.faults.clone(),
            time: self.reading_time,
        }))
    }
}

struct FakeRamps {
    index: usize,
    faults: Rc<Faults>,
}

impl Ramps for FakeRamps {
    fn read(&mut self) -> std::io::Result<Ramp> {
        match self.faults.tables.borrow().get(&self.index) {
            None => Ok(tint::straight(256)),
            Some(Some(ramp)) => Ok(ramp.clone()),
            Some(None) => Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "permission denied",
            )),
        }
    }
}

struct FakeScreen {
    panel: SimPanel,
    faults: Rc<Faults>,
    real: Option<PatchScreen>,
}

impl Drop for FakeScreen {
    fn drop(&mut self) {
        self.faults.covering.set(self.faults.covering.get() - 1);
    }
}

impl Screen for FakeScreen {
    fn show(&mut self, scene: Scene) -> Result<()> {
        self.panel.with(|m| m.patch = scene.rgb);
        match self.faults.tint_later.get() {
            Some((0, index)) => {
                let ramp = self.faults.tint_table.borrow().clone();
                self.faults.tables.borrow_mut().insert(index, Some(ramp));
                self.faults.tint_later.set(None);
            }
            Some((n, index)) => self.faults.tint_later.set(Some((n - 1, index))),
            None => {}
        }
        match self.faults.bump.get() {
            Some((0, value)) => {
                self.panel.with(|m| m.brightness = value);
                self.faults.bump.set(None);
            }
            Some((n, value)) => self.faults.bump.set(Some((n - 1, value))),
            None => {}
        }
        match self.faults.scenes_left.get() {
            Some(0) => {
                self.faults.cancel.borrow().store(true, Ordering::Relaxed);
                self.panel.with(|m| m.gone |= self.faults.unplug_on_cancel.get());
            }
            Some(n) => self.faults.scenes_left.set(Some(n - 1)),
            None => {}
        }
        self.real.as_ref().map_or(Ok(()), |r| r.show(scene))
    }

    fn confirmed(&mut self) -> bool {
        self.real.as_ref().is_some_and(PatchScreen::enter_pressed) || self.faults.confirm.get()
    }
}

struct FakeMeter {
    meter: SimMeter,
    faults: Rc<Faults>,
    time: Duration,
}

impl Meter for FakeMeter {
    fn read(&mut self) -> Result<Xyz, MeterError> {
        std::thread::sleep(self.time);
        if self.faults.lose_next.take() {
            return Err(MeterError::Failed("the meter was unplugged".into()));
        }
        match self.faults.readings_left.get() {
            Some(0) => return Err(MeterError::Failed("the meter was unplugged".into())),
            Some(n) => self.faults.readings_left.set(Some(n - 1)),
            None => {}
        }
        let (left, light) = self.faults.misplaced.get();
        if left > 0 {
            self.faults.misplaced.set((left - 1, light));
            return Ok(Xyz::new(light, light, light));
        }
        self.meter.read()
    }
}
