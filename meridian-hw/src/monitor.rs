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
    /// Names this display's files. Unique among the connected displays.
    pub key: String,
    /// Connectors of the other displays with the same identity.
    pub twins: Vec<String>,
    /// The output's name in the compositor, such as `DP-2`.
    pub connector: String,
    pub control: Option<I2cMonitor>,
}

impl Display {
    pub fn name(&self) -> String {
        self.id.name.clone().unwrap_or_else(|| self.key.clone())
    }
}

pub struct I2cMonitor {
    pub bus: PathBuf,
    ddc: I2cDeviceDdc,
}

struct Output {
    connector: String,
    edid: Vec<u8>,
    /// The i2c bus the graphics driver names for this connector. Not every driver does.
    linked: Option<u32>,
}

/// Every output in use, ordered by connector. An output that is connected but turned off,
/// such as a laptop panel under a closed lid, is left out.
fn outputs() -> Vec<Output> {
    let mut found: Vec<Output> = fs::read_dir("/sys/class/drm")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let at = e.path();
            // Entries are named for the card and the connector: card0-DP-2.
            let connector = e.file_name().to_str()?.split_once('-')?.1.to_string();
            if fs::read_to_string(at.join("enabled")).ok()?.trim() != "enabled" {
                return None;
            }
            let edid = fs::read(at.join("edid")).ok().filter(|e| !e.is_empty())?;
            let bus = |name: &str| name.strip_prefix("i2c-")?.parse().ok();
            let aux = fs::read_dir(&at)
                .ok()?
                .flatten()
                .find_map(|f| bus(f.file_name().to_str()?));
            let linked = aux.or_else(|| bus(fs::canonicalize(at.join("ddc")).ok()?.file_name()?.to_str()?));
            Some(Output {
                connector,
                edid,
                linked,
            })
        })
        .collect();
    found.sort_by(|a, b| a.connector.cmp(&b.connector));
    found
}

/// Changes when a display is connected, removed, turned on or turned off. Cheap to ask for.
pub fn connected() -> Vec<(String, Vec<u8>)> {
    outputs().into_iter().map(|o| (o.connector, o.edid)).collect()
}

/// The bus of each output. Identical monitors that nothing tells apart get none: a wrong
/// guess would write one monitor's settings to the other.
fn pair(outputs: &[Output], buses: &[(u32, [u8; 128])]) -> Vec<Option<u32>> {
    outputs
        .iter()
        .map(|o| {
            let same: Vec<u32> = buses
                .iter()
                .filter(|(_, edid)| o.edid.starts_with(edid))
                .map(|(bus, _)| *bus)
                .collect();
            // A bus shows only the first block, so outputs that differ after it are alike here.
            let first = |x: &Output| x.edid.get(..128).map(<[u8]>::to_vec);
            let alone = outputs.iter().filter(|x| first(x) == first(o)).count() == 1;
            match (o.linked.filter(|l| same.contains(l)), same.as_slice()) {
                (Some(bus), _) => Some(bus),
                (None, [only]) if alone => Some(*only),
                _ => None,
            }
        })
        .collect()
}

/// Adds the connector where displays share an identity.
fn unique_keys(displays: &[(&str, &str)]) -> Vec<String> {
    let shared = |key: &str| displays.iter().filter(|(k, _)| *k == key).count() > 1;
    displays
        .iter()
        .map(|(key, connector)| {
            if shared(key) {
                format!("{key}-{connector}")
            } else {
                (*key).to_string()
            }
        })
        .collect()
}

/// Every display in use, ordered by connector.
pub fn displays() -> Vec<Display> {
    let found: Vec<(Output, DisplayId)> = outputs()
        .into_iter()
        .filter_map(|o| DisplayId::parse(&o.edid).map(|id| (o, id)))
        .collect();
    let (outputs, ids): (Vec<Output>, Vec<DisplayId>) = found.into_iter().unzip();
    let plain: Vec<String> = ids.iter().map(DisplayId::key).collect();
    let named: Vec<(&str, &str)> = plain
        .iter()
        .zip(&outputs)
        .map(|(k, o)| (k.as_str(), o.connector.as_str()))
        .collect();
    let keys = unique_keys(&named);
    let twins: Vec<Vec<String>> = named
        .iter()
        .map(|(key, connector)| {
            let others = named.iter().filter(|(k, c)| k == key && c != connector);
            others.map(|(_, c)| (*c).to_string()).collect()
        })
        .collect();
    let mut monitors = i2c_monitors();
    let buses: Vec<(u32, [u8; 128])> = monitors.iter().map(|(bus, edid, _)| (*bus, *edid)).collect();
    let paired = pair(&outputs, &buses);
    ids.into_iter()
        .zip(keys.into_iter().zip(twins))
        .zip(outputs)
        .zip(paired)
        .map(|(((id, (key, twins)), output), bus)| {
            let at = bus.and_then(|b| monitors.iter().position(|(n, ..)| *n == b));
            Display {
                id,
                key,
                twins,
                connector: output.connector,
                control: at.map(|i| monitors.swap_remove(i).2),
            }
        })
        .collect()
}

/// Every i2c bus with a monitor on it, with the first block of its EDID. Buses that are not
/// graphics outputs are never touched: an SMBus can hold memory modules and board sensors.
fn i2c_monitors() -> Vec<(u32, [u8; 128], I2cMonitor)> {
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

fn open(number: u32) -> Option<(u32, [u8; 128], I2cMonitor)> {
    let bus = PathBuf::from(format!("/dev/i2c-{number}"));
    let mut ddc = ddc_i2c::from_i2c_device(&bus).ok()?;
    let mut edid = [0u8; 128];
    ddc.read_edid(0, &mut edid).ok()?;
    DisplayId::parse(&edid)?;
    Some((number, edid, I2cMonitor { bus, ddc }))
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

    fn settle(&mut self) {
        sleep(PRESET_SETTLE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(connector: &str, edid: u8, linked: Option<u32>) -> Output {
        Output {
            connector: connector.into(),
            edid: vec![edid; 128],
            linked,
        }
    }

    #[test]
    fn each_output_gets_its_own_bus_and_identical_monitors_are_never_guessed() {
        let buses = [(4, [1; 128]), (5, [2; 128]), (7, [3; 128]), (8, [3; 128])];
        let told_apart = [
            output("DP-1", 2, None),
            output("DP-2", 1, None),
            output("DP-3", 3, Some(8)),
            output("DP-4", 3, Some(7)),
            output("eDP-1", 9, None),
        ];
        assert_eq!(pair(&told_apart, &buses), [Some(5), Some(4), Some(8), Some(7), None]);
        let alike = [output("DP-3", 3, None), output("DP-4", 3, None)];
        assert_eq!(pair(&alike, &buses), [None, None]);
        let mut longer = output("DP-4", 3, None);
        longer.edid.extend([7; 128]);
        let same_start = [output("DP-3", 3, None), longer];
        assert_eq!(pair(&same_start, &buses[..3]), [None, None]);
        // Only one of the twins answers: it could be either.
        assert_eq!(pair(&alike, &buses[..3]), [None, None]);
    }

    #[test]
    fn displays_with_the_same_identity_get_different_keys() {
        let keys = unique_keys(&[("A", "DP-1"), ("B", "DP-2"), ("A", "DP-3")]);
        assert_eq!(keys, ["A-DP-1", "B", "A-DP-3"]);
    }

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
