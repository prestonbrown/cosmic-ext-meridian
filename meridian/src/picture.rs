//! The color range diagram: every color the eye can see, with the part a display can show lit.

use cosmic::widget::image::Handle;
use meridian_core::color::{Chromaticity, Xyz};
use meridian_core::gamut::{self, Point, SRGB, Triangle};
use meridian_hw::store::Record;

/// The pure spectral colors, CIE 1931 2°, from violet to red.
const SPECTRUM: [(f64, f64); 33] = [
    (0.1741, 0.0050),
    (0.1714, 0.0051),
    (0.1689, 0.0069),
    (0.1644, 0.0109),
    (0.1566, 0.0177),
    (0.1440, 0.0297),
    (0.1241, 0.0578),
    (0.1096, 0.0868),
    (0.0913, 0.1327),
    (0.0687, 0.2007),
    (0.0454, 0.2950),
    (0.0235, 0.4127),
    (0.0082, 0.5384),
    (0.0039, 0.6548),
    (0.0139, 0.7502),
    (0.0389, 0.8120),
    (0.0743, 0.8338),
    (0.1142, 0.8262),
    (0.1547, 0.8059),
    (0.2296, 0.7543),
    (0.3016, 0.6923),
    (0.3731, 0.6245),
    (0.4441, 0.5547),
    (0.5125, 0.4866),
    (0.5752, 0.4242),
    (0.6270, 0.3725),
    (0.6658, 0.3340),
    (0.6915, 0.3083),
    (0.7079, 0.2920),
    (0.7190, 0.2809),
    (0.7260, 0.2740),
    (0.7300, 0.2700),
    (0.7347, 0.2653),
];

/// Size on the page. The picture has twice the pixels.
pub const WIDTH: f32 = 264.0;
pub const HEIGHT: f32 = 248.0;
const SCALE: f64 = 2.0;
/// Pixels per unit of u'v', and the u'v' at the left and bottom edges.
const ZOOM: f64 = 408.0 * SCALE;
const CORNER: Point = (-0.005, 0.0);
const DIMMED: f64 = 0.22;

#[derive(Clone, Copy, PartialEq)]
pub enum Line {
    /// By the display's place in the row.
    Display(usize),
    Srgb,
}

impl Line {
    const fn look(self) -> ([u8; 3], f64, bool) {
        const DISPLAYS: [[u8; 3]; 4] = [[255; 3], [0; 3], [0x80, 0, 0x90], [0xFF, 0xA0, 0]];
        match self {
            Self::Display(i) => (DISPLAYS[i % DISPLAYS.len()], 2.0, false),
            Self::Srgb => ([255; 3], 1.2, true),
        }
    }
}

/// What the display can show, where the measurements make a triangle.
pub fn range_of(record: &Record) -> Option<Triangle> {
    let range = gamut::triangle(record.primaries?.map(Xyz::chromaticity));
    // False for NaN too, which a reading of no light leads to.
    (gamut::area(&range) > 1e-4).then_some(range)
}

pub fn srgb() -> Triangle {
    gamut::triangle(SRGB)
}

struct Canvas {
    width: usize,
    height: usize,
    pixels: Vec<u8>,
}

impl Canvas {
    fn new(width: f32, height: f32) -> Self {
        let (width, height) = (
            (f64::from(width) * SCALE) as usize,
            (f64::from(height) * SCALE) as usize,
        );
        Self {
            width,
            height,
            pixels: vec![0; width * height * 4],
        }
    }

    fn put(&mut self, x: usize, y: usize, rgb: [u8; 3], alpha: f64) {
        let at = (y * self.width + x) * 4;
        let px = &mut self.pixels[at..at + 4];
        let (under, a) = (f64::from(px[3]) / 255.0, alpha.clamp(0.0, 1.0));
        let out = a + under * (1.0 - a);
        if out <= 0.0 {
            return;
        }
        for i in 0..3 {
            let mixed = (f64::from(rgb[i]) * a + f64::from(px[i]) * under * (1.0 - a)) / out;
            px[i] = mixed.round() as u8;
        }
        px[3] = (out * 255.0).round() as u8;
    }

    fn stroke(&mut self, a: Point, b: Point, line: Line) {
        let (rgb, width, dashed) = line.look();
        let half = width * SCALE / 2.0;
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let length = dx.hypot(dy);
        let reach = half + 1.0;
        let span = |p: f64, q: f64, limit: usize| {
            let (low, high) = (p.min(q) - reach, p.max(q) + reach);
            low.max(0.0) as usize..(high.max(0.0) as usize + 1).min(limit)
        };
        for y in span(a.1, b.1, self.height) {
            for x in span(a.0, b.0, self.width) {
                let (px, py) = (x as f64 + 0.5 - a.0, y as f64 + 0.5 - a.1);
                let along = ((px * dx + py * dy) / length).clamp(0.0, length);
                if dashed && along % (9.0 * SCALE) > 5.0 * SCALE {
                    continue;
                }
                let away = (px - dx * along / length).hypot(py - dy * along / length);
                self.put(x, y, rgb, half + 0.5 - away);
            }
        }
    }

    fn handle(self) -> Handle {
        Handle::from_rgba(self.width as u32, self.height as u32, self.pixels)
    }
}

/// The brightest screen color of this hue.
fn color_at((u, v): Point) -> [u8; 3] {
    let d = 6.0 * u - 16.0 * v + 12.0;
    let c = Chromaticity {
        x: 9.0 * u / d,
        y: 4.0 * v / d,
    };
    let p = c.at_luminance(1.0);
    let rgb = [
        3.2406 * p.x - 1.5372 * p.y - 0.4986 * p.z,
        -0.9689 * p.x + 1.8758 * p.y + 0.0415 * p.z,
        0.0557 * p.x - 0.2040 * p.y + 1.0570 * p.z,
    ];
    let top = rgb.iter().copied().fold(f64::MIN_POSITIVE, f64::max);
    rgb.map(|c| ((c / top).max(0.0).powf(1.0 / 2.2) * 255.0).round() as u8)
}

fn inside(outline: &[Point], p: Point) -> bool {
    let mut within = false;
    for (i, a) in outline.iter().enumerate() {
        let b = outline[(i + 1) % outline.len()];
        if (a.1 > p.1) != (b.1 > p.1) && p.0 < (b.0 - a.0) * (p.1 - a.1) / (b.1 - a.1) + a.0 {
            within = !within;
        }
    }
    within
}

fn draw(ranges: &[(Line, Triangle)]) -> Canvas {
    let mut canvas = Canvas::new(WIDTH, HEIGHT);
    let outline: Vec<Point> = SPECTRUM
        .iter()
        .map(|&(x, y)| Chromaticity { x, y }.uv_prime())
        .collect();
    for y in 0..canvas.height {
        for x in 0..canvas.width {
            let at = |dx: f64, dy: f64| {
                (
                    CORNER.0 + (x as f64 + dx) / ZOOM,
                    CORNER.1 + (canvas.height as f64 - y as f64 - dy) / ZOOM,
                )
            };
            let corners = [at(0.25, 0.25), at(0.75, 0.25), at(0.25, 0.75), at(0.75, 0.75)];
            let seen = corners.iter().filter(|p| inside(&outline, **p)).count() as f64 / 4.0;
            if seen > 0.0 {
                let center = at(0.5, 0.5);
                let lit = ranges.iter().any(|(_, t)| gamut::contains(t, center));
                canvas.put(x, y, color_at(center), if lit { seen } else { seen * DIMMED });
            }
        }
    }
    let to_pixel = |p: Point| ((p.0 - CORNER.0) * ZOOM, HEIGHT as f64 * SCALE - (p.1 - CORNER.1) * ZOOM);
    let lines = ranges.iter().copied().chain([(Line::Srgb, srgb())]);
    for (line, t) in lines {
        for i in 0..3 {
            canvas.stroke(to_pixel(t[i]), to_pixel(t[(i + 1) % 3]), line);
        }
    }
    canvas
}

/// What each display can show, lit, with sRGB as a dashed outline.
pub fn ranges(shown: &[(Line, Triangle)]) -> Handle {
    draw(shown).handle()
}

/// A short piece of a line, for the legend.
pub fn legend(line: Line) -> Handle {
    let mut canvas = Canvas::new(28.0, 14.0);
    for y in 0..canvas.height {
        for x in 0..canvas.width {
            canvas.put(x, y, [0x80; 3], 1.0);
        }
    }
    let y = canvas.height as f64 / 2.0;
    canvas.stroke((4.0 * SCALE, y), (24.0 * SCALE, y), line);
    canvas.handle()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(c: &Canvas, p: Chromaticity) -> [u8; 4] {
        let (u, v) = p.uv_prime();
        let x = ((u - CORNER.0) * ZOOM) as usize;
        let y = (c.height as f64 - (v - CORNER.1) * ZOOM) as usize;
        let at = (y * c.width + x) * 4;
        c.pixels[at..at + 4].try_into().unwrap()
    }

    #[test]
    fn a_meter_that_saw_no_light_gives_no_range() {
        let mut record: Record = serde_json::from_value(serde_json::json!({
            "taken_at": 0, "kind": "Calibration", "goal": "Vivid",
            "target": meridian_core::goal::Goal::Vivid.target(),
            "white": Xyz::new(95.0, 100.0, 108.0), "before": null, "delta_uv": 0.0,
            "accuracy": { "average": 0.0, "worst": 0.0 }, "brightness": null, "gains": null,
            "profile": "", "meter_type": "e", "patches": 90, "matched_with": []
        }))
        .unwrap();
        assert!(range_of(&record).is_none(), "a record from before ranges were kept");
        let [r, g, b] = SRGB.map(|c| c.at_luminance(10.0));
        record.primaries = Some([r, g, b]);
        assert!(range_of(&record).is_some());
        record.primaries = Some([r, Xyz::new(0.0, 0.0, 0.0), b]);
        assert!(range_of(&record).is_none());
    }

    #[test]
    fn colors_a_display_can_show_are_lit_and_the_rest_are_dimmed() {
        let c = draw(&[(Line::Display(0), srgb())]);
        let white = pixel(&c, meridian_core::color::D65);
        assert!(white.iter().all(|v| *v > 245), "{white:?}");
        let [r, g, b, a] = pixel(&c, Chromaticity { x: 0.55, y: 0.35 });
        assert!(r > 240 && r > g && r > b && a == 255, "{r} {g} {b} {a}");
        // A spectral green no sRGB display reaches.
        let [r, g, b, a] = pixel(&c, Chromaticity { x: 0.12, y: 0.75 });
        assert!(g > r && g > b && (30..90).contains(&a), "{r} {g} {b} {a}");
        assert_eq!(c.pixels[3], 0, "nothing is drawn outside the visible colors");
    }
}
