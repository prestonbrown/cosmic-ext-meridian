//! The real displays and the real meter.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use anyhow::{Context, Result};
use meridian_core::adjust::Meter;
use meridian_core::ddc::MonitorControl;

use crate::monitor::{Display, displays};
use crate::patch::{PatchScreen, Scene};
use crate::session::{DisplayPlan, Rig, Screen, Station};
use crate::spotread::{Ask, SpotreadMeter};
use crate::tint::{DrmRamps, Ramps};

/// White LED, the most common backlight.
pub const DEFAULT_METER_TYPE: &str = "e";

pub struct HardwareRig {
    cancel: Arc<AtomicBool>,
}

impl HardwareRig {
    /// Esc on a patch screen sets `cancel`, and setting it ends any wait for the meter.
    pub fn new(cancel: Arc<AtomicBool>) -> Self {
        Self { cancel }
    }
}

impl From<&Display> for DisplayPlan {
    fn from(d: &Display) -> Self {
        Self {
            key: d.key.clone(),
            identity: d.id.key(),
            twins: d.twins.clone(),
            name: d.name(),
            connector: d.connector.clone(),
            desk: None,
            meter_type: DEFAULT_METER_TYPE.into(),
        }
    }
}

impl Rig for HardwareRig {
    fn open(&mut self, display: &DisplayPlan) -> Result<Station> {
        Ok(Station {
            control: self.control(display)?,
            screen: Box::new(PatchScreen::open(&display.connector, self.cancel.clone())?),
        })
    }

    fn control(&mut self, display: &DisplayPlan) -> Result<Option<Box<dyn MonitorControl>>> {
        let found = displays()
            .into_iter()
            .find(|d| d.id.key() == display.identity && d.connector == display.connector)
            .with_context(|| format!("{} is not connected", display.name))?;
        Ok(found.control.map(|c| Box::new(c) as Box<dyn MonitorControl>))
    }

    fn ramps(&mut self, display: &DisplayPlan) -> Box<dyn Ramps> {
        Box::new(DrmRamps {
            connector: display.connector.clone(),
        })
    }

    fn meter(&mut self, display: &DisplayPlan, ask: Ask<'_>) -> Result<Box<dyn Meter>> {
        Ok(Box::new(SpotreadMeter::start(
            &display.meter_type,
            self.cancel.clone(),
            ask,
        )?))
    }
}

impl Screen for PatchScreen {
    fn show(&mut self, scene: Scene) -> Result<()> {
        PatchScreen::show(self, scene)
    }

    fn confirmed(&mut self) -> bool {
        self.enter_pressed()
    }
}
