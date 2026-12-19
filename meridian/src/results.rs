//! The results page: how the displays came out, in pictures and plain words.

use cosmic::iced::{Alignment, Color, Length};
use cosmic::widget::image::Handle;
use cosmic::widget::{self, settings as ui};
use cosmic::{Element, theme};
use meridian_core::goal::Gamut;
use meridian_hw::session::Command;
use meridian_hw::store::{Kind, Record};

use crate::picture::{self, Line};
use crate::{Message, words};

/// Measurements to look at, each with its display's name.
pub struct Results {
    title: &'static str,
    shown: Vec<(String, Record)>,
    /// What every display shown can do, in one diagram.
    ranges: Option<Handle>,
    /// They were just made, and the user is to keep or undo them.
    pub undecided: bool,
    /// A sample of each display's line, then of sRGB's.
    legends: Vec<Handle>,
}

impl Results {
    pub fn new(title: &'static str, shown: Vec<(String, Record)>, undecided: bool) -> Self {
        let triangles: Vec<_> = shown
            .iter()
            .enumerate()
            .filter_map(|(i, (_, r))| Some((Line::Display(i), picture::range_of(r)?)))
            .collect();
        Self {
            title,
            ranges: (!triangles.is_empty()).then(|| picture::ranges(&triangles)),
            legends: (0..shown.len())
                .map(Line::Display)
                .chain([Line::Srgb])
                .map(picture::legend)
                .collect(),
            shown,
            undecided,
        }
    }
}

pub fn view(results: &Results, expert: bool) -> Element<'_, Message> {
    let buttons: Vec<Element<'_, Message>> = if results.undecided {
        vec![
            widget::button::standard("Undo")
                .on_press(Message::Command(Command::Undo))
                .into(),
            widget::button::suggested("Keep")
                .on_press(Message::Command(Command::Keep))
                .into(),
        ]
    } else {
        vec![widget::button::suggested("Done").on_press(Message::Dismiss).into()]
    };
    let head = widget::row::with_children(vec![
        widget::text::title3(results.title).width(Length::Fill).into(),
        widget::row::with_children(buttons).spacing(8).into(),
    ])
    .align_y(Alignment::Center);
    let mut page: Vec<Element<'_, Message>> = vec![head.into()];
    if let [(_, a), (_, b)] = results.shown.as_slice()
        && !a.matched_with.is_empty()
    {
        let side_by_side = ui::item::builder("Side by side").description(words::match_words(a, b));
        page.push(ui::section().add(side_by_side.control(widget::Space::new())).into());
    }
    if let Some(ranges) = &results.ranges {
        page.push(range_section(ranges, results));
    }
    let shown = results.shown.iter();
    page.extend(shown.map(|(name, r)| display_section(name, r, results.undecided, expert)));
    ui::view_column(page).spacing(theme::spacing().space_m).into()
}

/// One display's white, brightness and checked colors.
fn display_section<'a>(name: &'a str, r: &'a Record, undecided: bool, expert: bool) -> Element<'a, Message> {
    let look = |label: &'static str, white| {
        widget::column::with_children(vec![
            widget::text::caption(label).into(),
            swatch(words::swatch(white, &r.target)),
            widget::text::caption(words::white_words(white, &r.target)).into(),
        ])
        .spacing(4)
        .align_x(Alignment::Center)
        .into()
    };
    let mut whites: Vec<Element<'_, Message>> = Vec::new();
    if let Some(before) = r.before {
        whites.push(look("White before", before));
    }
    let after = if r.kind == Kind::Check {
        "White now"
    } else {
        "White after"
    };
    whites.push(look(after, r.white));
    let mut section = ui::section()
        .title(name)
        .add(widget::container(widget::row::with_children(whites).spacing(32)).center_x(Length::Fill));
    if undecided && !r.white_on_target() {
        let why = if r.target.gamut == Gamut::Srgb {
            "The monitor's sRGB mode sets its own white, so it stays slightly off"
        } else {
            "White is as close as this monitor gets"
        };
        section = section.add(widget::text::body(why));
    }
    let level = format!("{:.0} cd/m², aimed for {:.0}", r.white.y, r.target.luminance);
    section = section.add(ui::item("Brightness", widget::text::body(level)));
    let accuracy = if r.accuracy.is_good() {
        "Colors are accurate in apps that use the profile"
    } else {
        "Some colors are still visibly off"
    };
    let mut colors: Vec<Element<'_, Message>> = vec![widget::text::body(accuracy).into()];
    if !r.checked.is_empty() {
        let chips = r.checked.iter().map(|c| {
            let halves = words::chip(c.wanted, c.measured, r.white_point()).map(half_chip);
            let mut chip: Vec<Element<'_, Message>> = vec![widget::row::with_children(Vec::from(halves)).into()];
            if expert {
                chip.push(widget::text::caption(format!("{:.1}", c.delta_e)).into());
            }
            widget::column::with_children(chip).align_x(Alignment::Center).into()
        });
        colors.push(
            widget::flex_row(chips.collect())
                .row_spacing(8)
                .column_spacing(8)
                .into(),
        );
        colors.push(
            widget::text::caption(if expert {
                "Left half: color aimed for. Right half: color measured. Below: the difference (ΔE)."
            } else {
                "Left half: color aimed for. Right half: color measured. They should look like one."
            })
            .into(),
        );
    }
    section
        .add(widget::column::with_children(colors).spacing(10).width(Length::Fill))
        .into()
}

fn swatch<'a>(rgb: [f32; 3]) -> Element<'a, Message> {
    widget::container(widget::Space::new().width(72).height(44))
        .class(theme::Container::custom(move |_| widget::container::Style {
            background: Some(Color::from_rgb(rgb[0], rgb[1], rgb[2]).into()),
            border: cosmic::iced::Border {
                radius: 6.0.into(),
                ..Default::default()
            },
            ..Default::default()
        }))
        .into()
}

fn half_chip<'a>(rgb: [f32; 3]) -> Element<'a, Message> {
    widget::container(widget::Space::new().width(34).height(36))
        .class(theme::Container::custom(move |_| widget::container::Style {
            background: Some(Color::from_rgb(rgb[0], rgb[1], rgb[2]).into()),
            ..Default::default()
        }))
        .into()
}

/// The colors each display can show, against everything the eye sees.
fn range_section<'a>(ranges: &Handle, results: &'a Results) -> Element<'a, Message> {
    let key = |legend: &Handle, title: &'a str, detail: String| -> Element<'a, Message> {
        widget::row::with_children(vec![
            widget::image(legend.clone()).width(28).height(14).into(),
            widget::column::with_children(vec![
                widget::text::body(title).into(),
                widget::text::caption(detail).into(),
            ])
            .into(),
        ])
        .spacing(10)
        .into()
    };
    let mut keys: Vec<Element<'_, Message>> = Vec::new();
    for ((name, r), legend) in results.shown.iter().zip(&results.legends) {
        if let Some(range) = picture::range_of(r) {
            keys.push(key(legend, name, words::range_words(&range)));
        }
    }
    if let Some(legend) = results.legends.last() {
        keys.push(key(legend, "sRGB", "What most pictures and sites are made for".into()));
    }
    keys.push(
        widget::text::caption("The lit part is what your screen can show. The rest is what the eye can see.").into(),
    );
    let picture = widget::image(ranges.clone())
        .width(picture::WIDTH)
        .height(picture::HEIGHT);
    let row = widget::row::with_children(vec![
        picture.into(),
        widget::column::with_children(keys)
            .spacing(14)
            .width(Length::Fill)
            .into(),
    ])
    .spacing(20)
    .align_y(Alignment::Center);
    ui::section().title("Color range").add(row).into()
}
