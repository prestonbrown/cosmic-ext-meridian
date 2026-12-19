//! Argyll's CGATS text files: the patch list `targen` writes and the measurements
//! `colprof` reads.

use std::fmt::Write;

use crate::color::Xyz;

/// One measured patch.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    pub rgb: [u8; 3],
    /// cd/m².
    pub xyz: Xyz,
}

/// The patches of a `.ti1` file's first table, rounded to the 8 bits a screen shows.
pub fn parse_ti1(text: &str) -> Option<Vec<[u8; 3]>> {
    let mut lines = text.lines().map(str::trim);
    lines.find(|l| *l == "BEGIN_DATA_FORMAT")?;
    let fields: Vec<&str> = lines.next()?.split_whitespace().collect();
    let column = |name| fields.iter().position(|f| *f == name);
    let at = [column("RGB_R")?, column("RGB_G")?, column("RGB_B")?];
    lines.find(|l| *l == "BEGIN_DATA")?;
    lines
        .take_while(|l| *l != "END_DATA")
        .map(|l| {
            let row: Vec<&str> = l.split_whitespace().collect();
            let level = |i: usize| {
                let percent: f64 = row.get(i)?.parse().ok()?;
                Some((percent * 2.55).round().clamp(0.0, 255.0) as u8)
            };
            Some([level(at[0])?, level(at[1])?, level(at[2])?])
        })
        .collect()
}

/// A `.ti3` file for a display, with XYZ scaled so the brightest sample is Y = 100.
pub fn write_ti3(samples: &[Sample], instrument: &str) -> String {
    let white = samples
        .iter()
        .map(|s| s.xyz)
        .max_by(|a, b| a.y.total_cmp(&b.y))
        .unwrap_or(Xyz::new(0.0, 100.0, 0.0));
    let mut out = format!(
        "CTI3\n\n\
         DESCRIPTOR \"Argyll Calibration Target chart information 3\"\n\
         ORIGINATOR \"Meridian\"\n\
         DEVICE_CLASS \"DISPLAY\"\n\
         COLOR_REP \"RGB_XYZ\"\n\
         TARGET_INSTRUMENT \"{instrument}\"\n\
         NORMALIZED_TO_Y_100 \"YES\"\n\
         LUMINANCE_XYZ_CDM2 \"{:.6} {:.6} {:.6}\"\n\n\
         NUMBER_OF_FIELDS 7\nBEGIN_DATA_FORMAT\n\
         SAMPLE_ID RGB_R RGB_G RGB_B XYZ_X XYZ_Y XYZ_Z\nEND_DATA_FORMAT\n\n\
         NUMBER_OF_SETS {}\nBEGIN_DATA\n",
        white.x,
        white.y,
        white.z,
        samples.len()
    );
    let k = 100.0 / white.y;
    for (i, s) in samples.iter().enumerate() {
        let [r, g, b] = s.rgb.map(|v| f64::from(v) / 2.55);
        // Writing to a String cannot fail.
        let _ = writeln!(
            out,
            "{} {r:.5} {g:.5} {b:.5} {:.6} {:.6} {:.6}",
            i + 1,
            s.xyz.x * k,
            s.xyz.y * k,
            s.xyz.z * k
        );
    }
    out.push_str("END_DATA\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const TI1: &str = "CTI1\n\nNUMBER_OF_FIELDS 7\nBEGIN_DATA_FORMAT\n\
        SAMPLE_ID RGB_R RGB_G RGB_B XYZ_X XYZ_Y XYZ_Z \nEND_DATA_FORMAT\n\nNUMBER_OF_SETS 3\nBEGIN_DATA\n\
        1 100.0000 100.0000 100.0000 95.10649 100.0000 108.8440 \n\
        2 24.38947 49.24834 68.53356 17.95096 19.74130 43.76711 \n\
        3 0.00000 0.00000 0.00000 1.000000 1.000000 1.000000 \nEND_DATA\n\
        CTI1\nBEGIN_DATA\n9 9 9 9 9 9 9\nEND_DATA\n";

    #[test]
    fn reads_the_first_table_of_a_targen_file() {
        assert_eq!(
            parse_ti1(TI1).unwrap(),
            vec![[255, 255, 255], [62, 126, 175], [0, 0, 0]]
        );
        assert_eq!(parse_ti1("CTI1\n"), None);
        assert_eq!(parse_ti1(&TI1.replace("24.38947", "oops")), None);
    }

    #[test]
    fn ti3_is_scaled_to_white_and_keeps_its_luminance() {
        let samples = [
            Sample {
                rgb: [0, 51, 255],
                xyz: Xyz::new(6.0, 12.0, 24.0),
            },
            Sample {
                rgb: [255; 3],
                xyz: Xyz::new(114.0, 120.0, 130.8),
            },
        ];
        let text = write_ti3(&samples, "Spyder5");
        assert!(
            text.contains("\n1 0.00000 20.00000 100.00000 5.000000 10.000000 20.000000\n"),
            "{text}"
        );
        assert!(text.contains("\n2 100.00000 100.00000 100.00000 95.000000 100.000000 109.000000\n"));
        assert!(text.contains("LUMINANCE_XYZ_CDM2 \"114.000000 120.000000 130.800000\""));
    }
}
