//! Drawings: the user's displays as they stand on the desk, and a picture for each goal.

use std::fmt::Write;

use cosmic::widget::svg::Handle;
use meridian_core::goal::Goal;
use meridian_hw::patch::Desk;

/// Width of the desk drawing on the page, and its height with one row of displays.
pub const DESK: (f32, f32) = (640.0, 206.0);
/// Its height when displays stand above each other.
const TALL: f32 = 270.0;
/// Size of a goal's picture.
pub const CARD: (f32, f32) = (148.0, 84.0);

/// For a display whose place is unknown.
const USUAL: (u32, u32) = (2560, 1440);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Screen {
    Picture,
    /// One flat color, as while measuring.
    Patch([u8; 3]),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Badge {
    Good,
    Drifted,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Monitor {
    pub desk: Option<Desk>,
    pub screen: Screen,
    pub badge: Option<Badge>,
    /// The meter hangs on this one.
    pub meter: bool,
    /// Drawn faintly, because another one is meant.
    pub faded: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

/// Where each screen goes, and how tall the drawing is: as the desktop arranges them, with
/// room between them and for a stand below.
fn arrange(monitors: &[Monitor]) -> (Vec<Rect>, f64) {
    const EDGE: f64 = 8.0;
    const STAND: f64 = 32.0;
    let mut right = 0.0;
    let on_desktop: Vec<Rect> = monitors
        .iter()
        .map(|m| {
            let ((x, y), (w, h)) = m.desk.map_or(((right, 0.0), USUAL), |d| {
                ((f64::from(d.at.0), f64::from(d.at.1)), d.extent)
            });
            right = f64::max(right, x + f64::from(w));
            Rect {
                x,
                y,
                w: f64::from(w),
                h: f64::from(h),
            }
        })
        .collect();
    let all = around(&on_desktop);
    let stacked = on_desktop.iter().any(|a| on_desktop.iter().any(|b| is_over(*a, *b)));
    let most = f64::from(if stacked { TALL } else { DESK.1 }) - STAND;
    let scale = (f64::from(DESK.0) / all.w).min(most / all.h);
    let left = (f64::from(DESK.0) - all.w * scale) / 2.0;
    let places = on_desktop
        .iter()
        .map(|r| Rect {
            x: left + (r.x - all.x) * scale + EDGE,
            y: (r.y - all.y) * scale + EDGE,
            w: r.w * scale - 2.0 * EDGE,
            h: r.h * scale - 2.0 * EDGE,
        })
        .collect();
    (places, all.h * scale + STAND)
}

/// The smallest rectangle around all of them.
fn around(rects: &[Rect]) -> Rect {
    rects
        .iter()
        .copied()
        .reduce(|a, b| {
            let (x, y) = (a.x.min(b.x), a.y.min(b.y));
            Rect {
                x,
                y,
                w: (a.x + a.w).max(b.x + b.w) - x,
                h: (a.y + a.h).max(b.y + b.h) - y,
            }
        })
        .unwrap_or(Rect {
            x: 0.0,
            y: 0.0,
            w: 1.0,
            h: 1.0,
        })
}

/// Whether `b` stands below `a`, so that `a` has no stand of its own.
fn is_over(a: Rect, b: Rect) -> bool {
    a.y + a.h <= b.y && a.x < b.x + b.w && b.x < a.x + a.w
}

/// Dawn over a globe with its meridians, filling `r`.
fn dawn(out: &mut String, r: Rect, id: &str) {
    let Rect { x, y, w, h } = r;
    let (cx, horizon) = (x + w / 2.0, y + h * 0.60);
    let radius = w * 0.62;
    let cy = horizon + radius;
    let _ = write!(
        out,
        r##"<defs>
<linearGradient id="sky{id}" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#141a52"/><stop offset=".3" stop-color="#5a35c9"/><stop offset=".52" stop-color="#e8467c"/><stop offset=".68" stop-color="#ff8a3d"/><stop offset="1" stop-color="#ffd166"/></linearGradient>
<radialGradient id="sun{id}" gradientUnits="userSpaceOnUse" cx="{cx}" cy="{horizon}" r="{sun}"><stop offset="0" stop-color="#fff6d8"/><stop offset=".18" stop-color="#ffd98a" stop-opacity=".85"/><stop offset="1" stop-color="#ff8a3d" stop-opacity="0"/></radialGradient>
<radialGradient id="sea{id}" gradientUnits="userSpaceOnUse" cx="{left}" cy="{y}" r="{wash}"><stop offset="0" stop-color="#12d6c5" stop-opacity=".75"/><stop offset="1" stop-color="#12d6c5" stop-opacity="0"/></radialGradient>
<radialGradient id="dusk{id}" gradientUnits="userSpaceOnUse" cx="{right}" cy="{y}" r="{wash}"><stop offset="0" stop-color="#2f7bff" stop-opacity=".8"/><stop offset="1" stop-color="#2f7bff" stop-opacity="0"/></radialGradient>
<linearGradient id="globe{id}" gradientUnits="userSpaceOnUse" x1="0" y1="{horizon}" x2="0" y2="{bottom}"><stop offset="0" stop-color="#4a2a86"/><stop offset=".35" stop-color="#1d2152"/><stop offset="1" stop-color="#0c1030"/></linearGradient>
</defs>
<rect x="{x}" y="{y}" width="{w}" height="{h}" fill="url(#sky{id})"/>
<rect x="{x}" y="{y}" width="{w}" height="{h}" fill="url(#sea{id})"/>
<rect x="{x}" y="{y}" width="{w}" height="{h}" fill="url(#dusk{id})"/>
<circle cx="{cx}" cy="{horizon}" r="{sun}" fill="url(#sun{id})"/>
<circle cx="{cx}" cy="{cy}" r="{radius}" fill="url(#globe{id})" stroke="#ffe2a8" stroke-width="1.6"/>"##,
        sun = h * 0.75,
        left = x + w * 0.04,
        right = x + w * 0.96,
        wash = w * 0.42,
        bottom = y + h,
    );
    for part in [0.12, 0.3, 0.52, 0.78] {
        let _ = write!(
            out,
            r##"<ellipse cx="{cx}" cy="{cy}" rx="{}" ry="{radius}" fill="none" stroke="#ffd9a0" stroke-opacity=".38" stroke-width=".9"/>"##,
            radius * part
        );
    }
    let _ = write!(
        out,
        r##"<path d="M{cx} {horizon}V{}" stroke="#fff3d6" stroke-width="1.6"/>"##,
        y + h
    );
    for (dx, dy, size) in [
        (0.12, 0.30, 0.8),
        (0.22, 0.14, 1.1),
        (0.34, 0.24, 0.7),
        (0.45, 0.10, 0.9),
        (0.60, 0.17, 1.2),
        (0.71, 0.28, 0.7),
        (0.82, 0.12, 0.9),
        (0.91, 0.33, 1.0),
    ] {
        let _ = write!(
            out,
            r##"<circle cx="{}" cy="{}" r="{size}" fill="#fff" fill-opacity=".8"/>"##,
            x + w * dx,
            y + h * dy
        );
    }
}

fn stand(out: &mut String, r: Rect, height: f64) {
    let (cx, foot) = (r.x + r.w / 2.0, height - 6.0);
    let neck = r.y + r.h;
    let (half, wide) = (r.w * 0.018 + 3.0, (r.w * 0.12).max(22.0));
    let _ = write!(
        out,
        r##"<ellipse cx="{cx}" cy="{foot}" rx="{}" ry="4" fill="#000" fill-opacity=".28"/>
<path d="M{} {neck}h{}l3 {drop}h-{}z" fill="url(#metal)"/>
<rect x="{}" y="{}" width="{}" height="5" rx="2.5" fill="#8d94a3"/>"##,
        wide * 1.25,
        cx - half,
        half * 2.0,
        half * 2.0 + 6.0,
        cx - wide,
        foot - 5.0,
        wide * 2.0,
        drop = foot - 4.0 - neck,
    );
}

/// The meter, hanging by its cable from the top edge.
fn meter(out: &mut String, r: Rect) {
    let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h * 0.5);
    let size = (r.h * 0.17).clamp(12.0, 22.0);
    let _ = write!(
        out,
        r##"<path d="M{cx} {cy}C{cx} {} {} {} {cx} {}" fill="none" stroke="#111318" stroke-width="3"/>
<path d="M{cx} {cy}C{cx} {} {} {} {cx} {}" fill="none" stroke="#5c6372" stroke-width="1.4"/>
<rect x="{}" y="{}" width="{w}" height="{w}" rx="{}" fill="#14161c" stroke="#fff" stroke-opacity=".75" stroke-width="1.5"/>
<circle cx="{cx}" cy="{cy}" r="{}" fill="none" stroke="#ffb020" stroke-width="1.8"/>"##,
        cy - size * 1.5,
        cx + 8.0,
        r.y + 10.0,
        r.y - 5.0,
        cy - size * 1.5,
        cx + 8.0,
        r.y + 10.0,
        r.y - 5.0,
        cx - size,
        cy - size,
        size * 0.5,
        size * 0.42,
        w = size * 2.0,
    );
}

fn badge(out: &mut String, r: Rect, badge: Badge) {
    let (cx, cy) = (r.x + r.w - 15.0, r.y + r.h - 15.0);
    let (fill, mark) = match badge {
        Badge::Good => ("#22a55b", "M-4 0.3l2.8 3 5.4-6"),
        Badge::Drifted => ("#e08a00", "M0 -4.5v5.2M0 3.9v.2"),
    };
    let _ = write!(
        out,
        r##"<g transform="translate({cx} {cy})"><circle r="9" fill="{fill}" stroke="#fff" stroke-width="1.5"/><path d="{mark}" fill="none" stroke="#fff" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></g>"##
    );
}

fn desk_svg(monitors: &[Monitor], together: bool) -> String {
    let (places, h) = arrange(monitors);
    let w = DESK.0;
    let mut out = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}"><defs><linearGradient id="metal" x1="0" y1="0" x2="1" y2="0"><stop offset="0" stop-color="#5d6472"/><stop offset=".5" stop-color="#a9b0bd"/><stop offset="1" stop-color="#5d6472"/></linearGradient>"##
    );
    for (i, r) in places.iter().enumerate() {
        let _ = write!(
            out,
            r##"<clipPath id="screen{i}"><rect x="{}" y="{}" width="{}" height="{}" rx="3"/></clipPath>"##,
            r.x, r.y, r.w, r.h
        );
    }
    out.push_str("</defs>");
    // Matched displays share one picture, which runs on from each to the next.
    let all = around(&places);
    for (i, (m, &r)) in monitors.iter().zip(&places).enumerate() {
        let _ = write!(out, r##"<g opacity="{}">"##, if m.faded { 0.28 } else { 1.0 });
        if !places.iter().any(|b| is_over(r, *b)) {
            stand(&mut out, r, h);
        }
        let _ = write!(
            out,
            r##"<rect x="{}" y="{}" width="{}" height="{}" rx="6" fill="#0b0c10" stroke="#fff" stroke-opacity=".3"/><g clip-path="url(#screen{i})">"##,
            r.x - 5.0,
            r.y - 5.0,
            r.w + 10.0,
            r.h + 10.0
        );
        match m.screen {
            Screen::Picture => dawn(&mut out, if together { all } else { r }, &i.to_string()),
            Screen::Patch([red, green, blue]) => {
                let _ = write!(
                    out,
                    r##"<rect x="{}" y="{}" width="{}" height="{}" fill="rgb({red},{green},{blue})"/>"##,
                    r.x, r.y, r.w, r.h
                );
            }
        }
        out.push_str("</g>");
        if m.meter {
            meter(&mut out, r);
        }
        if let Some(b) = m.badge {
            badge(&mut out, r, b);
        }
        out.push_str("</g>");
    }
    out.push_str("</svg>");
    out
}

/// The displays in a row. `together` runs one picture across all of them.
pub fn desk(monitors: &[Monitor], together: bool) -> Handle {
    Handle::from_memory(desk_svg(monitors, together).into_bytes())
}

pub fn goal(goal: Goal) -> Handle {
    let (w, h) = CARD;
    let body = match goal {
        Goal::Vivid => vivid(),
        Goal::Accurate => accurate(),
        Goal::Photo => PHOTO.into(),
        Goal::Print => PRINT.into(),
    };
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}">{body}</svg>"##
    );
    Handle::from_memory(svg.into_bytes())
}

/// Ribbons of pure color.
fn vivid() -> String {
    let mut out = String::from(r##"<rect width="148" height="84" fill="#12002e"/>"##);
    let colors = [
        "#ff1744", "#ff6d00", "#ffd600", "#00e676", "#00e5ff", "#2979ff", "#d500f9",
    ];
    for (i, color) in colors.iter().enumerate() {
        let y = 2.0 + i as f64 * 12.0;
        let _ = write!(
            out,
            r##"<path d="M-6 {}C36 {} 62 {} 88 {}S134 {} 156 {}" fill="none" stroke="{color}" stroke-width="13.5"/>"##,
            y + 14.0,
            y - 20.0,
            y + 34.0,
            y + 6.0,
            y - 14.0,
            y + 4.0
        );
    }
    out
}

/// A color checker.
fn accurate() -> String {
    let mut out = String::from(r##"<rect width="148" height="84" fill="#202226"/>"##);
    let colors = [
        "#735244", "#c29682", "#627a9d", "#576c43", "#8580b1", "#67bdaa", "#d67e2c", "#505ba6", "#c15a63", "#5e3c6c",
        "#9dbc40", "#e0a32e", "#383d96", "#469449", "#af363c", "#e7c71f", "#bb5695", "#0885a1", "#f3f3f2", "#c8c8c8",
        "#a0a0a0", "#7a7a79", "#555555", "#343434",
    ];
    for (i, color) in colors.iter().enumerate() {
        let (x, y) = (17 + i % 6 * 20, 5 + i / 6 * 19);
        let _ = write!(
            out,
            r##"<rect x="{x}" y="{y}" width="16" height="16" rx="2" fill="{color}"/>"##
        );
    }
    out
}

const PHOTO: &str = r##"<defs><linearGradient id="a" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#2f6fb5"/><stop offset=".6" stop-color="#9fc9e8"/><stop offset="1" stop-color="#fbe3c0"/></linearGradient></defs>
<rect width="148" height="84" fill="url(#a)"/><circle cx="106" cy="24" r="8" fill="#fff4d2"/>
<path d="M0 60L30 26 46 44 68 16 104 62z" fill="#6f86a8"/><path d="M68 16l10 13-7-2-5 6-6-5z" fill="#f4f8fc"/><path d="M30 26l6 7-5-1-6 4z" fill="#f4f8fc"/>
<path d="M60 64L102 34 148 66V84H60z" fill="#4c6a7d"/><path d="M0 58C30 50 52 66 84 62S130 60 148 66V84H0z" fill="#2f5d46"/>
<path d="M0 72C40 64 80 78 148 72V84H0z" fill="#1d4032"/>"##;

const PRINT: &str = r##"<rect width="148" height="84" fill="#b9aa94"/>
<g transform="rotate(-5 74 42)"><rect x="40" y="10" width="72" height="68" fill="#000" fill-opacity=".22"/><rect x="36" y="6" width="72" height="68" fill="#fffaf0"/>
<rect x="42" y="12" width="60" height="42" fill="#f0c28a"/><path d="M42 44l18-18 12 12 10-8 20 18v6H42z" fill="#8a5a44"/><circle cx="88" cy="22" r="5" fill="#fff0d0"/>
<circle cx="50" cy="64" r="4" fill="#00a3d7"/><circle cx="62" cy="64" r="4" fill="#d9308a"/><circle cx="74" cy="64" r="4" fill="#f7d417"/><circle cx="86" cy="64" r="4" fill="#25221f"/></g>"##;

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor(at: (i32, i32), extent: (u32, u32)) -> Monitor {
        Monitor {
            desk: Some(Desk {
                at,
                extent,
                size: (600, 340),
            }),
            screen: Screen::Picture,
            badge: None,
            meter: false,
            faded: false,
        }
    }

    #[test]
    fn displays_stand_where_the_desktop_has_them_without_touching() {
        let wide = monitor((0, 0), (4096, 1728));
        let unknown = Monitor { desk: None, ..wide };
        let sets = [
            vec![wide],
            vec![wide, monitor((4096, 288), (3440, 1440))],
            vec![monitor((0, 1440), (4096, 1728)), monitor((354, 0), (3440, 1440))],
            vec![
                monitor((-1080, 0), (1080, 1920)),
                monitor((0, 200), (2560, 1440)),
                monitor((2560, 0), (1080, 1920)),
            ],
            vec![wide, unknown],
        ];
        for set in sets {
            let (places, height) = arrange(&set);
            for (i, a) in places.iter().enumerate() {
                assert!(a.x > 0.0 && a.x + a.w < f64::from(DESK.0), "{a:?}");
                assert!(a.y > 0.0 && a.y + a.h < height - 20.0, "no room for a stand: {a:?}");
                for (j, b) in places.iter().enumerate().skip(i + 1) {
                    let apart = a.x + a.w < b.x - 10.0
                        || b.x + b.w < a.x - 10.0
                        || a.y + a.h < b.y - 10.0
                        || b.y + b.h < a.y - 10.0;
                    assert!(apart, "{a:?} touches {b:?}");
                    if let (Some(p), Some(q)) = (set[i].desk, set[j].desk) {
                        assert_eq!(p.at.0 < q.at.0, a.x < b.x);
                        assert_eq!(p.at.1 < q.at.1, a.y < b.y);
                    }
                }
            }
        }
    }

    #[test]
    fn only_a_display_with_nothing_below_it_has_a_stand() {
        let stands = |set: &[Monitor]| desk_svg(set, true).matches("url(#metal)").count();
        let below = monitor((0, 1440), (4096, 1728));
        assert_eq!(stands(&[below, monitor((354, 0), (3440, 1440))]), 1);
        assert_eq!(stands(&[below, monitor((4096, 1728), (3440, 1440))]), 2);
    }
}
