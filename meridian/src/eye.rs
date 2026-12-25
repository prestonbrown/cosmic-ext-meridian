//! Matching displays by eye: the same thing fills both, and a small card on one moves it.

use cosmic::app::Task;
use cosmic::cctk::wayland_client::protocol::wl_output::WlOutput;
use cosmic::iced::alignment::{Horizontal, Vertical};
use cosmic::iced::platform_specific::shell::commands::layer_surface::{
    Anchor, KeyboardInteractivity, Layer, destroy_layer_surface, get_layer_surface,
};
use cosmic::iced::runtime::platform_specific::wayland::layer_surface::{IcedOutput, SctkLayerSurfaceSettings};
use cosmic::iced::{Alignment, Background, Border, Color, ContentFit, Length, window};
use cosmic::{Element, theme, widget};
use meridian_core::eye::{Look, REACH};
use meridian_hw::eye::{Command, Event, Setting};
use meridian_hw::patch::Desk;
use meridian_hw::session::DisplayPlan;

use crate::job::Job;
use crate::{Message, art, centered_text};

/// What fills both displays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Show {
    White,
    Gray,
    Photo,
}

#[derive(Debug, Clone)]
pub enum Press {
    Show(Show),
    Move(Setting),
    /// Moves the brightness of the display that looks right, and the other one with it.
    Both(u16),
    Reset,
    Next,
    Keep,
    Undo,
}

pub struct Compare {
    pub job: Job<Event, Command>,
    /// The display that looks right.
    beside: DisplayPlan,
    /// The displays to move, in turn.
    moving: Vec<DisplayPlan>,
    /// The one being moved and where it began, once it is ready.
    ready: Option<(usize, Setting)>,
    setting: Setting,
    /// How far the moved display's brightness is above that of the one that looks right.
    /// Kept apart from the setting, which stops at the ends of the control.
    above: i32,
    show: Show,
    /// The color can be moved too, not only the brightness.
    color: bool,
    /// The surfaces covering the display that looks right and the one being moved.
    covers: [Option<(window::Id, WlOutput)>; 2],
    /// What is happening since the user was done.
    pub ending: Option<&'static str>,
    /// What the match warns about, shown beside its controls.
    pub note: Option<String>,
}

impl Compare {
    pub fn new(job: Job<Event, Command>, beside: DisplayPlan, moving: Vec<DisplayPlan>) -> Self {
        Self {
            job,
            beside,
            moving,
            ready: None,
            setting: Setting {
                look: Look::default(),
                brightness: 0,
                beside: None,
            },
            above: 0,
            show: Show::White,
            color: true,
            covers: [None, None],
            ending: None,
            note: None,
        }
    }

    pub fn is_ready(&self) -> bool {
        self.ready.is_some() && self.ending.is_none()
    }

    /// Covers both displays once the next one can be moved, or neither when one cannot be
    /// covered. `output` finds one by connector.
    pub fn follow(&mut self, output: impl Fn(&str) -> Option<WlOutput>) -> Task<Message> {
        let mut tasks = Vec::new();
        for event in self.job.events() {
            let (display, start, color) = match event {
                Event::Ready { display, start, color } => (display, start, color),
                Event::Notice(text) => {
                    eprintln!("[{}] meridian: {text}", meridian_hw::session::now());
                    self.note = Some(text);
                    continue;
                }
            };
            if self.ending.is_some() {
                break;
            }
            self.ready = Some((display, start));
            (self.setting, self.color, self.above) = (start, color, above(start));
            let find = |plan: &DisplayPlan| output(&plan.connector);
            let found = find(&self.beside).zip(self.moving.get(display).and_then(find));
            let Some((beside, moving)) = found else {
                tasks.push(self.uncover());
                continue;
            };
            for (cover, output) in self.covers.iter_mut().zip([beside, moving]) {
                if cover.is_none() {
                    let id = window::Id::unique();
                    tasks.push(get_layer_surface(over(id, output.clone())));
                    *cover = Some((id, output));
                }
            }
        }
        Task::batch(tasks)
    }

    /// Uncovers both displays when one of them is gone. The window has the controls too.
    pub fn lost(&mut self, output: &WlOutput) -> Task<Message> {
        if self.covers.iter().flatten().any(|(_, o)| o == output) {
            self.uncover()
        } else {
            Task::none()
        }
    }

    /// Stops and puts the settings back.
    pub fn cancel(&mut self) -> Task<Message> {
        self.job.cancel();
        self.end("Putting your settings back")
    }

    fn end(&mut self, what: &'static str) -> Task<Message> {
        self.ending = Some(what);
        self.uncover()
    }

    pub fn press(&mut self, press: Press) -> Task<Message> {
        let Some((_, start)) = self.ready.filter(|_| self.ending.is_none()) else {
            return Task::none();
        };
        match press {
            Press::Show(show) => self.show = show,
            Press::Move(setting) => {
                if setting.brightness != self.setting.brightness {
                    self.above = above(setting);
                }
                self.set(setting);
            }
            Press::Both(brightness) => {
                if self.setting.beside.is_some() {
                    self.set(Setting {
                        brightness: (i32::from(brightness) + self.above).clamp(0, 100) as u16,
                        beside: Some(brightness),
                        ..self.setting
                    });
                }
            }
            Press::Reset => {
                self.above = above(start);
                self.set(start);
            }
            Press::Next => {
                self.job.send(Command::Next);
                self.ready = None;
                return uncover(self.covers[1].take());
            }
            Press::Keep => {
                self.job.send(Command::Keep);
                return self.end("Saving the match");
            }
            Press::Undo => {
                self.job.send(Command::Undo);
                return self.end("Putting your settings back");
            }
        }
        Task::none()
    }

    fn set(&mut self, setting: Setting) {
        self.setting = setting;
        self.job.send(Command::Set(setting));
    }

    pub fn uncover(&mut self) -> Task<Message> {
        Task::batch(self.covers.iter_mut().map(|c| uncover(c.take())))
    }

    /// The whole of a covered display.
    pub fn cover(&self, id: window::Id) -> Element<'_, Message> {
        let (beside, moving) = (self.beside.desk, self.ready.and_then(|(i, _)| self.moving[i].desk));
        let (card, (x, y)) = if self.covers[1].as_ref().is_some_and(|(cover, _)| *cover == id) {
            let controls = widget::column::with_children([Some(self.controls()), self.buttons()].into_iter().flatten());
            let controls = controls.spacing(14).width(Length::Fixed(480.0));
            (Element::from(controls), away(moving, beside))
        } else {
            let this = widget::row::with_children(vec![
                widget::text::body("This one looks right. Match the other one to it.").into(),
                widget::button::standard("Undo").on_press(Message::Cancel).into(),
            ]);
            let this = this.spacing(16).align_y(Alignment::Center);
            (this.into(), away(beside, moving))
        };
        let card = widget::container(card).padding(20).class(theme::Container::custom(|_| {
            let light = Color::from_rgb8(0xf2, 0xf2, 0xf2);
            widget::container::Style {
                text_color: Some(light),
                icon_color: Some(light),
                background: Some(Background::Color(Color::from_rgb8(0x1c, 0x1c, 0x1e))),
                border: Border {
                    radius: 12.0.into(),
                    ..Border::default()
                },
                ..widget::container::Style::default()
            }
        }));
        let card = widget::container(card)
            .padding(32)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(x)
            .align_y(y);
        let level = match self.show {
            Show::White => 1.0,
            Show::Gray => 0.5,
            Show::Photo => {
                let photo = widget::svg(art::photo_alone())
                    .content_fit(ContentFit::Cover)
                    .width(Length::Fill)
                    .height(Length::Fill);
                return cosmic::iced::widget::stack![photo, card].into();
            }
        };
        card.class(theme::Container::custom(move |_| widget::container::Style {
            background: Some(Background::Color(Color::from_rgb(level, level, level))),
            ..widget::container::Style::default()
        }))
        .into()
    }

    /// What the match is adjusted with, without the buttons that end the step.
    fn controls(&self) -> Element<'_, Message> {
        if !self.is_ready() {
            return widget::text::body("Getting the display ready…").into();
        }
        let press = |p: Press| Message::Eye(p);
        let now = self.setting;
        let shows = [(Show::White, "White"), (Show::Gray, "Gray"), (Show::Photo, "Photo")].map(
            |(show, name)| -> Element<'_, Message> {
                let button = if show == self.show {
                    widget::button::suggested(name)
                } else {
                    widget::button::standard(name)
                };
                button.on_press(press(Press::Show(show))).into()
            },
        );
        let warmth = move |warmth| {
            press(Press::Move(Setting {
                look: Look { warmth, ..now.look },
                ..now
            }))
        };
        let green = move |green| {
            press(Press::Move(Setting {
                look: Look { green, ..now.look },
                ..now
            }))
        };
        let brightness = move |brightness| press(Press::Move(Setting { brightness, ..now }));
        let mut card: Vec<Element<'_, Message>> = vec![
            widget::text::title4(format!("Make this look like the {}", self.beside.sized_name())).into(),
            widget::row::with_children(Vec::from(shows)).spacing(8).into(),
        ];
        card.extend(self.note.as_deref().map(|note| widget::warning(note).into()));
        if self.color {
            let warmth = widget::slider(-REACH..=REACH, now.look.warmth, warmth);
            let green = widget::slider(-REACH..=REACH, now.look.green, green);
            card.push(row("Cooler", "Warmer", warmth.into()));
            card.push(row("Pinker", "Greener", green.into()));
        }
        let brightness = widget::slider(0..=100, now.brightness, brightness);
        card.push(row("Dimmer", "Brighter", brightness.into()));
        if let Some(beside) = now.beside {
            let both = widget::slider(0..=100, beside, move |b| press(Press::Both(b)));
            card.push(widget::text::heading("Both displays").into());
            card.push(row("Dimmer", "Brighter", both.into()));
        }
        card.push(
            widget::text::caption(if self.color {
                "Look back and forth. Get the white right first, then check the photo."
            } else {
                "This display is in its sRGB mode, which fixes its color. To match color, undo and choose this one as the one that looks right."
            })
            .into(),
        );
        widget::column::with_children(card)
            .spacing(14)
            .width(Length::Fixed(480.0))
            .into()
    }

    /// The buttons that start over or end the step, once there is something to end.
    pub fn buttons(&self) -> Option<Element<'_, Message>> {
        let (at, start) = self.ready?;
        let press = |p: Press| Message::Eye(p);
        let mut buttons: Vec<Element<'_, Message>> = vec![
            widget::button::text("Start over")
                .on_press_maybe((self.setting != start).then(|| press(Press::Reset)))
                .into(),
            widget::space::horizontal().into(),
            widget::button::standard("Undo").on_press(press(Press::Undo)).into(),
        ];
        buttons.push(if at + 1 < self.moving.len() {
            let next = widget::button::suggested("Next display");
            next.on_press(press(Press::Next)).into()
        } else {
            let keep = widget::button::suggested("They match. Keep");
            keep.on_press(press(Press::Keep)).into()
        });
        let row = widget::row::with_children(buttons)
            .spacing(8)
            .align_y(Alignment::Center);
        Some(row.into())
    }

    /// The same controls in the window, for when the displays cannot be covered.
    pub fn page(&self) -> Vec<Element<'_, Message>> {
        let mut page = vec![self.controls()];
        if self.is_ready() && self.covers[1].is_none() {
            page.push(centered_text(
                "Open the same white page or photo on both displays to compare them.",
            ));
        }
        page
    }
}

fn row<'a>(less: &'a str, more: &'a str, slider: Element<'a, Message>) -> Element<'a, Message> {
    widget::row::with_children(vec![
        widget::text::body(less).width(64).into(),
        slider,
        widget::text::body(more).width(64).into(),
    ])
    .spacing(12)
    .align_y(Alignment::Center)
    .into()
}

fn above(setting: Setting) -> i32 {
    i32::from(setting.brightness) - i32::from(setting.beside.unwrap_or_default())
}

fn uncover(cover: Option<(window::Id, WlOutput)>) -> Task<Message> {
    cover.map_or_else(Task::none, |(id, _)| destroy_layer_surface(id))
}

fn over(id: window::Id, output: WlOutput) -> SctkLayerSurfaceSettings {
    SctkLayerSurfaceSettings {
        id,
        layer: Layer::Overlay,
        keyboard_interactivity: KeyboardInteractivity::OnDemand,
        anchor: Anchor::all(),
        output: IcedOutput::Output(output),
        namespace: "meridian-compare".into(),
        size: Some((None, None)),
        exclusive_zone: -1,
        size_limits: cosmic::iced::Limits::NONE,
        ..SctkLayerSurfaceSettings::default()
    }
}

/// Where a card goes so that the edge next to the other display stays clear.
fn away(this: Option<Desk>, other: Option<Desk>) -> (Horizontal, Vertical) {
    let (Some(this), Some(other)) = (this, other) else {
        return (Horizontal::Center, Vertical::Center);
    };
    let height = |d: Desk| d.extent.1 as i32;
    if other.at.1 + height(other) <= this.at.1 {
        (Horizontal::Center, Vertical::Bottom)
    } else if this.at.1 + height(this) <= other.at.1 {
        (Horizontal::Center, Vertical::Top)
    } else if other.at.0 < this.at.0 {
        (Horizontal::Right, Vertical::Center)
    } else {
        (Horizontal::Left, Vertical::Center)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_keeps_clear_of_the_edge_between_the_displays() {
        let desk = |x, y| {
            Some(Desk {
                at: (x, y),
                extent: (1000, 500),
                size: None,
            })
        };
        let here = desk(0, 0);
        let cases = [
            (desk(100, -500), (Horizontal::Center, Vertical::Bottom)),
            (desk(100, 500), (Horizontal::Center, Vertical::Top)),
            (desk(-1000, 100), (Horizontal::Right, Vertical::Center)),
            (desk(1000, -100), (Horizontal::Left, Vertical::Center)),
            (None, (Horizontal::Center, Vertical::Center)),
        ];
        for (other, expected) in cases {
            assert_eq!(away(here, other), expected, "{other:?}");
        }
    }

    #[test]
    fn nothing_moves_a_display_after_the_user_is_done() {
        let root = std::env::temp_dir().join(format!("meridian-compare-{}", std::process::id()));
        let mut moving = crate::job::find_displays(true);
        let beside = moving.remove(1);
        let plan = meridian_hw::eye::Plan {
            displays: moving.clone(),
            beside: beside.clone(),
            dirs: meridian_hw::session::Dirs {
                data: root.join("data"),
                profiles: root.join("icc"),
                recovery: root.join("restore"),
            },
        };
        let mut compare = Compare::new(Job::by_eye(plan, true), beside, moving.clone());
        while !compare.is_ready() {
            assert!(compare.job.result().is_none(), "ended before it was ready");
            drop(compare.follow(|_| None));
        }
        let at = |brightness| Setting {
            look: Look::default(),
            brightness,
            beside: compare.setting.beside,
        };
        // Past the end of the control and back again, the difference is as the user left it.
        let moves = [Press::Move(at(61)), Press::Both(60)];
        for press in moves {
            drop(compare.press(press));
        }
        let before = compare.setting.brightness;
        for press in [Press::Both(100), Press::Both(0), Press::Both(60)] {
            drop(compare.press(press));
        }
        assert_eq!(compare.setting.brightness, before);
        let at = |brightness| Setting {
            brightness,
            ..compare.setting
        };
        for press in [Press::Move(at(21)), Press::Keep, Press::Move(at(90)), Press::Undo] {
            drop(compare.press(press));
        }
        assert!(!compare.is_ready());
        let result = loop {
            if let Some(result) = compare.job.result() {
                break result;
            }
        };
        assert_eq!(result.unwrap(), meridian_hw::session::Ending::Kept);
        let kept = meridian_hw::store::by_eye(&root.join("data"), &moving[0].key).unwrap();
        assert_eq!(kept.brightness, 21);
        let _ = std::fs::remove_dir_all(root);
    }
}
