//! Meridian's window: pick a goal, press Calibrate, keep or undo the result.

#![cfg_attr(not(test), warn(clippy::print_stderr, clippy::print_stdout))]

#[macro_use]
#[path = "../../meridian-hw/src/say.rs"]
mod say;
mod about;
mod art;
mod cli;
#[cfg(debug_assertions)]
mod demo;
mod eye;
mod job;
mod keys;
mod picture;
mod results;
mod settings;
mod words;

use std::path::PathBuf;
use std::sync::LazyLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cosmic::app::{Core, Task};
use cosmic::cctk::wayland_client::protocol::wl_output::WlOutput;
use cosmic::dialog::file_chooser;
use cosmic::iced::event::{self, PlatformSpecific, wayland};
use cosmic::iced::{Alignment, Length, Size, Subscription};
use cosmic::widget::ContextDrawer;
use cosmic::widget::{self, settings as ui};
use cosmic::{ApplicationExt as _, Element, theme};
use meridian_core::argyll::spotread::Zeroing;
use meridian_core::goal::{Gamut, Goal};
use meridian_hw::monitor;
use meridian_hw::progress::Progress;
use meridian_hw::session::{Balance, Command, Dirs, DisplayPlan, Ending, Event, Plan, Step, Trouble};
use meridian_hw::setup::{self, Setup, States};
use meridian_hw::spotread::{self, MeterInfo};
use meridian_hw::store::{self, ByEye, Kind, Record};

use eye::Compare;
use job::Job;
use results::Results;
use settings::{PATCH_COUNTS, Settings, WHITES};

const APP_NAME: &str = "Meridian";
const WARM_UP: Duration = Duration::from_secs(15 * 60);
/// How long a deleted setup can be put back.
const UNDO_TIME: Duration = Duration::from_secs(15);
/// A standard button that cannot be pressed yet, with its text grayed as well: libcosmic dims
/// only the background of this kind.
fn grayed<M>(button: widget::button::TextButton<'_, M>) -> widget::button::TextButton<'_, M> {
    let style = |theme: &cosmic::Theme| {
        let mut style = widget::button::Catalog::disabled(theme, &cosmic::theme::Button::Standard);
        let gray = theme.cosmic().button.on_disabled.into();
        style.text_color = Some(gray);
        style.icon_color = Some(gray);
        style
    };
    button.class(cosmic::theme::Button::Custom {
        active: Box::new(move |_, theme| style(theme)),
        disabled: Box::new(style),
        hovered: Box::new(move |_, theme| style(theme)),
        pressed: Box::new(move |_, theme| style(theme)),
    })
}

/// Where the keyboard goes when a question is up: the button that deletes nothing.
static DIALOG_CANCEL: LazyLock<widget::Id> = LazyLock::new(|| widget::Id::new("dialog-cancel"));

fn main() -> cosmic::iced::Result {
    let flags = match cli::parse(std::env::args().skip(1)) {
        Ok(cli::Start::Window { demo }) => Flags { demo },
        Ok(cli::Start::Help) => {
            answer!("{}", cli::HELP.trim_end());
            return Ok(());
        }
        Ok(cli::Start::Version) => {
            answer!("meridian {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Err(said) => {
            say!("{said}");
            std::process::exit(2);
        }
    };
    let window = cosmic::app::Settings::default()
        .size(Size::new(660.0, 850.0))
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
    AsSeen(bool),
    Expert,
    Help,
    /// Opens or closes the About drawer.
    About,
    OpenLink(String),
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
    /// An output and its connector, or `None` when it is gone.
    Output(WlOutput, Option<String>),
    /// Opens the question of which display looks right.
    ByEye,
    Beside(usize),
    Eye(eye::Press),
    Tick,
    Recover,
    Recovered(Result<(), String>),
    KeepCurrent,
    ImportData,
    Imported(Option<Result<(), String>>),
    OpenFiles(usize),
    Dismiss,
    /// Closes a warning and stays on the page.
    CloseWarning,
    /// The window got the keyboard. The monitors may have been changed meanwhile.
    Focused,
    States(States),
    SetupName(String),
    SaveSetup,
    /// The settings to save under a name.
    SetupRead(String, States),
    UseSetup(usize),
    SetupUsed(Result<(), String>),
    /// Deletes a setup, asking first only for the one that cannot be put back.
    AskRemoveSetup(usize),
    /// The answer to the question about `removing`.
    RemoveSetup(bool),
    /// Puts back what was deleted.
    UndoRemove,
    /// The toast's close button.
    CloseToast,
    /// The time to undo the removal with this number is up.
    RemovalExpired(u32),
    FocusDialog,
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
    /// Which display looks right?
    ChooseByEye,
    Comparing(Box<Compare>),
    /// Waiting for the session to finish after an answer or a cancel.
    Ending(&'static str),
}

struct Found {
    plan: DisplayPlan,
    history: Vec<Record>,
    by_eye: Option<ByEye>,
}

struct App {
    core: Core,
    /// The setup the user is being asked about before it is deleted.
    removing: Option<String>,
    /// What the "deleted" toast says, while there is one.
    undo: Option<String>,
    /// Which removal the toast belongs to, so an older one's timer is ignored.
    removal_number: u32,
    about: cosmic::widget::about::About,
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
    wl_outputs: Vec<(WlOutput, String)>,
    /// How the monitors were set when last read.
    states: States,
    /// They may be set differently by now.
    stale: bool,
    /// The connected displays were matched by eye in a way a calibration can follow.
    seen_alike: bool,
    setups: Vec<Setup>,
    setup_name: String,
    /// A setup is being read or put in place.
    switching: bool,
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

/// Adds a line to what the window warns about.
fn add_notice(notice: &mut Option<String>, line: &str) {
    match notice {
        Some(said) => {
            said.push('\n');
            said.push_str(line);
        }
        None => *notice = Some(line.into()),
    }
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
                d.by_eye = store::by_eye(&dirs.data, &d.plan.key);
            }
            let keys: Vec<&str> = self.displays.iter().map(|d| d.plan.key.as_str()).collect();
            self.seen_alike = !store::seen_alike(&dirs.data, &keys).is_empty();
            match setup::load(&dirs.data) {
                Ok(all) => self.setups = all,
                Err(e) => self.notice = Some(format!("Your setups could not be read: {e}")),
            }
            self.stale = true;
        }
    }

    /// Reads how the monitors are set, for `then`.
    fn read_states(&self, then: impl FnOnce(States) -> Message + Send + 'static) -> Task<Message> {
        let Some(dirs) = self.dirs.clone() else {
            return Task::none();
        };
        let (plans, demo) = (self.plans(), self.demo);
        cosmic::task::future(async move {
            let read = tokio::task::spawn_blocking(move || job::states(&plans, demo, &dirs)).await;
            then(read.unwrap_or_default())
        })
    }

    fn plans(&self) -> Vec<DisplayPlan> {
        self.displays.iter().map(|d| d.plan.clone()).collect()
    }

    fn status(&self, d: &Found) -> (bool, String) {
        let mut here = self.setups.iter().filter(|s| s.displays.contains_key(&d.plan.key));
        let is = words::Standing {
            state: self.states.get(&d.plan.key),
            setup: here.find(|s| s.in_use(&self.states)).map(|s| s.name.as_str()),
        };
        words::status(&d.history, d.by_eye.as_ref(), is, now())
    }

    fn change_setups(&mut self, changed: std::io::Result<Vec<Setup>>) {
        match changed {
            Ok(all) => self.setups = all,
            Err(e) => self.notice = Some(format!("Your setups could not be saved: {e}")),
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
            as_seen: self.settings.as_seen,
            displays,
            patches: self.settings.patches(),
            zero_first: self.meter.as_ref().is_some_and(MeterInfo::zeroes_first),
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

    fn drop_toast(&mut self) {
        self.undo = None;
        self.removal_number += 1;
    }

    /// Shows what was deleted with a way back, or nothing when nothing can be put back.
    fn offer_undo(&mut self) -> Task<Message> {
        self.drop_toast();
        let gone = self
            .dirs
            .as_ref()
            .map_or_else(Vec::new, |dirs| setup::removed(&dirs.data));
        let said = match gone.as_slice() {
            [] => return Task::none(),
            [name] => format!("Deleted “{name}”"),
            names => format!("{} setups deleted", names.len()),
        };
        self.undo = Some(said);
        let number = self.removal_number;
        cosmic::task::future(async move {
            tokio::time::sleep(UNDO_TIME).await;
            Message::RemovalExpired(number)
        })
    }

    fn forget_removed(&mut self) {
        self.drop_toast();
        if let Some(dirs) = &self.dirs
            && let Err(e) = setup::forget_removed(&dirs.data)
        {
            self.notice = Some(format!("Your setups could not be saved: {e}"));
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
        // The session asks for the meter once it can hear the answer.
        self.page = Page::Running {
            display: 0,
            step: Step::Starting,
            progress: None,
        };
    }

    fn is_working(&self) -> bool {
        self.job.is_some() || matches!(self.page, Page::Comparing(_))
    }

    /// Meridian can cover displays, except where a sandbox keeps it from doing so.
    fn output(&self, connector: &str) -> Option<WlOutput> {
        #[cfg(debug_assertions)]
        let connector = &demo::real_output(connector);
        let found = self.wl_outputs.iter().find(|(_, name)| name == connector);
        found
            .filter(|_| std::env::var_os("FLATPAK_ID").is_none())
            .map(|(output, _)| output.clone())
    }

    fn compare(&mut self, beside: usize) {
        let Some(dirs) = self.dirs.clone() else { return };
        let mut moving = self.plans();
        if beside >= moving.len() {
            return;
        }
        let beside = moving.remove(beside);
        self.notice = None;
        let plan = meridian_hw::eye::Plan {
            displays: moving.clone(),
            beside: beside.clone(),
            dirs,
        };
        let job = Job::by_eye(plan, self.demo);
        self.page = Page::Comparing(Box::new(Compare::new(job, beside, moving)));
    }

    /// Covers and uncovers the displays as a match by eye goes on.
    fn follow_compare(&mut self) -> Task<Message> {
        let mut page = std::mem::replace(&mut self.page, Page::Home);
        let Page::Comparing(compare) = &mut page else {
            self.page = page;
            return Task::none();
        };
        let covered = compare.follow(|connector| self.output(connector));
        let Some(result) = compare.job.result() else {
            self.page = page;
            return covered;
        };
        let uncovered = compare.uncover();
        let note = compare.note.take();
        drop(page);
        self.notice = match result {
            Ok(Ending::Kept) => note,
            Ok(_) => Some("Your settings are as they were.".into()),
            Err(e) => Some(format!("{e:#}")),
        };
        self.reload_history();
        self.look_for_left_changed();
        covered.chain(uncovered)
    }

    fn look_for_left_changed(&mut self) {
        if let Some(dirs) = &self.dirs {
            self.left_changed = job::left_changed(&self.plans(), dirs);
        }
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
                Event::Notice(text) => {
                    say!("[{}] meridian: {text}", meridian_hw::session::now());
                    add_notice(&mut self.notice, &text);
                }
                Event::Review(records) => {
                    let name = |i: usize| self.working_on.get(i).map_or(String::new(), |d| d.name.clone());
                    let shown: Vec<_> = records.into_iter().map(|(i, r)| (name(i), r)).collect();
                    let title = match self.checking {
                        true => "Check finished",
                        false => "Calibration finished",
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
            Ok(_) if self.checking && matches!(self.page, Page::Results(_)) => return,
            Ok(_) => {}
            Err(e) => self.notice = Some(format!("{e:#}")),
        }
        self.page = Page::Home;
        self.look_for_left_changed();
    }
}

impl cosmic::Application for App {
    type Executor = cosmic::executor::Default;
    type Flags = Flags;
    type Message = Message;
    const APP_ID: &'static str = meridian_hw::APP_ID;

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(mut core: Core, flags: Flags) -> (Self, Task<Message>) {
        core.set_header_title(APP_NAME.into());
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
            about: about::info(),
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
            wl_outputs: Vec::new(),
            states: States::new(),
            stale: false,
            seen_alike: false,
            setups: Vec::new(),
            removing: None,
            undo: None,
            removal_number: 0,
            setup_name: String::new(),
            switching: false,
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
        // Setups deleted just before the app closed can still be put back.
        let undo = app.offer_undo();
        (app, Task::batch([title, displays, undo]))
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

    fn context_drawer(&self) -> ContextDrawer<'_, Message> {
        let about = widget::about(&self.about, |url| Message::OpenLink(url.to_string()));
        widget::context_drawer(keys::space_presses(about), Message::About)
    }

    fn on_escape(&mut self) -> Task<Message> {
        if self.removing.take().is_some() {
            return Task::none();
        }
        if self.core.show_context() {
            return self.update(Message::About);
        }
        self.update(Message::Cancel)
    }

    fn subscription(&self) -> Subscription<Message> {
        let every = if self.is_working() { 100 } else { 1000 };
        let outputs = event::listen_with(|event, _, _| match event {
            event::Event::PlatformSpecific(PlatformSpecific::Wayland(wayland::Event::Output(change, output))) => {
                let name = match change {
                    wayland::OutputEvent::Created(info) => Some(info?.name?),
                    wayland::OutputEvent::InfoUpdate(info) => Some(info.name?),
                    wayland::OutputEvent::Removed => None,
                };
                Some(Message::Output(output, name))
            }
            event::Event::Window(cosmic::iced::window::Event::Focused) => Some(Message::Focused),
            _ => None,
        });
        Subscription::batch([
            cosmic::iced::time::every(Duration::from_millis(every)).map(|_| Message::Tick),
            outputs,
        ])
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
                        by_eye: None,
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
            Message::AsSeen(on) => {
                self.settings.as_seen = on;
                self.save_settings();
            }
            Message::Expert => self.expert = !self.expert,
            Message::Help => self.help = !self.help,
            Message::About => self.toggle_show_context(),
            Message::OpenLink(url) => {
                if let Err(e) = std::process::Command::new("xdg-open").arg(url).spawn() {
                    self.notice = Some(format!("The link could not be opened: {e}"));
                }
            }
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
                    self.notice = None;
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
                    // The question about the meter is answered, so its button goes.
                    Command::Continue => {
                        if let Page::Running { step, .. } = &mut self.page
                            && matches!(step, Step::Place { .. } | Step::Zero { .. })
                        {
                            *step = Step::Starting;
                        }
                    }
                }
            }
            Message::Output(output, name) => {
                self.wl_outputs.retain(|(o, _)| *o != output);
                if let Some(name) = name {
                    self.wl_outputs.push((output, name));
                } else if let Page::Comparing(compare) = &mut self.page {
                    return compare.lost(&output);
                }
            }
            Message::ByEye => self.page = Page::ChooseByEye,
            Message::Beside(index) => self.compare(index),
            Message::Eye(press) => {
                if let Page::Comparing(compare) = &mut self.page {
                    return compare.press(press);
                }
            }
            Message::Cancel => match (&self.job, &mut self.page) {
                (None, Page::Comparing(compare)) => return compare.cancel(),
                (Some(job), _) => {
                    job.cancel();
                    self.page = Page::Ending("Putting your settings back");
                }
                (None, Page::WarmUp(_) | Page::Results(_) | Page::ChooseByEye) => self.page = Page::Home,
                _ => {}
            },
            Message::Tick => {
                self.follow_job();
                let covers = self.follow_compare();
                #[cfg(debug_assertions)]
                if let Some(next) = self.script.next(
                    match &self.page {
                        Page::Comparing(c) => !c.is_ready(),
                        _ => self.job.is_some() || self.switching || !self.looked,
                    },
                    matches!(
                        &self.page,
                        Page::Running {
                            step: Step::Place { .. } | Step::Zero { .. },
                            ..
                        }
                    ),
                    matches!(&self.page, Page::Results(r) if r.undecided),
                ) {
                    return covers.chain(self.update(next));
                }
                if self.is_working() || self.recovering || self.switching {
                    return covers;
                }
                if std::mem::take(&mut self.stale) {
                    return covers.chain(self.read_states(Message::States));
                }
                if self.demo {
                    return covers;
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
                let (displays, dirs, demo) = (self.left_changed.clone(), self.dirs.clone(), self.demo);
                return cosmic::task::future(async move {
                    let done = tokio::task::spawn_blocking(move || match dirs {
                        Some(dirs) => job::recover(&displays, demo, &dirs).map_err(|e| format!("{e:#}")),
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
            Message::Focused => self.stale = true,
            Message::States(states) => self.states = states,
            Message::SetupName(name) => self.setup_name = name,
            Message::SaveSetup => {
                let name = self.setup_name.trim().to_string();
                if !name.is_empty() && self.busy().is_none() {
                    self.switching = true;
                    return self.read_states(|states| Message::SetupRead(name, states));
                }
            }
            Message::SetupRead(name, states) => {
                self.switching = false;
                if states.is_empty() {
                    self.notice = Some("No display could be read, so there is nothing to save.".into());
                } else if let Some(dirs) = &self.dirs {
                    let silent = self.displays.iter().filter(|d| !states.contains_key(&d.plan.key));
                    let silent: Vec<String> = silent.map(|d| d.plan.sized_name()).collect();
                    self.notice = (!silent.is_empty()).then(|| {
                        format!(
                            "{} did not answer, so its settings were not saved.",
                            silent.join(" and ")
                        )
                    });
                    let added = setup::add(&dirs.data, Setup::new(&name, states.clone()));
                    if added.is_ok() {
                        self.setup_name.clear();
                    }
                    self.change_setups(added);
                    self.states = states;
                    // The toast names only what can still be put back.
                    return self.offer_undo();
                }
            }
            Message::UseSetup(index) => {
                if let (Some(setup), Some(dirs), None) = (self.setups.get(index), &self.dirs, self.busy()) {
                    let (setup, dirs, plans, demo) = (setup.clone(), dirs.clone(), self.plans(), self.demo);
                    self.switching = true;
                    self.notice = None;
                    return cosmic::task::future(async move {
                        let done = tokio::task::spawn_blocking(move || {
                            job::use_setup(&setup, &plans, demo, &dirs).map_err(|e| format!("{e:#}"))
                        });
                        Message::SetupUsed(done.await.unwrap_or_else(|e| Err(e.to_string())))
                    });
                }
            }
            Message::SetupUsed(result) => {
                self.switching = false;
                self.stale = true;
                self.notice = result.err().map(|e| format!("The setup could not be used: {e}"));
                self.look_for_left_changed();
            }
            Message::AskRemoveSetup(index) => {
                let Some(name) = self.setups.get(index).map(|s| s.name.clone()) else {
                    return Task::none();
                };
                if name == setup::BEFORE {
                    self.removing = Some(name);
                    // Once the question is drawn.
                    return cosmic::task::future(async {
                        tokio::time::sleep(Duration::from_millis(60)).await;
                        Message::FocusDialog
                    });
                }
                if let Some(dirs) = &self.dirs {
                    let left = setup::set_aside(&dirs.data, &name);
                    self.change_setups(left);
                    return self.offer_undo();
                }
            }
            Message::FocusDialog => return widget::button::focus(DIALOG_CANCEL.clone()),
            Message::RemoveSetup(yes) => {
                if let (Some(name), true, Some(dirs)) = (self.removing.take(), yes, &self.dirs) {
                    let left = setup::remove(&dirs.data, &name);
                    self.change_setups(left);
                }
            }
            Message::UndoRemove => {
                self.drop_toast();
                if let Some(dirs) = &self.dirs {
                    let all = setup::put_back_removed(&dirs.data);
                    self.change_setups(all);
                }
            }
            Message::CloseToast => self.forget_removed(),
            Message::RemovalExpired(number) => {
                if number == self.removal_number {
                    self.forget_removed();
                }
            }
            Message::CloseWarning => self.notice = None,
            Message::Dismiss => {
                self.notice = None;
                if self.job.is_none() {
                    self.page = Page::Home;
                }
            }
        }
        Task::none()
    }

    fn dialog(&self) -> Option<Element<'_, Message>> {
        let name = self.removing.as_ref()?;
        let cancel = widget::button::standard("Cancel")
            .id(DIALOG_CANCEL.clone())
            .on_press(Message::RemoveSetup(false));
        let dialog = widget::dialog()
            .title(format!("Delete “{name}”?"))
            .body("This is how your displays were before Meridian. It cannot be brought back.")
            .primary_action(widget::button::destructive("Delete").on_press(Message::RemoveSetup(true)))
            .secondary_action(cancel);
        Some(keys::space_presses(dialog))
    }

    fn view_window(&self, id: cosmic::iced::window::Id) -> Element<'_, Message> {
        match &self.page {
            Page::Comparing(compare) => keys::space_presses(compare.cover(id)),
            // A cover that is on its way out.
            _ => widget::space::horizontal().into(),
        }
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
            Page::Results(results) => results::view(results, self.expert),
            Page::ChooseByEye => self.choose_by_eye(),
            Page::Comparing(compare) => self.comparing(compare),
            Page::Ending(what) => ending(what),
        };
        // Home places it below the row about an interrupted run.
        let notice = match &self.page {
            Page::Running { .. } | Page::Results(_) => self.notice.as_deref(),
            _ => None,
        };
        let notice = notice.map(|n| widget::warning(n).on_close(Message::CloseWarning).into());
        let kept = self.kept_row();
        let page = widget::column::with_children(notice.into_iter().chain([page]))
            .spacing(12)
            .max_width(720)
            .padding([0, 16, if kept.is_some() { 8 } else { 24 }, 16]);
        let scrolls = widget::scrollable(widget::container(page).center_x(Length::Fill));
        let content: Element<'_, Message> = if let Some(row) = kept {
            let mut scrolls: Element<'_, Message> = scrolls.height(Length::Fill).into();
            // Only the main page deletes anything.
            if matches!(self.page, Page::Home) {
                scrolls = self.under_toast(scrolls);
            }
            let row = widget::container(row).max_width(720).padding([8, 16, 16, 16]);
            widget::column::with_children(vec![scrolls, widget::container(row).center_x(Length::Fill).into()]).into()
        } else {
            scrolls.into()
        };
        keys::space_presses(content)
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

fn ending<'a>(what: &str) -> Element<'a, Message> {
    centered(vec![
        widget::progress_bar::indeterminate_circular().size(40.0).into(),
        widget::text::title3(format!("{what}…")).into(),
    ])
}

fn centered_text<'a>(text: impl Into<std::borrow::Cow<'a, str>> + 'a) -> Element<'a, Message> {
    widget::text::body(text).align_x(Alignment::Center).into()
}

fn bar<'a>(done: f32) -> Element<'a, Message> {
    widget::progress_bar::determinate_linear(done.clamp(0.0, 1.0))
        .width(Length::Fill)
        .into()
}

impl App {
    fn core_title(&mut self, id: cosmic::iced::window::Id) -> Task<Message> {
        self.set_window_title(APP_NAME.into(), id)
    }

    fn choose_by_eye(&self) -> Element<'_, Message> {
        let choices = self.displays.iter().enumerate().map(|(i, d)| -> Element<'_, Message> {
            let choose = widget::button::standard(d.plan.sized_name());
            choose.on_press(Message::Beside(i)).into()
        });
        run_page(vec![
            self.desk(None, art::Screen::Picture),
            widget::text::title3("Which display looks right to you?").into(),
            centered_text("You will adjust the other one until it looks the same."),
            widget::column::with_children(choices.collect::<Vec<_>>())
                .spacing(8)
                .align_x(Alignment::Center)
                .into(),
        ])
    }

    /// The row a page keeps in sight below what scrolls, if it has one.
    fn kept_row(&self) -> Option<Element<'_, Message>> {
        match &self.page {
            Page::Home => Some(self.calibrate_row()),
            Page::ChooseByEye => {
                let cancel = widget::button::text("Cancel").on_press(Message::Cancel);
                let row = widget::row::with_children(vec![widget::space::horizontal().into(), cancel.into()]);
                Some(row.into())
            }
            Page::Comparing(compare) if compare.ending.is_none() => compare.buttons(),
            _ => None,
        }
    }

    fn comparing<'a>(&'a self, compare: &'a Compare) -> Element<'a, Message> {
        if let Some(what) = compare.ending {
            return ending(what);
        }
        // With the sliders up, the drawing of the desk would push them out of sight.
        if compare.is_ready() {
            let controls = widget::column::with_children(compare.page())
                .spacing(16)
                .align_x(Alignment::Center);
            return widget::container(controls)
                .center_x(Length::Fill)
                .padding([8, 0, 0, 0])
                .into();
        }
        let mut parts = vec![self.desk(None, art::Screen::Picture)];
        parts.extend(compare.page());
        run_page(parts)
    }

    /// Why nothing can be changed on the displays now, or `None` when it can.
    fn busy(&self) -> Option<&str> {
        if self.recovering {
            return Some("Putting your settings back…");
        }
        if self.switching {
            return Some("Setting up the displays…");
        }
        (!self.left_changed.is_empty()).then_some("Put your settings back first.")
    }

    /// Why calibration cannot start, or `None` when it can.
    fn blocked(&self) -> Option<&str> {
        if let Some(e) = &self.meter_error {
            return Some(e);
        }
        if self.recovering {
            return self.busy();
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
        self.busy()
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
        if !self.displays.is_empty() {
            page.push(self.desk(None, art::Screen::Picture));
        }
        page.push(self.goal_section());
        page.push(self.displays_section());
        if !self.states.is_empty() {
            page.push(self.setups_section());
        }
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
        page.push(widget::button::text(about::label()).on_press(Message::About).into());
        ui::view_column(page).spacing(theme::spacing().space_m).into()
    }

    /// The displays as they stand on the desk. With `on`, only that one is meant: it shows
    /// `screen` with the meter on it, and the others are faded.
    fn desk(&self, on: Option<&str>, screen: art::Screen) -> Element<'_, Message> {
        let monitors: Vec<art::Monitor> = self
            .displays
            .iter()
            .map(|d| {
                let this = on == Some(d.plan.key.as_str());
                art::Monitor {
                    desk: d.plan.desk,
                    screen: if this { screen } else { art::Screen::Picture },
                    badge: match self.status(d) {
                        _ if on.is_some() => None,
                        (true, _) => Some(art::Badge::Good),
                        (false, _) if d.history.is_empty() => None,
                        (false, _) => Some(art::Badge::Drifted),
                    },
                    meter: this,
                    faded: on.is_some() && !this,
                }
            })
            .collect();
        let drawing = widget::svg(art::desk(&monitors, self.settings.matching)).width(Length::Fill);
        widget::container(drawing)
            .max_width(art::DESK.0)
            .center_x(Length::Fill)
            .into()
    }

    fn goal_section(&self) -> Element<'_, Message> {
        let s = &self.settings;
        let cards = Goal::ALL
            .iter()
            .zip(words::GOALS)
            .enumerate()
            .map(|(i, (goal, name))| -> Element<'_, Message> {
                let picture = widget::svg(art::goal(*goal)).width(Length::Fill);
                let chosen = *goal == s.goal;
                let label = if chosen {
                    widget::text::heading(name)
                } else {
                    widget::text::body(name)
                };
                // The default class puts a filled shape behind the picture.
                let card = widget::button::custom_image_button(picture, None)
                    .class(art::card_style(chosen))
                    .selected(chosen)
                    .on_press(Message::Goal(i))
                    .width(Length::Fill);
                widget::column::with_children(vec![card.into(), label.into()])
                    .spacing(6)
                    .align_x(Alignment::Center)
                    .width(Length::Fill)
                    .into()
            });
        let goals = widget::column::with_children(vec![
            widget::text::heading("What are you going for?").into(),
            widget::row::with_children(cards.collect::<Vec<_>>()).spacing(12).into(),
            centered_text(words::goal_detail(s.goal)),
        ])
        .spacing(12)
        .align_x(Alignment::Center)
        .width(Length::Fill);
        let chosen = s.target().luminance;
        let mut about = words::brightness(chosen, s.goal.target().luminance);
        about.push_str(", from the next calibration on");
        let brightness = widget::slider(80..=300, chosen.round() as i32, Message::Luminance)
            .step(10)
            .width(Length::Fixed(200.0));
        let mut section = ui::section()
            .add(goals)
            .add(ui::item::builder("Brightness").description(about).control(brightness));
        if self.displays.len() > 1 {
            let mut item = ui::item::builder("Make my displays match");
            if s.matching && s.goal == Goal::Vivid {
                item = item
                    .description("Brightness and white will match. The display with more color will stay more vivid.");
            }
            section = section.add(item.toggler(s.matching, Message::Matching));
            if s.matching && self.seen_alike {
                section = section.add(
                    ui::item::builder("Follow my match by eye")
                        .description("Calibrating aims at what looked the same to you, not at equal readings.")
                        .toggler(s.as_seen, Message::AsSeen),
                );
            }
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
            let (good, status) = self.status(d);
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
                ui::item::builder(d.plan.sized_name())
                    .description(status)
                    .control(controls),
            );
        }
        if self.displays.len() > 1 {
            let start = widget::button::standard("Match by eye…");
            let idle = self.busy().is_none();
            section = section.add(
                ui::item::builder("Still look different, or no meter?")
                    .description("Adjust one display until it looks like the other.")
                    .control(start.on_press_maybe(idle.then_some(Message::ByEye))),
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

    /// Monitor settings to go back to with one press.
    fn setups_section(&self) -> Element<'_, Message> {
        let idle = self.busy().is_none();
        let mut section = ui::section().title("Setups");
        let plans: Vec<&DisplayPlan> = self.displays.iter().map(|d| &d.plan).collect();
        for (i, setup) in self.setups.iter().enumerate() {
            let this = if setup.in_use(&self.states) {
                widget::text::body("In use").into()
            } else {
                let choose = widget::button::standard("Use");
                choose.on_press_maybe(idle.then_some(Message::UseSetup(i))).into()
            };
            let remove = widget::button::icon(widget::icon::from_name("edit-delete-symbolic"));
            let remove = widget::tooltip(
                remove.on_press_maybe(idle.then_some(Message::AskRemoveSetup(i))),
                widget::text::body("Delete this setup"),
                widget::tooltip::Position::Top,
            );
            let controls = widget::row::with_children(vec![this, remove.into()])
                .spacing(8)
                .align_y(Alignment::Center);
            section = section.add(
                ui::item::builder(setup.name.as_str())
                    .description(words::setup(setup, &plans))
                    .control(controls),
            );
        }
        let name = self.setup_name.trim();
        let save = if self.setups.iter().any(|s| s.name == name) {
            "Replace"
        } else {
            "Save"
        };
        let ready = idle && !name.is_empty();
        let controls = widget::row::with_children(vec![
            widget::text_input("Name", self.setup_name.as_str())
                .on_input(Message::SetupName)
                .on_submit_maybe(ready.then_some(|_| Message::SaveSetup))
                .width(Length::Fixed(150.0))
                .into(),
            if ready {
                widget::button::standard(save)
            } else {
                grayed(widget::button::standard(save))
            }
            .on_press_maybe(ready.then_some(Message::SaveSetup))
            .into(),
        ]);
        let now = ui::item::builder("Save how the displays are set now")
            .description("Brightness and color, to come back to later");
        section
            .add(now.control(controls.spacing(8).align_y(Alignment::Center)))
            .into()
    }

    /// The "deleted" toast, over the bottom of `content`. Both layers are there with or
    /// without a toast: a change in their number would scroll the page back to the top.
    fn under_toast<'a>(&'a self, content: Element<'a, Message>) -> Element<'a, Message> {
        let none = widget::Space::new().width(Length::Shrink).height(Length::Shrink);
        let toast = self
            .undo
            .as_deref()
            .map_or_else(|| none.into(), |said| self.toast(said));
        cosmic::iced::widget::stack![content, toast].into()
    }

    fn toast<'a>(&self, said: &'a str) -> Element<'a, Message> {
        let spacing = cosmic::theme::active().cosmic().spacing;
        let buttons = widget::row::with_children(vec![
            widget::button::text("Undo").on_press(Message::UndoRemove).into(),
            widget::button::icon(widget::icon::from_name("window-close-symbolic"))
                .on_press(Message::CloseToast)
                .into(),
        ])
        .spacing(spacing.space_xxs)
        .align_y(Alignment::Center);
        let card = widget::container(
            widget::row::with_children(vec![widget::text::body(said).into(), buttons.into()])
                .spacing(spacing.space_s)
                .align_y(Alignment::Center),
        )
        .padding([spacing.space_xxs, spacing.space_s, spacing.space_xxs, spacing.space_m])
        .class(cosmic::theme::Container::Tooltip);
        let toast = widget::container(cosmic::iced::widget::opaque(card))
            .center_x(Length::Fill)
            .align_bottom(Length::Fill)
            .padding(spacing.space_xxs);
        toast.into()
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

    fn zeroing(&self, how: &Zeroing, failed: bool) -> Element<'_, Message> {
        let mut parts = vec![self.desk(None, art::Screen::Picture)];
        parts.push(widget::text::title3("Zero the meter first").into());
        if failed {
            parts.push(widget::warning("That did not work. Check the meter and try again.").into());
        }
        parts.push(centered_text(match how {
            Zeroing::Dark => "Put its cap on, or set it on its base. No light should reach it.".to_string(),
            Zeroing::Tile => "Set it on its own white tile.".to_string(),
            Zeroing::Dial => "Turn its dial to the calibration mark.".to_string(),
            Zeroing::Other(words) => words.clone(),
        }));
        let go = widget::button::suggested("Continue");
        parts.push(
            widget::row::with_children(vec![
                widget::button::standard("Cancel").on_press(Message::Cancel).into(),
                go.on_press(Message::Command(Command::Continue)).into(),
            ])
            .spacing(8)
            .into(),
        );
        run_page(parts)
    }

    /// Every step has the same layout, around one bar for the whole run.
    fn running(&self, display: usize, step: &Step, progress: Option<&Progress>) -> Element<'_, Message> {
        let on = self.working_on.get(display);
        let name = on.map(DisplayPlan::sized_name).unwrap_or_default();
        let screen = match step {
            Step::Place { .. } => art::Screen::Picture,
            Step::Measure { patch, .. } | Step::Verify { patch, .. } => art::Screen::Patch(*patch),
            _ => art::Screen::Patch([255; 3]),
        };
        if let Step::Zero { how, failed } = step {
            return self.zeroing(how, *failed);
        }
        let mut parts = vec![self.desk(on.map(|d| d.key.as_str()), screen)];
        if let Step::Place { trouble } = step {
            parts.push(
                widget::text::title3(format!("Put the meter on the {name}"))
                    .align_x(Alignment::Center)
                    .into(),
            );
            let wrong = trouble.map(|t| match t {
                Trouble::NotSeen => {
                    "The meter did not see this display. Check that it is on this one, facing the glass."
                }
                Trouble::NoMeter => "The meter did not answer. Check that it is plugged in.",
            });
            parts.extend(wrong.map(|w| widget::warning(w).into()));
            parts.push(centered_text(
                "Near the middle, flat against the glass. Tilt the screen back a little so the meter rests on it.",
            ));
            parts.push(centered_text(
                "Then press Start. The screen will fill with changing colors until this display is done.",
            ));
            let start = widget::button::suggested("The meter is in place. Start");
            parts.push(
                widget::row::with_children(vec![
                    widget::button::standard("Cancel").on_press(Message::Cancel).into(),
                    start.on_press(Message::Command(Command::Continue)).into(),
                ])
                .spacing(8)
                .into(),
            );
            return run_page(parts);
        }
        if self.working_on.len() > 1 {
            let at = format!("{name}, display {} of {}", display + 1, self.working_on.len());
            parts.push(widget::text::caption(at).into());
        }
        let title = match step {
            Step::Place { .. } | Step::Zero { .. } | Step::Starting => "Getting the meter ready",
            Step::Adjust => "Adjusting brightness and color",
            Step::Guide(_) => "Adjust the monitor's own controls",
            Step::Measure { .. } => "Measuring colors",
            Step::Profile => "Building the color profile",
            Step::Verify { .. } => "Checking the result",
        };
        parts.push(widget::text::title3(title).into());
        if let Step::Guide(balance) = step {
            parts.push(widget::text::title4(balance.advice()).into());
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
        parts.push(widget::button::standard("Cancel").on_press(Message::Cancel).into());
        run_page(parts)
    }
}

/// The desk drawing at full width, with the rest in a narrow column under it.
fn run_page(mut parts: Vec<Element<'_, Message>>) -> Element<'_, Message> {
    let rest = widget::column::with_children(parts.split_off(1))
        .spacing(16)
        .max_width(460)
        .align_x(Alignment::Center);
    parts.push(widget::container(rest).center_x(Length::Fill).into());
    widget::column::with_children(parts)
        .spacing(24)
        .padding([16, 0, 0, 0])
        .into()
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

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic::Application as _;
    use meridian_core::ddc::PanelState;

    struct Temp(PathBuf);

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The app on simulated displays, with two setups saved and the one from before.
    fn app(test: &str) -> (App, Temp) {
        let root = std::env::temp_dir().join(format!("meridian-app-{}-{test}", std::process::id()));
        let dirs = Dirs {
            data: root.join("data"),
            profiles: root.join("icc"),
            recovery: root.join("restore"),
        };
        let state = PanelState {
            preset: 1,
            brightness: 50,
            contrast: 75,
            gains: [100; 3],
        };
        for name in [setup::BEFORE, "Day", "Night"] {
            setup::add(&dirs.data, Setup::new(name, States::from([("A".into(), state)]))).unwrap();
        }
        let (mut app, _) = App::init(Core::default(), Flags { demo: true });
        app.dirs = Some(dirs);
        app.reload_history();
        (app, Temp(root))
    }

    fn names(app: &App) -> Vec<&str> {
        app.setups.iter().map(|s| s.name.as_str()).collect()
    }

    fn kept(app: &App) -> Vec<String> {
        setup::removed(&app.dirs.as_ref().unwrap().data)
    }

    #[test]
    fn a_setup_is_deleted_at_once_and_undo_brings_back_all_of_them() {
        let (mut app, _temp) = app("undo");
        let _ = app.update(Message::AskRemoveSetup(1));
        let _ = app.update(Message::AskRemoveSetup(1));
        assert!(app.removing.is_none(), "no question");
        assert_eq!(app.undo.as_deref(), Some("2 setups deleted"));
        assert_eq!(names(&app), [setup::BEFORE]);

        let _ = app.update(Message::UndoRemove);
        assert_eq!(names(&app), [setup::BEFORE, "Day", "Night"]);
        assert!(kept(&app).is_empty());
    }

    #[test]
    fn a_deletion_becomes_final_when_its_own_time_is_up_or_the_toast_is_closed() {
        let (mut app, _temp) = app("expiry");
        let _ = app.update(Message::AskRemoveSetup(1));
        let first = app.removal_number;
        let _ = app.update(Message::AskRemoveSetup(1));
        let _ = app.update(Message::RemovalExpired(first));
        assert_eq!(kept(&app), ["Day", "Night"], "an older toast's timer is ignored");
        let _ = app.update(Message::RemovalExpired(app.removal_number));
        assert!(kept(&app).is_empty());
        assert!(app.undo.is_none());

        let (mut app, _temp) = self::app("closed");
        let _ = app.update(Message::AskRemoveSetup(1));
        let _ = app.update(Message::CloseToast);
        assert!(kept(&app).is_empty());
    }

    #[test]
    fn a_deletion_from_before_the_app_closed_is_offered_again() {
        let (mut app, _temp) = app("reopened");
        setup::set_aside(&app.dirs.as_ref().unwrap().data, "Day").unwrap();
        let _ = app.offer_undo();
        assert_eq!(app.undo.as_deref(), Some("Deleted “Day”"));
    }

    #[test]
    fn the_setup_from_before_is_asked_about_and_escape_keeps_it() {
        let (mut app, _temp) = app("before");
        let _ = app.update(Message::AskRemoveSetup(0));
        assert_eq!(app.removing.as_deref(), Some(setup::BEFORE));
        assert_eq!(names(&app).len(), 3);
        let _ = app.on_escape();
        assert!(app.removing.is_none());
        assert_eq!(names(&app).len(), 3);

        let _ = app.update(Message::AskRemoveSetup(0));
        let _ = app.update(Message::RemoveSetup(true));
        assert_eq!(names(&app), ["Day", "Night"]);
        assert!(kept(&app).is_empty(), "this one is gone for good");
    }
}
