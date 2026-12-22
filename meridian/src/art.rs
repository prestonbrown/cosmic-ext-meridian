//! Drawings: the user's displays as they stand on the desk, and a picture for each goal.

use cosmic::theme;
use cosmic::widget::button;
use std::fmt::Write;
use std::sync::LazyLock;

use base64::prelude::{BASE64_STANDARD, Engine as _};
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
    let known = |m: &Monitor| {
        m.desk.map(|d| Rect {
            x: f64::from(d.at.0),
            y: f64::from(d.at.1),
            w: f64::from(d.extent.0),
            h: f64::from(d.extent.1),
        })
    };
    let mut right = monitors.iter().filter_map(known).map(|r| r.x + r.w).fold(0.0, f64::max);
    let mut on_desktop: Vec<Rect> = Vec::new();
    for m in monitors {
        // A display whose place is unknown, or that mirrors another one, goes to the right.
        let place = known(m).filter(|r| !on_desktop.iter().any(|o| covers(*o, *r)));
        let place = place.unwrap_or_else(|| {
            let (w, h) = m.desk.map_or(USUAL, |d| d.extent);
            let r = Rect {
                x: right,
                y: 0.0,
                w: f64::from(w),
                h: f64::from(h),
            };
            right += r.w;
            r
        });
        on_desktop.push(place);
    }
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

/// Whether they share more than a sliver.
fn covers(a: Rect, b: Rect) -> bool {
    let shared = |a0: f64, a1: f64, b0: f64, b1: f64| a1.min(b1) - a0.max(b0);
    shared(a.x, a.x + a.w, b.x, b.x + b.w) > a.w.min(b.w) * 0.1
        && shared(a.y, a.y + a.h, b.y, b.y + b.h) > a.h.min(b.h) * 0.1
}

/// Whether `b` stands below `a`, so that `a` has no stand of its own.
fn is_over(a: Rect, b: Rect) -> bool {
    a.y + a.h <= b.y && a.x < b.x + b.w && b.x < a.x + a.w
}

/// A photo as SVG can hold it. `assets/README.md` says where each is from.
fn photo(jpeg: &[u8]) -> String {
    format!("data:image/jpeg;base64,{}", BASE64_STANDARD.encode(jpeg))
}

static WALLPAPER: LazyLock<String> = LazyLock::new(|| photo(include_bytes!("../assets/desk.jpg")));
static LORIKEET: LazyLock<String> = LazyLock::new(|| photo(include_bytes!("../assets/lorikeet.jpg")));
static LORIKEET_VIVID: LazyLock<String> = LazyLock::new(|| photo(include_bytes!("../assets/lorikeet-vivid.jpg")));

/// The desk's wallpaper by itself.
pub fn photo_alone() -> Handle {
    static PHOTO: LazyLock<Handle> = LazyLock::new(|| {
        let (w, h) = (1100.0, 683.0);
        let mut svg =
            format!(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}">"##);
        image(&mut svg, &WALLPAPER, Rect { x: 0.0, y: 0.0, w, h });
        svg.push_str("</svg>");
        Handle::from_memory(svg.into_bytes())
    });
    PHOTO.clone()
}

/// A photo filling `r`, cropped to its shape.
fn image(out: &mut String, photo: &str, r: Rect) {
    let Rect { x, y, w, h } = r;
    let _ = write!(
        out,
        r##"<image x="{x}" y="{y}" width="{w}" height="{h}" preserveAspectRatio="xMidYMid slice" href="{photo}"/>"##
    );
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
            Screen::Picture => image(&mut out, &WALLPAPER, if together { all } else { r }),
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

/// The displays as the desktop arranges them. `together` runs one picture across all of them.
pub fn desk(monitors: &[Monitor], together: bool) -> Handle {
    Handle::from_memory(desk_svg(monitors, together).into_bytes())
}

/// A picture card's frame: a ring when `chosen` or under the pointer, and a second one
/// around it when it has the keyboard, so that shows on the chosen card too.
pub fn card_style(chosen: bool) -> theme::Button {
    let frame = move |theme: &cosmic::Theme, focused: bool, ringed: bool| {
        let cosmic = theme.cosmic();
        let accent = cosmic.accent.base.into();
        let mut style = button::Style::new();
        style.border_radius = cosmic.corner_radii.radius_s.into();
        style.icon_color = Some(accent);
        if chosen || focused || ringed {
            (style.border_width, style.border_color) = (2.0, accent);
        }
        if focused {
            (style.outline_width, style.outline_color) = (1.0, accent);
        }
        style
    };
    theme::Button::Custom {
        active: Box::new(move |focused, theme| frame(theme, focused, false)),
        disabled: Box::new(move |theme| frame(theme, false, false)),
        hovered: Box::new(move |focused, theme| frame(theme, focused, true)),
        pressed: Box::new(move |focused, theme| frame(theme, focused, true)),
    }
}

/// The same photo, as each goal treats it.
pub fn goal(goal: Goal) -> Handle {
    static CARDS: LazyLock<[Handle; 4]> = LazyLock::new(|| {
        Goal::ALL.map(|goal| {
            let (w, h) = CARD;
            let mut svg =
                format!(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}">"##);
            match goal {
                Goal::Vivid => image(&mut svg, &LORIKEET_VIVID, WHOLE_CARD),
                Goal::Accurate => accurate(&mut svg),
                Goal::Photo => editor(&mut svg),
                Goal::Print => print(&mut svg),
            }
            svg.push_str("</svg>");
            Handle::from_memory(svg.into_bytes())
        })
    });
    let at = Goal::ALL.iter().position(|g| *g == goal).unwrap_or(0);
    CARDS[at].clone()
}

const WHOLE_CARD: Rect = Rect {
    x: 0.0,
    y: 0.0,
    w: CARD.0 as f64,
    h: CARD.1 as f64,
};

/// The photo as it is, with a strip of reference colors.
fn accurate(out: &mut String) {
    const REFERENCE: [&str; 8] = [
        "#af363c", "#d67e2c", "#e7c71f", "#469449", "#0885a1", "#383d96", "#bb5695", "#f3f3f2",
    ];
    image(out, &LORIKEET, WHOLE_CARD);
    out.push_str(r##"<rect x="9" y="66" width="130" height="13" rx="3" fill="#16171a" fill-opacity=".88"/>"##);
    for (i, color) in REFERENCE.iter().enumerate() {
        let _ = write!(
            out,
            r##"<rect x="{}" y="68.5" width="13" height="8" rx="1.2" fill="{color}"/>"##,
            12 + i * 16
        );
    }
}

/// The photo open in an editor: crop frame, histogram and sliders.
fn editor(out: &mut String) {
    out.push_str(r##"<rect width="148" height="84" fill="#1a1b1e"/>"##);
    image(
        out,
        &LORIKEET,
        Rect {
            x: 6.0,
            y: 10.0,
            w: 94.0,
            h: 64.0,
        },
    );
    out.push_str(
        r##"<g fill="none" stroke="#fff"><path d="M37.3 10v64M68.6 10v64M6 31.3h94M6 52.6h94" stroke-opacity=".35" stroke-width=".6"/><path d="M5 20V9h11M90 9h11v11M101 64v11H90M16 75H5V64" stroke-width="2"/></g>
<rect x="106" y="10" width="37" height="26" rx="2" fill="#0d0e10"/>
<g fill-opacity=".75"><path d="M107 35c5-1 7-17 12-16s6 12 10 12 8-6 13-1v5z" fill="#3b82f6"/><path d="M107 35c6 0 10-6 14-15s8 8 11 11 7 2 10 3v1z" fill="#22c55e"/><path d="M107 35c9 0 13-4 18-8s7-11 11-9 4 12 6 15v2z" fill="#ef4444"/></g>
<g stroke-linecap="round" stroke-width="1.6"><path d="M108 46h33M108 56h33M108 66h33" stroke="#4a4d55"/><path d="M108 46h20M108 56h11M108 66h26" stroke="#ffb020"/></g>
<g fill="#fff"><circle cx="128" cy="46" r="2.8"/><circle cx="119" cy="56" r="2.8"/><circle cx="134" cy="66" r="2.8"/></g>"##,
    );
}

/// The photo as a print under a warm lamp.
fn print(out: &mut String) {
    out.push_str(
        r##"<defs><radialGradient id="lamp" cx=".42" cy=".3" r=".9"><stop offset="0" stop-color="#d9c3a0"/><stop offset=".6" stop-color="#a58a68"/><stop offset="1" stop-color="#5f4c39"/></radialGradient></defs>
<rect width="148" height="84" fill="url(#lamp)"/><g transform="rotate(-4 74 42)">
<rect x="27" y="10" width="100" height="70" rx="1" fill="#2a1d10" fill-opacity=".18"/><rect x="25.5" y="8.5" width="100" height="70" rx="1" fill="#2a1d10" fill-opacity=".22"/><rect x="23" y="6" width="100" height="70" fill="#fdf6e8"/>"##,
    );
    image(
        out,
        &LORIKEET,
        Rect {
            x: 29.0,
            y: 12.0,
            w: 88.0,
            h: 52.0,
        },
    );
    // Ink on paper is warmer and has less contrast than a screen.
    out.push_str(r##"<rect x="29" y="12" width="88" height="52" fill="#f3d9a8" fill-opacity=".2"/></g>"##);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor(at: (i32, i32), extent: (u32, u32)) -> Monitor {
        Monitor {
            desk: Some(Desk { at, extent, size: None }),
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
            vec![unknown, wide, unknown],
            vec![wide, wide],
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
                        assert!(p.at.0 >= q.at.0 || a.x < b.x, "{a:?} {b:?}");
                        assert!(p.at.1 >= q.at.1 || a.y < b.y, "{a:?} {b:?}");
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
