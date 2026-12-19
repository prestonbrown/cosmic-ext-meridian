//! Who a display is, from the first block of its EDID.

/// Identity that stays with the monitor whatever connector it is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayId {
    /// Three-letter manufacturer code, such as `DEL`.
    pub make: String,
    pub product: u16,
    /// The serial text descriptor, or the numeric serial when there is none.
    pub serial: String,
    /// The monitor name descriptor, such as `DELL U4025QW`.
    pub name: Option<String>,
}

impl DisplayId {
    /// `None` when the block is short, corrupt or not an EDID.
    pub fn parse(edid: &[u8]) -> Option<Self> {
        let block = edid.get(..128)?;
        if block[..8] != [0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0] {
            return None;
        }
        if block.iter().fold(0u8, |sum, b| sum.wrapping_add(*b)) != 0 {
            return None;
        }
        let packed = u16::from_be_bytes([block[8], block[9]]);
        let letter = |shift: u16| char::from(b'A' - 1 + ((packed >> shift) & 0x1F) as u8);
        let number = u32::from_le_bytes([block[12], block[13], block[14], block[15]]);
        Some(Self {
            make: [letter(10), letter(5), letter(0)].iter().collect(),
            product: u16::from_le_bytes([block[10], block[11]]),
            serial: descriptor(block, 0xFF).unwrap_or_else(|| number.to_string()),
            name: descriptor(block, 0xFC),
        })
    }

    /// A key safe to use as a file name.
    pub fn key(&self) -> String {
        format!("{}-{:04X}-{}", self.make, self.product, self.serial)
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' })
            .collect()
    }
}

/// The text of the display descriptor with this tag.
fn descriptor(block: &[u8], tag: u8) -> Option<String> {
    let d = block[54..126].chunks(18).find(|d| d[..3] == [0, 0, 0] && d[3] == tag)?;
    let text: String = d[5..]
        .iter()
        .take_while(|&&b| b != b'\n')
        .map(|&b| char::from(b))
        .collect();
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edid(descriptors: &[(u8, &str)]) -> Vec<u8> {
        let mut b = vec![0u8; 128];
        b[..8].copy_from_slice(&[0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0]);
        // "DEL" is 0x10AC in every Dell EDID.
        b[8..16].copy_from_slice(&[0x10, 0xAC, 0x34, 0x12, 0x78, 0x56, 0x00, 0x00]);
        for (i, (tag, text)) in descriptors.iter().enumerate() {
            let at = 54 + i * 18;
            b[at + 3] = *tag;
            let padded = format!("{text}\n             ");
            b[at + 5..at + 18].copy_from_slice(&padded.as_bytes()[..13]);
        }
        let sum = b.iter().fold(0u8, |s, v| s.wrapping_add(*v));
        b[127] = sum.wrapping_neg();
        b
    }

    #[test]
    fn reads_make_product_name_and_serial() {
        let id = DisplayId::parse(&edid(&[(0xFF, "AB/12 3"), (0xFC, "DELL TEST")])).unwrap();
        assert_eq!((id.make.as_str(), id.product), ("DEL", 0x1234));
        assert_eq!(id.name.as_deref(), Some("DELL TEST"));
        assert_eq!(id.serial, "AB/12 3");
        assert_eq!(id.key(), "DEL-1234-AB_12_3");
    }

    #[test]
    fn numeric_serial_stands_in_for_a_missing_descriptor() {
        let id = DisplayId::parse(&edid(&[])).unwrap();
        assert_eq!(id.serial, "22136");
        assert_eq!(id.name, None);
    }

    #[test]
    fn corrupt_or_short_blocks_are_refused() {
        let good = edid(&[]);
        let mut flipped = good.clone();
        flipped[20] ^= 1;
        assert_eq!(DisplayId::parse(&flipped), None);
        assert_eq!(DisplayId::parse(&good[..127]), None);
        assert_eq!(DisplayId::parse(&[0u8; 128]), None);
    }
}
