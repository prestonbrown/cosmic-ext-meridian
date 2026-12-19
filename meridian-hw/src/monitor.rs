//! Monitors over the kernel's i2c-dev interface.

use std::fs;
use std::path::PathBuf;
use std::thread::sleep;
use std::time::Duration;

use ddc::{Ddc, Edid};
use ddc_i2c::I2cDeviceDdc;
use meridian_core::ddc::{DdcError, MonitorControl, Vcp};
use meridian_core::edid::DisplayId;

const ATTEMPTS: usize = 4;
/// Dell monitors take over a second to apply a preset and answer truthfully again.
const PRESET_SETTLE: Duration = Duration::from_millis(1500);
const WRITE_SETTLE: Duration = Duration::from_millis(100);

/// A connected display. Laptop panels and some monitors have no DDC control.
pub struct Display {
    pub id: DisplayId,
    /// The output's name in the compositor, such as `DP-2`.
    pub connector: String,
    pub control: Option<I2cMonitor>,
}

impl Display {
    pub fn name(&self) -> String {
        self.id.name.clone().unwrap_or_else(|| self.id.key())
    }
}

pub struct I2cMonitor {
    pub bus: PathBuf,
    ddc: I2cDeviceDdc,
}

/// Every connected display, ordered by connector.
pub fn displays() -> Vec<Display> {
    let mut buses = i2c_monitors();
    let mut found: Vec<(String, Vec<u8>)> = fs::read_dir("/sys/class/drm")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            // Entries are named for the card and the connector: card0-DP-2.
            let name = e.file_name().to_str()?.split_once('-')?.1.to_string();
            Some((name, fs::read(e.path().join("edid")).ok()?))
        })
        .collect();
    found.sort();
    found
        .into_iter()
        .filter_map(|(connector, edid)| {
            let id = DisplayId::parse(&edid)?;
            let at = buses.iter().position(|(bus_edid, _)| edid.starts_with(bus_edid));
            let control = at.map(|i| buses.remove(i).1);
            Some(Display { id, connector, control })
        })
        .collect()
}

/// Every i2c bus with a monitor on it, with the first block of its EDID. Buses that are not
/// graphics outputs are never touched: an SMBus can hold memory modules and board sensors.
fn i2c_monitors() -> Vec<([u8; 128], I2cMonitor)> {
    let mut buses: Vec<u32> = fs::read_dir("/sys/bus/i2c/devices")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.strip_prefix("i2c-")?.parse().ok())
        .filter(|n| {
            let name = fs::read_to_string(format!("/sys/bus/i2c/devices/i2c-{n}/name")).unwrap_or_default();
            is_graphics_bus(&name)
        })
        .collect();
    buses.sort_unstable();
    buses.into_iter().filter_map(open).collect()
}

fn is_graphics_bus(name: &str) -> bool {
    const GRAPHICS: [&str; 7] = ["NVIDIA", "AMDGPU", "i915", "DPDDC", "AUX", "nvkm", "Radeon"];
    !name.contains("SMBus") && GRAPHICS.iter().any(|g| name.contains(g))
}

fn open(bus: u32) -> Option<([u8; 128], I2cMonitor)> {
    let bus = PathBuf::from(format!("/dev/i2c-{bus}"));
    let mut ddc = ddc_i2c::from_i2c_device(&bus).ok()?;
    let mut edid = [0u8; 128];
    ddc.read_edid(0, &mut edid).ok()?;
    DisplayId::parse(&edid)?;
    Some((edid, I2cMonitor { bus, ddc }))
}

/// Runs a DDC exchange until it succeeds: single exchanges fail now and then on a healthy bus.
fn retry<T, E: std::fmt::Display>(mut f: impl FnMut() -> Result<T, E>) -> Result<T, DdcError> {
    let mut last = String::new();
    for _ in 0..ATTEMPTS {
        match f() {
            Ok(v) => return Ok(v),
            Err(e) => last = e.to_string(),
        }
        sleep(WRITE_SETTLE);
    }
    Err(DdcError::Io(last))
}

impl MonitorControl for I2cMonitor {
    fn get(&mut self, vcp: Vcp) -> Result<u16, DdcError> {
        let value = retry(|| self.ddc.get_vcp_feature(vcp.code()))?.value();
        // A preset is one byte; some monitors leave other data in the high byte.
        Ok(if vcp == Vcp::Preset { value & 0xFF } else { value })
    }

    fn set(&mut self, vcp: Vcp, value: u16) -> Result<(), DdcError> {
        retry(|| self.ddc.set_vcp_feature(vcp.code(), value))?;
        sleep(if vcp == Vcp::Preset {
            PRESET_SETTLE
        } else {
            WRITE_SETTLE
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_graphics_buses_are_probed() {
        assert!(is_graphics_bus("NVIDIA i2c adapter 5 at 1:00.0"));
        assert!(is_graphics_bus("AMDGPU DM aux hw bus 1"));
        assert!(!is_graphics_bus("SMBus PIIX4 adapter port 0 at 0b00"));
        assert!(!is_graphics_bus("Synopsys DesignWare I2C adapter"));
    }

    #[test]
    fn retry_returns_the_first_success_and_gives_up_eventually() {
        let mut calls = 0;
        let r = retry(|| {
            calls += 1;
            if calls < 3 { Err("busy") } else { Ok(calls) }
        });
        assert_eq!(r, Ok(3));
        assert_eq!(retry(|| Err::<(), _>("dead")), Err(DdcError::Io("dead".into())));
    }
}
