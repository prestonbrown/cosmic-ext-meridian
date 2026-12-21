//! Whether something else is tinting a display. A gamma table that is not the identity
//! changes the light the meter reads and cannot be seen from the monitor's own settings,
//! so a measurement under one describes the tint and not the display.
//!
//! The table is read, never written, and without DRM master, so it works while the
//! compositor holds the card. The reading follows Night Light's `read_ramp`
//! (cosmic-ext-nightlight, nightlight-core/src/drm.rs): the CRTC's `GAMMA_LUT` blob first,
//! because it is what the hardware uses, and the legacy table where a driver has no blob.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::{AsFd, BorrowedFd};

use drm::Device as BasicDevice;
use drm::control::{Device as ControlDevice, connector, crtc, from_u32};

/// Red, green and blue tables of equal length, 16 bits per entry.
pub type Ramp = [Vec<u16>; 3];

/// The kernel's own identity ramp is `i << 8` on 256 entries, up to 255 below the exact
/// one, so anything within this of the exact ramp counts as untouched.
pub const TOLERANCE: u16 = 256;

/// What this display's ramp tells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tint {
    Clear,
    /// A color tool changed it. Holds the text to show.
    Tinted(String),
    /// It could not be read. Holds the text to show as a warning.
    Unknown(String),
}

/// Reads the ramp a display is showing now.
pub trait Ramps {
    fn read(&mut self) -> io::Result<Ramp>;
}

/// The reading used by the real displays: the table of the CRTC behind a connector.
pub struct DrmRamps {
    /// The compositor's name for the output, such as `DP-2`.
    pub connector: String,
}

/// Whether every entry is within [`TOLERANCE`] of the straight line from 0 to 65535.
pub fn is_identity(ramp: &Ramp) -> bool {
    ramp.iter().all(|channel| {
        let last = channel.len().saturating_sub(1).max(1) as u64;
        channel.len() > 1
            && channel.iter().enumerate().all(|(i, &v)| {
                let exact = (i as u64 * 65535 + last / 2) / last;
                u64::from(v).abs_diff(exact) <= u64::from(TOLERANCE)
            })
    })
}

/// Reads the table and judges it. `name` is how the display is named to the user.
pub fn check(ramps: &mut dyn Ramps, name: &str) -> Tint {
    match ramps.read() {
        Ok(ramp) if is_identity(&ramp) => Tint::Clear,
        Ok(_) => Tint::Tinted(format!(
            "{name} is tinted by Night Light or another color tool. Turn it off to measure."
        )),
        Err(e) => Tint::Unknown(format!(
            "Could not check whether {name} is tinted by Night Light or another color tool ({e}). \
             Measuring anyway; the result is wrong if one is on."
        )),
    }
}

struct Card(File);

impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}
impl BasicDevice for Card {}
impl ControlDevice for Card {}

impl Ramps for DrmRamps {
    /// The sysfs entry `/sys/class/drm/cardN-<connector>` names the card and carries the
    /// DRM id of the connector, which the connector, its encoder and its CRTC then follow.
    /// The kernel's connector name is the one the compositor reports for the output, so
    /// two monitors with the same EDID are still told apart.
    fn read(&mut self) -> io::Result<Ramp> {
        let missing = |what: &str| io::Error::new(io::ErrorKind::NotFound, what.to_string());
        let (card_name, dir) = fs::read_dir("/sys/class/drm")?
            .flatten()
            .find_map(|e| {
                let name = e.file_name().into_string().ok()?;
                let (card, connector) = name.split_once('-')?;
                (connector == self.connector && card.starts_with("card")).then(|| (card.to_string(), e.path()))
            })
            .ok_or_else(|| missing("no such connector"))?;
        let id: u32 = fs::read_to_string(dir.join("connector_id"))?
            .trim()
            .parse()
            .map_err(|_| missing("unreadable connector id"))?;
        // Read-only: reading a table needs no write access and no master.
        let card = Card(OpenOptions::new().read(true).open(format!("/dev/dri/{card_name}"))?);
        let handle: connector::Handle = from_u32(id).ok_or_else(|| missing("bad connector id"))?;
        let encoder = card
            .get_connector(handle, false)?
            .current_encoder()
            .ok_or_else(|| missing("connector has no encoder"))?;
        let crtc = card
            .get_encoder(encoder)?
            .crtc()
            .ok_or_else(|| missing("connector has no CRTC"))?;
        read_ramp(&card, crtc)
    }
}

fn read_ramp(card: &Card, crtc: crtc::Handle) -> io::Result<Ramp> {
    for (&prop, &value) in card.get_properties(crtc)?.iter() {
        if card.get_property(prop)?.name().to_bytes() != b"GAMMA_LUT" {
            continue;
        }
        // No blob means no table, which the hardware treats as identity.
        if value == 0 {
            return Ok(straight(256));
        }
        // An array of `struct drm_color_lut { u16 red, green, blue, reserved; }`.
        let bytes = card.get_property_blob(value)?;
        let mut ramp = [Vec::new(), Vec::new(), Vec::new()];
        for entry in bytes.chunks_exact(8) {
            for (i, channel) in ramp.iter_mut().enumerate() {
                channel.push(u16::from_ne_bytes([entry[i * 2], entry[i * 2 + 1]]));
            }
        }
        return Ok(ramp);
    }
    let size = card.get_crtc(crtc)?.gamma_length() as usize;
    if size == 0 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "the driver has no gamma table",
        ));
    }
    let [mut red, mut green, mut blue] = [vec![0; size], vec![0; size], vec![0; size]];
    card.get_gamma(crtc, &mut red, &mut green, &mut blue)?;
    Ok([red, green, blue])
}

/// The exact identity ramp of `size` entries.
pub fn straight(size: usize) -> Ramp {
    let last = size.saturating_sub(1).max(1) as u64;
    let channel: Vec<u16> = (0..size as u64)
        .map(|i| ((i * 65535 + last / 2) / last) as u16)
        .collect();
    [channel.clone(), channel.clone(), channel]
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed(io::Result<Ramp>);
    impl Ramps for Fixed {
        fn read(&mut self) -> io::Result<Ramp> {
            match &self.0 {
                Ok(r) => Ok(r.clone()),
                Err(e) => Err(io::Error::new(e.kind(), e.to_string())),
            }
        }
    }

    /// The kernel's default table: `i << 8` on 256 entries.
    fn kernel() -> Ramp {
        let channel: Vec<u16> = (0..256u16).map(|i| i << 8).collect();
        [channel.clone(), channel.clone(), channel]
    }

    /// Blue cut to 40% and green to 75%, about what 3000 K does to a ramp.
    fn warm() -> Ramp {
        let [r, g, b] = straight(256);
        [
            r,
            g.iter().map(|&v| (f64::from(v) * 0.75) as u16).collect(),
            b.iter().map(|&v| (f64::from(v) * 0.40) as u16).collect(),
        ]
    }

    #[test]
    fn the_kernels_own_ramp_and_the_exact_one_are_untouched() {
        assert_eq!(check(&mut Fixed(Ok(kernel())), "DELL"), Tint::Clear);
        assert_eq!(check(&mut Fixed(Ok(straight(1024))), "DELL"), Tint::Clear);
    }

    #[test]
    fn a_3000_k_ramp_is_a_tint_and_says_how_to_measure() {
        let Tint::Tinted(text) = check(&mut Fixed(Ok(warm())), "DELL") else {
            panic!("a warm ramp must be refused");
        };
        assert_eq!(
            text,
            "DELL is tinted by Night Light or another color tool. Turn it off to measure."
        );
    }

    #[test]
    fn one_channel_off_by_a_little_over_the_tolerance_is_a_tint() {
        let mut ramp = straight(256);
        ramp[1][128] += 300;
        assert!(!is_identity(&ramp));
        let mut ramp = straight(256);
        ramp[1][128] += 200;
        assert!(is_identity(&ramp));
    }

    #[test]
    fn a_ramp_that_cannot_be_read_warns_and_does_not_block() {
        let err = io::Error::new(io::ErrorKind::PermissionDenied, "permission denied");
        let Tint::Unknown(text) = check(&mut Fixed(Err(err)), "DELL") else {
            panic!("an unreadable device is a warning");
        };
        assert!(text.contains("permission denied") && text.contains("Measuring anyway"));
    }

    #[test]
    fn an_empty_table_is_not_identity() {
        assert!(!is_identity(&[vec![], vec![], vec![]]));
    }
}

#[cfg(test)]
mod real_device {
    use super::*;

    /// Reads the real table of the connector named in `MERIDIAN_TEST_CONNECTOR`. Run by hand:
    /// `cargo test -p meridian-hw real_table -- --ignored --nocapture`.
    #[test]
    #[ignore = "reads /dev/dri"]
    fn real_table_of_the_named_connector_can_be_read() {
        let connector = std::env::var("MERIDIAN_TEST_CONNECTOR").expect("set MERIDIAN_TEST_CONNECTOR");
        let ramp = DrmRamps { connector }.read().unwrap();
        println!("entries {}, identity {}", ramp[0].len(), is_identity(&ramp));
    }
}
