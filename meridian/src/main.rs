//! Meridian's window: pick a goal, press Calibrate, keep or undo the result.

#[cfg(debug_assertions)]
mod demo;
mod job;
mod picture;
mod settings;
mod words;

use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cosmic::app::{Core, Task};
use cosmic::dialog::file_chooser;
use cosmic::iced::{Alignment, Color, Length, Size, Subscription};
use cosmic::widget::image::Handle;
use cosmic::widget::{self, settings as ui};
use cosmic::{ApplicationExt as _, Element, theme};
use meridian_core::goal::{Gamut, Goal};
use meridian_hw::monitor;
use meridian_hw::progress::Progress;
use meridian_hw::session::{Balance, Command, Dirs, DisplayPlan, Ending, Event, Plan, Step};
use meridian_hw::spotread::{self, MeterInfo};
use meridian_hw::store::{self, Kind, Record};

use job::Job;
use settings::{PATCH_COUNTS, Settings, WHITES};

const WARM_UP: Duration = Duration::from_secs(15 * 60);

fn main() -> cosmic::iced::Result {
    let flags = Flags {
        demo: std::env::args().any(|a| a == "--demo"),
    };
    let window = cosmic::app::Settings::default()
        .size(Size::new(660.0, 720.0))
        .size_limits(cosmic::iced::Limits::NONE.min_width(440.0).min_height(420.0));
    cosmic::app::run_single_instance::<App>(window, flags)
}

#[derive(Clone)]
struct Flags {
    /// Simulated displays and meter.
    demo: bool,
}

impl cosmic::app::CosmicFlags for Flags {
    type SubCommand = String;
    type Args = Vec<String>;
}

#[derive(Debug, Clone)]
enum Message {
    Displays(Vec<DisplayPlan>),
    Meter(Result<Option<MeterInfo>, String>),
    Goal(usize),
    Matching(bool),
    Expert,
    Help,
    White(usize),
    Luminance(i32),
    DefaultTarget,
    Thorough(usize),
    MeterType(usize, usize),
    Calibrate(Option<usize>),
    Check(usize),
    Results(usize),
    WarmedUp,
    Command(Command),
    Cancel,
    Tick,
    Recover,
    Recovered(Result<(), String>),
    KeepCurrent,
    ImportData,
    Imported(Option<Result<(), String>>),
    OpenFiles(usize),
    Dismiss,
}

enum Page {
    Home,
    WarmUp(Plan),
    Running {
        display: usize,
        step: Step,
        progress: Option<Progress>,
    },
    Results(Results),
    /// Waiting for the session to finish after an answer or a cancel.
    Ending(&'static str),
}

/// Measurements to look at, each with its display's name.
struct Results {
    title: &'static str,
    shown: Vec<(String, Record)>,
    /// What every display shown can do, in one diagram.
    ranges: Option<Handle>,
    /// They were just made, and the user is to keep or undo them.
    undecided: bool,
}

impl Results {
    fn new(title: &'static str, shown: Vec<(String, Record)>, undecided: bool) -> Self {
        let triangles: Vec<_> = shown
            .iter()
            .enumerate()
            .filter_map(|(i, (_, r))| Some((picture::line(i), picture::range_of(r)?)))
            .collect();
        Self {
            title,
            ranges: (!triangles.is_empty()).then(|| picture::ranges(&triangles)),
            shown,
            undecided,
        }
    }
}

struct Found {
    plan: DisplayPlan,
    history: Vec<Record>,
}

struct App {
    core: Core,
    demo: bool,
    dirs: Option<Dirs>,
    settings: Settings,
    settings_path: Option<PathBuf>,
    displays: Vec<Found>,
    looked: bool,
    meter: Option<MeterInfo>,
    meter_plugged: bool,
    meter_error: Option<String>,
    left_changed: Vec<DisplayPlan>,
    recovering: bool,
    recovery_failed: bool,
    /// The outputs in use when displays were last looked up.
    outputs: Vec<(String, Vec<u8>)>,
    /// When the meter was last asked for, and whether the answer is still to come.
    asked_for_meter: Option<(Instant, bool)>,
    started: Instant,
    expert: bool,
    help: bool,
    page: Page,
    job: Option<Job>,
    /// The displays of the running job, by the index its events use.
    working_on: Vec<DisplayPlan>,
    checking: bool,
    /// The user was asked to turn the controls of a monitor.
    by_hand: bool,
    notice: Option<String>,
    #[cfg(debug_assertions)]
    script: demo::Script,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn ask_for_meter() -> Task<Message> {
    cosmic::task::future(async {
        let found = tokio::task::spawn_blocking(spotread::connected_meter).await;
        Message::Meter(match found {
            Ok(Ok(meter)) => Ok(meter),
            Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => {
                Err("ArgyllCMS is not installed. Meridian needs it to measure.".into())
            }
            Ok(Err(e)) => Err(e.to_string()),
            Err(e) => Err(e.to_string()),
        })
    })
}

impl App {
    fn simulated_meter() -> MeterInfo {
        let kind = |letter: &str, name: &str| spotread::DisplayType {
            letter: letter.into(),
            name: name.into(),
        };
        MeterInfo {
            name: "Simulated meter".into(),
            display_types: vec![
                kind("l", "Generic Non-Refresh Display"),
                kind("e", "LCD, White LED Backlight"),
            ],
        }
    }

    fn look_for_displays(&self) -> Task<Message> {
        let demo = self.demo;
        cosmic::task::future(async move {
            let found = tokio::task::spawn_blocking(move || job::find_displays(demo)).await;
            Message::Displays(found.unwrap_or_default())
        })
    }

    fn reload_history(&mut self) {
        if let Some(dirs) = &self.dirs {
            for d in &mut self.displays {
                d.history = store::history(&dirs.data, &d.plan.key);
            }
        }
    }

    fn save_settings(&mut self) {
        if let Some(path) = &self.settings_path
            && let Err(e) = self.settings.save(path)
        {
            self.notice = Some(format!("Your choices could not be saved: {e}"));
        }
    }

    fn plan(&self, kind: Kind, only: Option<usize>) -> Option<Plan> {
        let displays: Vec<DisplayPlan> = self
            .displays
            .iter()
            .enumerate()
            .filter(|(i, _)| only.is_none_or(|o| o == *i))
            .map(|(_, d)| DisplayPlan {
                meter_type: self.meter_type(&d.plan.key),
                ..d.plan.clone()
            })
            .collect();
        Some(Plan {
            kind,
            goal: self.settings.goal,
            target: self.settings.target(),
            matching: self.settings.matching && displays.len() > 1,
            displays,
            patches: self.settings.patches(),
            dirs: self.dirs.clone()?,
        })
    }

    /// The chosen display type, or the meter's first when it does not know that one.
    fn meter_type(&self, display: &str) -> String {
        let chosen = self.settings.meter_type(display);
        let types = self.meter.as_ref().map_or(&[][..], |m| &m.display_types);
        match types.first() {
            Some(first) if !types.iter().any(|t| t.letter == chosen) => first.letter.clone(),
            _ => chosen.to_string(),
        }
    }

    /// Asks for the meter when one is plugged in, and again every few seconds until it answers.
    fn follow_meter(&mut self) -> Task<Message> {
        const RETRY: Duration = Duration::from_secs(5);
        let plugged = spotread::meter_plugged_in();
        if plugged != self.meter_plugged {
            self.meter_plugged = plugged;
            self.meter = None;
            self.asked_for_meter = None;
        }
        let due = match self.asked_for_meter {
            None => true,
            Some((at, waiting)) => !waiting && at.elapsed() > RETRY,
        };
        if !plugged || self.meter.is_some() || !due {
            return Task::none();
        }
        self.asked_for_meter = Some((Instant::now(), true));
        ask_for_meter()
    }

    fn warm_up_left(&self) -> Duration {
        WARM_UP.saturating_sub(self.started.elapsed())
    }

    fn start(&mut self, plan: Plan) {
        self.notice = None;
        self.checking = plan.kind == Kind::Check;
        self.by_hand = false;
        self.working_on = plan.displays.clone();
        self.job = Some(Job::start(plan, self.demo));
        self.page = Page::Running {
            display: 0,
            step: Step::Starting,
            progress: None,
        };
    }

    fn follow_job(&mut self) {
        let Some(job) = &mut self.job else { return };
        // The result first: every event a finished session sent is then already in the queue.
        let result = job.result();
        for event in job.events() {
            match event {
                Event::Step {
                    display,
                    step,
                    progress,
                } if !job.canceled() => {
                    self.by_hand |= matches!(step, Step::Guide(_));
                    self.page = Page::Running {
                        display,
                        step,
                        progress: Some(progress),
                    };
                }
                Event::Step { .. } => {}
                Event::Review(records) => {
                    let name = |i: usize| self.working_on.get(i).map_or(String::new(), |d| d.name.clone());
                    let shown: Vec<_> = records.into_iter().map(|(i, r)| (name(i), r)).collect();
                    let title = match (self.checking, shown.len()) {
                        (true, _) => "Check finished",
                        (false, 1) => "Your display is calibrated",
                        (false, _) => "Your displays are calibrated",
                    };
                    self.page = Page::Results(Results::new(title, shown, !self.checking));
                }
            }
        }
        let canceled = job.canceled();
        if canceled && result.is_none() {
            self.page = Page::Ending("Putting your settings back");
        }
        let Some(result) = result else { return };
        self.job = None;
        self.reload_history();
        match result {
            Ok(Ending::Canceled) if self.by_hand => {
                self.notice = Some("Stopped. What you changed on the monitor yourself may still be changed.".into());
            }
            Ok(Ending::Canceled) => self.notice = Some("Stopped. Your settings are as they were.".into()),
            // A check has nothing to keep or undo, so its result stays up.
            Ok(_) if self.checking => return,
            Ok(_) => {}
            Err(e) => self.notice = Some(format!("{e:#}")),
        }
        self.page = Page::Home;
        if let Some(dirs) = &self.dirs {
            let plans: Vec<DisplayPlan> = self.displays.iter().map(|d| d.plan.clone()).collect();
            self.left_changed = job::left_changed(&plans, dirs);
        }
    }
}

impl cosmic::Application for App {
    type Executor = cosmic::executor::Default;
    type Flags = Flags;
    type Message = Message;
    const APP_ID: &'static str = "io.github.prestonbrown.Meridian";

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(mut core: Core, flags: Flags) -> (Self, Task<Message>) {
        core.set_header_title("Meridian".into());
        let demo_root = std::env::temp_dir().join(format!("meridian-demo-{}", std::process::id()));
        let (dirs, settings_path) = if flags.demo {
            let dirs = Dirs {
                data: demo_root.join("data"),
                profiles: demo_root.join("icc"),
                recovery: demo_root.join("restore"),
            };
            (Some(dirs), Some(demo_root.join("settings.json")))
        } else {
            (Dirs::standard(), Settings::path())
        };
        #[cfg(debug_assertions)]
        if flags.demo {
            demo::leave_damaged_recovery(&demo_root.join("restore"));
        }
        let mut notice = dirs.is_none().then(|| "No home directory was found.".to_string());
        let settings = match settings_path.as_deref().map(Settings::load) {
            Some(Ok(s)) => s,
            Some(Err(e)) => {
                notice = Some(format!("Your saved choices could not be read: {e}"));
                Settings::default()
            }
            None => Settings::default(),
        };
        let mut app = App {
            core,
            demo: flags.demo,
            dirs,
            settings,
            settings_path,
            displays: Vec::new(),
            looked: false,
            meter: flags.demo.then(Self::simulated_meter),
            meter_plugged: flags.demo,
            meter_error: None,
            left_changed: Vec::new(),
            recovering: false,
            recovery_failed: false,
            outputs: monitor::connected(),
            asked_for_meter: None,
            started: Instant::now(),
            expert: false,
            help: false,
            page: Page::Home,
            job: None,
            working_on: Vec::new(),
            checking: false,
            by_hand: false,
            notice,
            #[cfg(debug_assertions)]
            script: demo::Script::from_env(),
        };
        let title = match app.core.main_window_id() {
            Some(id) => app.core_title(id),
            None => Task::none(),
        };
        let displays = app.look_for_displays();
        (app, Task::batch([title, displays]))
    }

    fn dbus_activation(&mut self, _: cosmic::dbus_activation::Message) -> Task<Message> {
        match self.core.main_window_id() {
            Some(id) => cosmic::iced::window::gain_focus(id),
            None => Task::none(),
        }
    }

    /// Returns only once a running session has put the monitors back.
    fn on_app_exit(&mut self) -> Option<Message> {
        self.job = None;
        None
    }

    fn on_escape(&mut self) -> Task<Message> {
        self.update(Message::Cancel)
    }

    fn subscription(&self) -> Subscription<Message> {
        let every = if self.job.is_some() { 100 } else { 1000 };
        cosmic::iced::time::every(Duration::from_millis(every)).map(|_| Message::Tick)
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Displays(found) => {
                self.looked = true;
                if let Some(dirs) = &self.dirs {
                    self.left_changed = job::left_changed(&found, dirs);
                }
                self.displays = found
                    .into_iter()
                    .map(|plan| Found {
                        plan,
                        history: Vec::new(),
                    })
                    .collect();
                self.reload_history();
            }
            Message::Meter(found) => {
                self.asked_for_meter = Some((Instant::now(), false));
                match found {
                    Ok(meter) => {
                        self.meter = meter;
                        self.meter_error = None;
                    }
                    Err(e) => self.meter_error = Some(e),
                }
            }
            Message::Goal(index) => {
                if let Some(goal) = Goal::ALL.get(index) {
                    self.settings.goal = *goal;
                    self.save_settings();
                }
            }
            Message::Matching(on) => {
                self.settings.matching = on;
                self.save_settings();
            }
            Message::Expert => self.expert = !self.expert,
            Message::Help => self.help = !self.help,
            Message::White(index) => {
                if let Some((_, white)) = WHITES.get(index) {
                    self.settings.change_target(|t| t.white = *white);
                    self.save_settings();
                }
            }
            Message::Luminance(value) => {
                self.settings.change_target(|t| t.luminance = f64::from(value));
                self.save_settings();
            }
            Message::DefaultTarget => {
                self.settings.use_default_target();
                self.save_settings();
            }
            Message::Thorough(index) => {
                self.settings.thorough = index == 1;
                self.save_settings();
            }
            Message::MeterType(display, index) => {
                let letter = self.meter.as_ref().and_then(|m| m.display_types.get(index));
                if let (Some(d), Some(t)) = (self.displays.get(display), letter) {
                    self.settings.set_meter_type(&d.plan.key, &t.letter);
                    self.save_settings();
                }
            }
            Message::Calibrate(only) => {
                if let Some(plan) = self.plan(Kind::Calibration, only) {
                    if self.warm_up_left().is_zero() {
                        self.start(plan);
                    } else {
                        self.page = Page::WarmUp(plan);
                    }
                }
            }
            Message::Check(index) => {
                if let Some(plan) = self.plan(Kind::Check, Some(index)) {
                    self.start(plan);
                }
            }
            Message::Results(index) => {
                if let Some(d) = self.displays.get(index)
                    && let Some(last) = d.history.last()
                {
                    let shown = vec![(d.plan.name.clone(), last.clone())];
                    self.page = Page::Results(Results::new("Last results", shown, false));
                }
            }
            Message::WarmedUp => {
                if let Page::WarmUp(plan) = std::mem::replace(&mut self.page, Page::Home) {
                    self.start(plan);
                }
            }
            Message::Command(command) => {
                if let Some(job) = &self.job {
                    job.send(command);
                }
                match command {
                    Command::Keep => self.page = Page::Ending("Installing the profile"),
                    Command::Undo => self.page = Page::Ending("Putting your settings back"),
                    Command::Continue => {}
                }
            }
            Message::Cancel => match (&self.job, &self.page) {
                (Some(job), _) => {
                    job.cancel();
                    self.page = Page::Ending("Putting your settings back");
                }
                (None, Page::WarmUp(_) | Page::Results(_)) => self.page = Page::Home,
                _ => {}
            },
            Message::Tick => {
                self.follow_job();
                #[cfg(debug_assertions)]
                if let Some(next) = self.script.next(
                    self.job.is_some(),
                    matches!(&self.page, Page::Results(r) if r.undecided),
                ) {
                    return self.update(next);
                }
                if self.demo || self.job.is_some() || self.recovering {
                    return Task::none();
                }
                let outputs = monitor::connected();
                if outputs != self.outputs {
                    self.outputs = outputs;
                    return self.look_for_displays();
                }
                return self.follow_meter();
            }
            Message::Recover => {
                self.recovering = true;
                let (displays, dirs) = (self.left_changed.clone(), self.dirs.clone());
                return cosmic::task::future(async move {
                    let done = tokio::task::spawn_blocking(move || match dirs {
                        Some(dirs) => job::recover(&displays, &dirs).map_err(|e| format!("{e:#}")),
                        None => Ok(()),
                    });
                    Message::Recovered(done.await.unwrap_or_else(|e| Err(e.to_string())))
                });
            }
            Message::KeepCurrent => {
                self.notice = None;
                if let Some(dirs) = &self.dirs
                    && let Err(e) = job::keep_current(&self.left_changed, dirs)
                {
                    self.notice = Some(format!("{e:#}"));
                }
                self.recovery_failed = false;
                return self.look_for_displays();
            }
            Message::Recovered(result) => {
                self.recovering = false;
                self.recovery_failed = result.is_err();
                self.notice = Some(match result {
                    Ok(()) => "Your monitor settings are back as they were.".into(),
                    Err(e) => format!("Not everything could be put back: {e}"),
                });
                return self.look_for_displays();
            }
            Message::ImportData => {
                return cosmic::task::future(async {
                    let dialog =
                        file_chooser::open::Dialog::new().title("Choose the installer that came with your Spyder");
                    let Ok(chosen) = dialog.open_file().await else {
                        return Message::Imported(None);
                    };
                    let Ok(path) = chosen.url().to_file_path() else {
                        return Message::Imported(None);
                    };
                    let done = tokio::task::spawn_blocking(move || spotread::import_maker_data(&path)).await;
                    Message::Imported(Some(done.unwrap_or_else(|e| Err(e.to_string()))))
                });
            }
            Message::Imported(None) => {}
            Message::Imported(Some(Ok(()))) => {
                self.notice = Some("Spyder data imported.".into());
                return ask_for_meter();
            }
            Message::Imported(Some(Err(e))) => self.notice = Some(format!("Nothing was imported: {e}")),
            Message::OpenFiles(index) => {
                if let (Some(dirs), Some(d)) = (&self.dirs, self.displays.get(index)) {
                    let opened = std::process::Command::new("xdg-open")
                        .arg(dirs.data.join(&d.plan.key))
                        .spawn();
                    if let Err(e) = opened {
                        self.notice = Some(format!("The folder could not be opened: {e}"));
                    }
                }
            }
            Message::Dismiss => {
                self.notice = None;
                if self.job.is_none() {
                    self.page = Page::Home;
                }
            }
        }
        Task::none()
    }

    fn view(&self) -> Element<'_, Message> {
        let page = match &self.page {
            Page::Home => self.home(),
            Page::WarmUp(_) => self.warm_up(),
            Page::Running {
                display,
                step,
                progress,
            } => self.running(*display, step, progress.as_ref()),
            Page::Results(results) => self.results(results),
            Page::Ending(what) => centered(vec![
                widget::progress_bar::indeterminate_circular().size(40.0).into(),
                widget::text::title3(format!("{what}…")).into(),
            ]),
        };
        let page = widget::column::with_children(vec![page])
            .max_width(720)
            .padding([0, 16, 24, 16]);
        widget::scrollable(widget::container(page).center_x(Length::Fill)).into()
    }
}

/// A single step: large, centered, nothing else on the page.
fn centered<'a>(children: Vec<Element<'a, Message>>) -> Element<'a, Message> {
    widget::container(
        widget::column::with_children(children)
            .spacing(20)
            .max_width(460)
            .align_x(Alignment::Center),
    )
    .padding([72, 0, 0, 0])
    .center_x(Length::Fill)
    .into()
}

fn centered_text<'a>(text: impl Into<std::borrow::Cow<'a, str>> + 'a) -> Element<'a, Message> {
    widget::text::body(text).align_x(Alignment::Center).into()
}

fn bar<'a>(done: f32) -> Element<'a, Message> {
    widget::progress_bar::determinate_linear(done.clamp(0.0, 1.0))
        .width(Length::Fill)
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

impl App {
    fn core_title(&mut self, id: cosmic::iced::window::Id) -> Task<Message> {
        self.set_window_title("Meridian".into(), id)
    }

    /// Why calibration cannot start, or `None` when it can.
    fn blocked(&self) -> Option<&str> {
        if let Some(e) = &self.meter_error {
            return Some(e);
        }
        if self.recovering {
            return Some("Putting your settings back…");
        }
        if self.looked && self.displays.is_empty() {
            return Some("No display was found.");
        }
        if !self.meter_plugged {
            return Some("Connect your colorimeter to begin.");
        }
        if self.meter.is_none() {
            return Some("Getting the meter ready…");
        }
        (!self.left_changed.is_empty()).then_some("Put your settings back first.")
    }

    fn home(&self) -> Element<'_, Message> {
        let mut page: Vec<Element<'_, Message>> = Vec::new();
        if !self.left_changed.is_empty() {
            let names: Vec<&str> = self.left_changed.iter().map(|d| d.name.as_str()).collect();
            let idle = !self.recovering;
            let mut buttons: Vec<Element<'_, Message>> = Vec::new();
            if self.recovery_failed {
                let keep = widget::button::standard("Keep current settings");
                buttons.push(keep.on_press_maybe(idle.then_some(Message::KeepCurrent)).into());
            }
            let back = widget::button::suggested("Put settings back");
            buttons.push(back.on_press_maybe(idle.then_some(Message::Recover)).into());
            page.push(
                ui::section()
                    .add(
                        ui::item::builder("Interrupted calibration")
                            .description(names.join(" and "))
                            .control(widget::row::with_children(buttons).spacing(8)),
                    )
                    .into(),
            );
        }
        if let Some(notice) = &self.notice {
            page.push(widget::warning(notice.as_str()).on_close(Message::Dismiss).into());
        }
        page.push(self.goal_section());
        page.push(self.displays_section());
        page.push(self.calibrate_row());
        let label = if self.expert {
            "Hide expert details"
        } else {
            "Expert details"
        };
        page.push(widget::button::text(label).on_press(Message::Expert).into());
        if self.expert {
            page.push(self.target_section());
            page.extend((0..self.displays.len()).map(|i| self.measured_section(i)));
        }
        ui::view_column(page).spacing(theme::spacing().space_m).into()
    }

    fn goal_section(&self) -> Element<'_, Message> {
        let s = &self.settings;
        let selected = Goal::ALL.iter().position(|g| *g == s.goal);
        let mut section = ui::section().add(
            ui::item::builder("What are you going for?")
                .description(words::goal_detail(s.goal))
                .control(widget::dropdown(words::GOALS.as_slice(), selected, Message::Goal)),
        );
        if self.displays.len() > 1 {
            let mut item = ui::item::builder("Make my displays match");
            if s.matching && s.goal == Goal::Vivid {
                item = item
                    .description("Brightness and white will match. The display with more color will stay more vivid.");
            }
            section = section.add(item.toggler(s.matching, Message::Matching));
        }
        section.into()
    }

    fn displays_section(&self) -> Element<'_, Message> {
        let mut section = ui::section().title("Displays");
        if !self.looked {
            return section.add(widget::text::body("Looking for displays…")).into();
        }
        let ready = self.blocked().is_none();
        let together = self.settings.matching && self.displays.len() > 1;
        for (i, d) in self.displays.iter().enumerate() {
            let (good, status) = words::status(&d.history, now());
            let mut buttons: Vec<Element<'_, Message>> = Vec::new();
            if good {
                buttons.push(
                    widget::icon::from_name("object-select-symbolic")
                        .size(16)
                        .symbolic(true)
                        .icon()
                        .into(),
                );
            }
            if d.history.iter().any(|r| r.kind == Kind::Calibration) {
                buttons.push(widget::button::text("Results").on_press(Message::Results(i)).into());
                let check = widget::button::standard("Check");
                buttons.push(check.on_press_maybe(ready.then_some(Message::Check(i))).into());
            }
            if !together && self.displays.len() > 1 {
                let calibrate = widget::button::suggested("Calibrate…");
                buttons.push(
                    calibrate
                        .on_press_maybe(ready.then_some(Message::Calibrate(Some(i))))
                        .into(),
                );
            }
            let controls = widget::row::with_children(buttons)
                .spacing(8)
                .align_y(Alignment::Center);
            section = section.add(
                ui::item::builder(d.plan.name.as_str())
                    .description(status)
                    .control(controls),
            );
        }
        let desktop = ui::item::builder("Colors on the whole desktop")
            .description("White and brightness apply everywhere. The color profile applies in apps that use one.");
        let help = widget::button::icon(widget::icon::from_name("dialog-information-symbolic")).on_press(Message::Help);
        section = section.add(desktop.control(help));
        if self.help {
            let lines = [
                "Apps that use profiles include GIMP, darktable and Krita.",
                "In those apps, choose the Meridian profile for each display.",
                "COSMIC does not apply profiles to other windows yet.",
            ];
            let lines: Vec<Element<'_, Message>> = lines
                .iter()
                .map(|l| widget::text::caption(format!("•  {l}")).into())
                .collect();
            section = section.add(widget::column::with_children(lines).spacing(4));
        }
        section.into()
    }

    fn calibrate_row(&self) -> Element<'_, Message> {
        let blocked = self.blocked();
        let meter = match (&self.meter, blocked) {
            (_, Some(why)) => why.to_string(),
            (Some(m), None) => format!("{} is connected", m.name),
            (None, None) => String::new(),
        };
        let mut row: Vec<Element<'_, Message>> = vec![widget::text::body(meter).width(Length::Fill).into()];
        if self.meter.as_ref().is_some_and(MeterInfo::needs_import) {
            row.push(
                widget::button::standard("Import Spyder data…")
                    .on_press(Message::ImportData)
                    .into(),
            );
        }
        let together = self.settings.matching || self.displays.len() == 1;
        if together {
            let label = match self.displays.len() {
                0 | 1 => "Calibrate…",
                2 => "Calibrate both displays…",
                _ => "Calibrate all displays…",
            };
            let start = widget::button::suggested(label);
            row.push(
                start
                    .on_press_maybe(blocked.is_none().then_some(Message::Calibrate(None)))
                    .into(),
            );
        }
        widget::row::with_children(row)
            .spacing(8)
            .align_y(Alignment::Center)
            .into()
    }

    fn target_section(&self) -> Element<'_, Message> {
        const NAMES: [&str; 4] = [WHITES[0].0, WHITES[1].0, WHITES[2].0, WHITES[3].0];
        const COUNTS: [&str; 2] = [PATCH_COUNTS[0].0, PATCH_COUNTS[1].0];
        let target = self.settings.target();
        let white = WHITES.iter().position(|(_, w)| *w == target.white);
        let level = target.luminance.round() as i32;
        let mut section = ui::section()
            .title(format!(
                "Target for {}",
                words::GOALS[Goal::ALL.iter().position(|g| *g == self.settings.goal).unwrap_or(0)]
            ))
            .add(ui::item(
                "White point",
                widget::dropdown(NAMES.as_slice(), white, Message::White),
            ))
            .add(
                ui::item::builder("Brightness")
                    .description("In cd/m²")
                    .control(widget::spin_button(
                        level.to_string(),
                        level,
                        5,
                        40,
                        500,
                        Message::Luminance,
                    )),
            )
            .add(ui::item(
                "Color range",
                widget::text::body(match target.gamut {
                    Gamut::Native => "Everything the display has",
                    Gamut::Srgb => "sRGB, where the monitor has that mode",
                }),
            ))
            .add(
                ui::item::builder("Measurement")
                    .description(format!("{} color patches", self.settings.patches()))
                    .control(widget::dropdown(
                        COUNTS.as_slice(),
                        Some(usize::from(self.settings.thorough)),
                        Message::Thorough,
                    )),
            );
        if self.settings.is_custom() {
            let title = if self.settings.default_moved_on() {
                "You changed these numbers, and the default has changed since"
            } else {
                "You changed these numbers"
            };
            section = section.add(ui::item(
                title,
                widget::button::standard("Use default").on_press(Message::DefaultTarget),
            ));
        }
        section.into()
    }

    fn measured_section(&self, index: usize) -> Element<'_, Message> {
        let d = &self.displays[index];
        let mut section = ui::section().title(d.plan.name.as_str());
        if let Some(m) = &self.meter {
            let names: Vec<String> = m.display_types.iter().map(|t| t.name.clone()).collect();
            let letter = self.meter_type(&d.plan.key);
            let selected = m.display_types.iter().position(|t| t.letter == letter);
            section = section.add(ui::item(
                "Backlight",
                widget::dropdown(names, selected, move |i| Message::MeterType(index, i)),
            ));
        }
        let value = |name: &'static str, text: String| ui::item(name, widget::text::body(text));
        if let Some(r) = d.history.last() {
            section = section
                .add(value(
                    "White",
                    format!(
                        "{}, {:.4} from target",
                        words::chromaticity(r.white_point()),
                        r.delta_uv
                    ),
                ))
                .add(value(
                    "Brightness",
                    format!("{:.0} cd/m², aimed for {:.0}", r.white.y, r.target.luminance),
                ))
                .add(value(
                    "Color error (ΔE2000)",
                    format!("{:.1} average, {:.1} worst", r.accuracy.average, r.accuracy.worst),
                ));
            if let (Some(b), Some([red, green, blue])) = (r.brightness, r.gains) {
                section = section.add(value(
                    "Monitor settings",
                    format!("Brightness {b}, gains {red}/{green}/{blue}"),
                ));
            }
        }
        if d.history.len() > 1 {
            let lines = d.history.iter().rev().take(8).map(|r| -> Element<'_, Message> {
                let kind = if r.kind == Kind::Check { "Check" } else { "Calibration" };
                let when = words::age(now().saturating_sub(r.taken_at));
                widget::row::with_children(vec![
                    widget::text::caption(format!("{kind}, {when}"))
                        .width(Length::Fill)
                        .into(),
                    widget::text::caption(format!("ΔE {:.1}", r.accuracy.average))
                        .width(64)
                        .into(),
                    widget::text::caption(format!("{:.0} cd/m²", r.white.y))
                        .width(80)
                        .into(),
                ])
                .into()
            });
            let head: Element<'_, Message> = widget::text::body("History").into();
            let rows: Vec<Element<'_, Message>> = std::iter::once(head).chain(lines).collect();
            section = section.add(widget::column::with_children(rows).spacing(6));
        }
        if !d.history.is_empty() {
            section = section.add(ui::item(
                "Measurement files",
                widget::button::standard("Open folder").on_press(Message::OpenFiles(index)),
            ));
        }
        section.into()
    }

    fn warm_up(&self) -> Element<'_, Message> {
        let left = self.warm_up_left();
        let ready = left.is_zero();
        let seconds = left.as_secs();
        let start = if ready {
            widget::button::suggested("Continue")
        } else {
            widget::button::standard("Start now")
        };
        centered(vec![
            widget::text::title2("Let your displays warm up").into(),
            centered_text(
                "Colors shift for the first 15 minutes after a display turns on. If yours have been on for a while, start now.",
            ),
            widget::text::title1(format!("{}:{:02}", seconds / 60, seconds % 60)).into(),
            bar(1.0 - left.as_secs_f32() / WARM_UP.as_secs_f32()),
            widget::row::with_children(vec![
                widget::button::text("Cancel").on_press(Message::Cancel).into(),
                start.on_press(Message::WarmedUp).into(),
            ])
            .spacing(8)
            .into(),
        ])
    }

    /// Every step has the same layout, around one bar for the whole run.
    fn running(&self, display: usize, step: &Step, progress: Option<&Progress>) -> Element<'_, Message> {
        let name = self.working_on.get(display).map_or("", |d| d.name.as_str());
        let mut parts: Vec<Element<'_, Message>> = Vec::new();
        if self.working_on.len() > 1 {
            let at = format!("{name}, display {} of {}", display + 1, self.working_on.len());
            parts.push(widget::text::caption(at).into());
        }
        let title = match step {
            Step::Starting => "Getting the meter ready",
            Step::Place => "Hang the meter on the display",
            Step::Adjust => "Adjusting brightness and color",
            Step::Guide(_) => "Adjust the monitor's own controls",
            Step::Measure { .. } => "Measuring colors",
            Step::Profile => "Building the color profile",
            Step::Verify { .. } => "Checking the result",
        };
        parts.push(widget::text::title2(title).into());
        if let Step::Guide(balance) = step {
            parts.push(widget::text::title3(balance.advice()).into());
            parts.push(guide_bars(balance));
            parts.push(centered_text(
                "Use the buttons on the monitor. Center every bar, then continue.",
            ));
            let done = widget::button::suggested("Continue");
            parts.push(done.on_press(Message::Command(Command::Continue)).into());
        } else {
            let now = Instant::now();
            parts.push(bar(progress.map_or(0.0, |p| p.fraction(now))));
            parts.push(centered_text(progress.map_or(String::new(), |p| p.left_words(now))));
        }
        match step {
            Step::Place => parts.push(centered_text(format!(
                "Anywhere on {name} except the bottom edge. Tilt the screen back a little so the meter rests flat against it."
            ))),
            Step::Adjust => parts.push(centered_text(format!("{name} will change while this runs."))),
            _ => {}
        }
        parts.push(widget::button::standard("Cancel").on_press(Message::Cancel).into());
        centered(parts)
    }

    fn results<'a>(&'a self, results: &'a Results) -> Element<'a, Message> {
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
            page.push(range_section(ranges, &results.shown));
        }
        let shown = results.shown.iter();
        page.extend(shown.map(|(name, r)| self.result_section(name, r, results.undecided)));
        ui::view_column(page).spacing(theme::spacing().space_m).into()
    }

    /// One display's white, brightness and checked colors.
    fn result_section<'a>(&self, name: &'a str, r: &'a Record, undecided: bool) -> Element<'a, Message> {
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
                let halves = [c.wanted, c.measured].map(|color| half_chip(words::chip(color, r.white_point())));
                let mut chip: Vec<Element<'_, Message>> = vec![widget::row::with_children(Vec::from(halves)).into()];
                if self.expert {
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
                widget::text::caption(if self.expert {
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
fn range_section<'a>(ranges: &Handle, shown: &'a [(String, Record)]) -> Element<'a, Message> {
    let key = |line, title: &'a str, detail: String| -> Element<'a, Message> {
        widget::row::with_children(vec![
            widget::image(picture::legend(line)).width(28).height(14).into(),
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
    for (i, (name, r)) in shown.iter().enumerate() {
        if let Some(range) = picture::range_of(r) {
            keys.push(key(picture::line(i), name, words::range_words(&range)));
        }
    }
    keys.push(key(
        picture::Line::Srgb,
        "sRGB",
        "What most pictures and sites are made for".into(),
    ));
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

/// One bar per control, full at twice the target, so on target is the middle.
fn guide_bars<'a>(b: &Balance) -> Element<'a, Message> {
    let rows: [Element<'a, Message>; 4] = [
        ("Red", b.rgb[0], 4.0),
        ("Green", b.rgb[1], 4.0),
        ("Blue", b.rgb[2], 4.0),
        ("Brightness", b.luminance, 1.0),
    ]
    .map(|(name, value, zoom)| {
        widget::row::with_children(vec![
            widget::text::body(name).width(96).into(),
            bar((0.5 + (value - 1.0) * zoom / 2.0) as f32),
        ])
        .spacing(12)
        .align_y(Alignment::Center)
        .into()
    });
    widget::column::with_children(Vec::from(rows)).spacing(10).into()
}
