//! The full-screen patch the meter reads, on one chosen output. Color reaches the meter
//! wherever it hangs. A small caption along the bottom edge carries instructions and
//! progress, because the patch can cover the only display there is.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, anyhow};
use cosmic_text::{Align, Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache};
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure,
};
use smithay_client_toolkit::shell::xdg::XdgShell;
use smithay_client_toolkit::shell::xdg::window::{Window, WindowConfigure, WindowDecorations, WindowHandler};
use smithay_client_toolkit::shm::slot::SlotPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{
    delegate_compositor, delegate_keyboard, delegate_layer, delegate_output, delegate_registry, delegate_seat,
    delegate_shm, delegate_xdg_shell, delegate_xdg_window, registry_handlers,
};
use wayland_client::globals::{GlobalList, registry_queue_init};
use wayland_client::protocol::{wl_keyboard, wl_output, wl_seat, wl_shm, wl_surface};
use wayland_client::{Connection, QueueHandle, delegate_noop};
use wayland_protocols::wp::idle_inhibit::zv1::client::{
    zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1, zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1,
};
use wayland_protocols::wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter};

use crate::progress::Progress;
use crate::{APP_ID, window};

const REPLY_LIMIT: Duration = Duration::from_secs(5);
/// How often the bar and the time left are drawn again.
const REDRAW: Duration = Duration::from_secs(1);
/// Height of the strip along the bottom edge that the caption stays in, of the whole.
const CAPTION: f32 = 0.07;

/// What the patch screen shows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Scene {
    pub rgb: [u8; 3],
    pub title: String,
    pub detail: String,
    /// Drawn as a bar and the time left, which keep moving while the scene is shown.
    pub progress: Option<Progress>,
}

enum Request {
    Show(Scene, Sender<()>),
    Close,
}

pub struct PatchScreen {
    requests: Sender<Request>,
    failure: Arc<Mutex<Option<String>>>,
    enter: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl PatchScreen {
    /// Covers the output named `connector`, after sending the app's own window to another one
    /// where the compositor allows it. Esc on it sets `cancel`.
    pub fn open(connector: &str, cancel: Arc<AtomicBool>) -> Result<Self> {
        let (requests, inbox) = channel();
        let failure = Arc::new(Mutex::new(None));
        let enter = Arc::new(AtomicBool::new(false));
        let keys = Keys {
            escape: cancel,
            enter: enter.clone(),
        };
        let (name, report) = (connector.to_string(), failure.clone());
        let thread = thread::spawn(move || {
            if let Err(e) = window::move_off(APP_ID, &name) {
                eprintln!("{:?} cannot move the window off {name}: {e:#}", SystemTime::now());
            }
            if let Err(e) = run(&name, inbox, keys)
                && let Ok(mut f) = report.lock()
            {
                *f = Some(format!("{e:#}"));
            }
        });
        Ok(Self {
            requests,
            failure,
            enter,
            thread: Some(thread),
        })
    }

    /// Whether Enter was pressed since this was last asked.
    pub fn enter_pressed(&self) -> bool {
        self.enter.swap(false, Ordering::Relaxed)
    }

    /// Returns once the compositor has drawn the scene.
    pub fn show(&self, scene: Scene) -> Result<()> {
        let (done, shown) = channel();
        let sent = self.requests.send(Request::Show(scene, done));
        if sent.is_ok() && shown.recv_timeout(REPLY_LIMIT).is_ok() {
            return Ok(());
        }
        let why = self.failure.lock().ok().and_then(|f| f.clone());
        Err(anyhow!(
            why.unwrap_or_else(|| "the display did not draw the patch".into())
        ))
    }
}

impl Drop for PatchScreen {
    fn drop(&mut self) {
        let _ = self.requests.send(Request::Close);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Flags set by key presses on the patch.
struct Keys {
    escape: Arc<AtomicBool>,
    enter: Arc<AtomicBool>,
}

/// The surface the patch is drawn on, kept alive while it is shown.
enum Cover {
    Layer(LayerSurface),
    /// COSMIC gives sandboxed apps no layer shell, so in a Flatpak this is a full-screen window.
    Window(Window),
}

impl Cover {
    fn surface(&self) -> &wl_surface::WlSurface {
        match self {
            Self::Layer(l) => l.wl_surface(),
            Self::Window(w) => w.wl_surface(),
        }
    }
}

struct App {
    registry: RegistryState,
    outputs: OutputState,
    seats: SeatState,
    shm: Shm,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    /// Key presses come here.
    focused: bool,
    keys: Keys,
    /// Logical size, once the compositor has given one.
    size: Option<(u32, u32)>,
    /// The output's logical size, for a window the compositor gives no size.
    fallback_size: Option<(i32, i32)>,
    closed: bool,
    /// Frames the compositor has yet to draw, oldest first, with who waits for each.
    waiting: VecDeque<Option<Sender<()>>>,
}

impl App {
    fn new(globals: &GlobalList, qh: &QueueHandle<Self>, keys: Keys) -> Result<Self> {
        Ok(Self {
            registry: RegistryState::new(globals),
            outputs: OutputState::new(globals, qh),
            seats: SeatState::new(globals, qh),
            shm: Shm::bind(globals, qh)?,
            keyboard: None,
            focused: false,
            keys,
            size: None,
            fallback_size: None,
            closed: false,
            waiting: VecDeque::new(),
        })
    }
}

fn run(connector: &str, inbox: Receiver<Request>, keys: Keys) -> Result<()> {
    let conn = Connection::connect_to_env().context("no Wayland session")?;
    let (globals, mut queue) = registry_queue_init::<App>(&conn)?;
    let qh = queue.handle();
    let compositor = CompositorState::bind(&globals, &qh)?;
    let viewporter: WpViewporter = globals
        .bind(&qh, 1..=1, ())
        .context("the compositor has no viewporter")?;
    let inhibit: Option<ZwpIdleInhibitManagerV1> = globals.bind(&qh, 1..=1, ()).ok();
    let mut app = App::new(&globals, &qh, keys)?;
    queue.roundtrip(&mut app)?;
    queue.roundtrip(&mut app)?;

    let (output, pixels) = app
        .outputs
        .outputs()
        .find_map(|o| {
            let info = app.outputs.info(&o)?;
            let mode = info.modes.iter().find(|m| m.current)?.dimensions;
            (info.name.as_deref() == Some(connector)).then_some((o, mode))
        })
        .with_context(|| format!("no output named {connector}"))?;

    // With another display in use, the keyboard stays with whatever the user does there.
    let shares_keyboard = app.outputs.outputs().count() > 1;
    let surface = compositor.create_surface(&qh);
    let viewport = viewporter.get_viewport(&surface, &qh, ());
    let inhibitor = inhibit.as_ref().map(|m| m.create_inhibitor(&surface, &qh, ()));
    let cover = match LayerShell::bind(&globals, &qh) {
        Ok(layers) => {
            let name = Some("meridian-patch");
            let layer = layers.create_layer_surface(&qh, surface, Layer::Overlay, name, Some(&output));
            layer.set_anchor(Anchor::all());
            layer.set_exclusive_zone(-1);
            layer.set_keyboard_interactivity(if shares_keyboard {
                KeyboardInteractivity::None
            } else {
                KeyboardInteractivity::Exclusive
            });
            layer.commit();
            Cover::Layer(layer)
        }
        Err(_) => {
            app.fallback_size = app.outputs.info(&output).and_then(|i| i.logical_size);
            let shell = XdgShell::bind(&globals, &qh).context("the compositor has no xdg shell")?;
            let window = shell.create_window(surface, WindowDecorations::None, &qh);
            window.set_title("Meridian");
            window.set_app_id(APP_ID);
            window.set_fullscreen(Some(&output));
            window.commit();
            Cover::Window(window)
        }
    };

    let asks_for_click = shares_keyboard && matches!(cover, Cover::Layer(_));
    let mut painter = Painter::new();
    let mut takes_clicks: Option<LayerSurface> = None;
    let mut pool: Option<SlotPool> = None;
    let mut next: Option<(Scene, Option<Sender<()>>)> = None;
    // What is drawn, when, and whether its caption counts on the keyboard.
    let mut showing: Option<(Scene, Instant, bool)> = None;
    loop {
        match inbox.try_recv() {
            Ok(Request::Show(scene, done)) => next = Some((scene, Some(done))),
            Err(TryRecvError::Empty) => {}
            Ok(Request::Close) | Err(TryRecvError::Disconnected) => break,
        }
        if app.waiting.is_empty()
            && next.is_none()
            && let Some((scene, drawn, focused)) = &showing
            && (*focused != app.focused || (scene.progress.is_some() && drawn.elapsed() >= REDRAW))
        {
            next = Some((scene.clone(), None));
        }
        // Nothing can be drawn until the compositor has given a size.
        if let Some((lw, lh)) = app.size
            && let Some((scene, done)) = next.take()
        {
            // A rotated output's mode is still given unrotated.
            let turned = (lw > lh) != (pixels.0 > pixels.1);
            let (w, h) = if turned { (pixels.1, pixels.0) } else { pixels };
            let bytes = (w * h * 4) as usize;
            let pool = match &mut pool {
                Some(p) => p,
                None => pool.insert(SlotPool::new(bytes * 2, &app.shm)?),
            };
            let (buffer, canvas) = pool.create_buffer(w, h, w * 4, wl_shm::Format::Xrgb8888)?;
            let mut captioned = scene.clone();
            if asks_for_click && !app.focused && !scene.detail.is_empty() {
                captioned.detail = format!("Click here to use the keyboard: {}", scene.detail);
            }
            painter.paint(canvas, w as usize, h as usize, &captioned);
            let surface = cover.surface();
            viewport.set_destination(lw as i32, lh as i32);
            buffer.attach_to(surface)?;
            surface.damage_buffer(0, 0, w, h);
            surface.frame(&qh, surface.clone());
            surface.commit();
            app.waiting.push_back(done);
            // Asked for only once the patch is up: compositors focus a new surface that takes
            // keys, but one already shown only when it is clicked.
            if showing.is_none()
                && shares_keyboard
                && let Cover::Layer(layer) = &cover
            {
                takes_clicks = Some(layer.clone());
            }
            showing = Some((scene, Instant::now(), app.focused));
        }
        if app.waiting.is_empty()
            && let Some(layer) = takes_clicks.take()
        {
            layer.set_keyboard_interactivity(KeyboardInteractivity::OnDemand);
            layer.commit();
        }
        // Waits at most 10 ms for the compositor, so requests are never left long.
        queue.flush()?;
        if let Some(guard) = queue.prepare_read() {
            wait_readable(guard.connection_fd(), 10);
            match guard.read() {
                Ok(_) => {}
                Err(wayland_client::backend::WaylandError::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e.into()),
            }
        }
        queue.dispatch_pending(&mut app)?;
        if app.closed {
            return Err(anyhow!("the display went away"));
        }
    }
    if let Some(i) = inhibitor {
        i.destroy();
    }
    viewport.destroy();
    drop(cover);
    conn.roundtrip()?;
    Ok(())
}

fn wait_readable(fd: std::os::fd::BorrowedFd<'_>, millis: i64) {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let limit = Timespec {
        tv_sec: 0,
        tv_nsec: millis * 1_000_000,
    };
    let _ = poll(&mut [PollFd::new(&fd, PollFlags::IN)], Some(&limit));
}

/// Draws scenes into XRGB8888 pixels.
struct Painter {
    fonts: FontSystem,
    glyphs: SwashCache,
}

fn set(canvas: &mut [u8], w: usize, x: usize, y: usize, rgb: [u8; 3]) {
    let at = (y * w + x) * 4;
    if let Some(px) = canvas.get_mut(at..at + 4) {
        px.copy_from_slice(&[rgb[2], rgb[1], rgb[0], 0xFF]);
    }
}

/// Readable on `ground`, and close enough to it to add little light of its own.
fn caption_color(ground: [u8; 3]) -> [u8; 3] {
    let [r, g, b] = ground.map(f32::from);
    if 0.2126 * r + 0.7152 * g + 0.0722 * b > 90.0 {
        ground.map(|c| (f32::from(c) * 0.55) as u8)
    } else {
        ground.map(|c| c.saturating_add(0x50))
    }
}

impl Painter {
    fn new() -> Self {
        Self {
            fonts: FontSystem::new(),
            glyphs: SwashCache::new(),
        }
    }

    fn paint(&mut self, canvas: &mut [u8], w: usize, h: usize, scene: &Scene) {
        let [r, g, b] = scene.rgb;
        canvas
            .chunks_exact_mut(4)
            .for_each(|p| p.copy_from_slice(&[b, g, r, 0xFF]));
        let ink = caption_color(scene.rgb);
        let strip = h as f32 * CAPTION;
        let top = h as f32 - strip;
        let now = Instant::now();
        let left = scene.progress.map(|p| p.left_words(now)).unwrap_or_default();
        let caption = [scene.title.as_str(), &left, scene.detail.as_str()]
            .into_iter()
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join(". ");
        // Letters are about half as wide as they are tall, so this keeps it on one line.
        let widest = w as f32 * 0.95 / (caption.chars().count().max(1) as f32 * 0.6);
        let size = (strip * 0.3).min(widest);
        self.text(canvas, (w, h), &caption, top + strip * 0.15, size, (scene.rgb, ink));
        if let Some(done) = scene.progress.map(|p| p.fraction(now)) {
            let (left, wide) = (w * 3 / 8, w / 4);
            let filled = left + (wide as f32 * done.clamp(0.0, 1.0)) as usize;
            let y0 = (top + strip * 0.7) as usize;
            let thick = (strip * 0.06).max(2.0) as usize;
            for x in left..left + wide {
                // The rest of the bar is a thin line.
                let thick = if x < filled { thick } else { 1 };
                (y0..y0 + thick).for_each(|y| set(canvas, w, x, y, ink));
            }
        }
    }

    fn text(
        &mut self,
        canvas: &mut [u8],
        (w, h): (usize, usize),
        text: &str,
        top: f32,
        size: f32,
        (ground, ink): ([u8; 3], [u8; 3]),
    ) {
        let mut buffer = Buffer::new(&mut self.fonts, Metrics::new(size, size * 1.3));
        buffer.set_size(&mut self.fonts, Some(w as f32), None);
        let attrs = Attrs::new().family(Family::SansSerif);
        buffer.set_text(&mut self.fonts, text, &attrs, Shaping::Advanced);
        for line in &mut buffer.lines {
            line.set_align(Some(Align::Center));
        }
        buffer.shape_until_scroll(&mut self.fonts, false);
        let white = Color::rgb(0xFF, 0xFF, 0xFF);
        buffer.draw(&mut self.fonts, &mut self.glyphs, white, |x, y, gw, gh, color| {
            let cover = f32::from(color.a()) / 255.0;
            let mix = |i: usize| (f32::from(ground[i]) * (1.0 - cover) + f32::from(ink[i]) * cover) as u8;
            for dy in 0..gh as i32 {
                for dx in 0..gw as i32 {
                    let (px, py) = (x + dx, top as i32 + y + dy);
                    if px >= 0 && (px as usize) < w && py >= 0 && (py as usize) < h && cover > 0.0 {
                        set(canvas, w, px as usize, py as usize, [mix(0), mix(1), mix(2)]);
                    }
                }
            }
        });
    }
}

impl CompositorHandler for App {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: i32) {}
    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {
        if let Some(Some(done)) = self.waiting.pop_front() {
            let _ = done.send(());
        }
    }
    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl LayerShellHandler for App {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        self.closed = true;
    }
    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _: u32,
    ) {
        self.size = Some(configure.new_size);
    }
}

impl WindowHandler for App {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window) {
        self.keys.escape.store(true, Ordering::Relaxed);
    }
    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window, configure: WindowConfigure, _: u32) {
        self.size = match configure.new_size {
            (Some(w), Some(h)) => Some((w.get(), h.get())),
            _ => self
                .fallback_size
                .map(|(w, h)| (w as u32, h as u32))
                .or(Some((1920, 1080))),
        };
    }
}

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl SeatHandler for App {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seats
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat, what: Capability) {
        if what == Capability::Keyboard && self.keyboard.is_none() {
            self.keyboard = self.seats.get_keyboard(qh, &seat, None).ok();
        }
    }
    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat, what: Capability) {
        if what == Capability::Keyboard
            && let Some(k) = self.keyboard.take()
        {
            k.release();
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl KeyboardHandler for App {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
        _: &[u32],
        _: &[Keysym],
    ) {
        self.focused = true;
    }
    fn leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
    ) {
        self.focused = false;
    }
    fn press_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, key: KeyEvent) {
        match key.keysym {
            Keysym::Escape => self.keys.escape.store(true, Ordering::Relaxed),
            Keysym::Return | Keysym::KP_Enter => self.keys.enter.store(true, Ordering::Relaxed),
            _ => {}
        }
    }
    fn repeat_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: KeyEvent) {}
    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: KeyEvent) {
    }
    fn update_modifiers(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: u32,
        _: Modifiers,
        _: RawModifiers,
        _: u32,
    ) {
    }
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState, SeatState];
}

delegate_compositor!(App);
delegate_output!(App);
delegate_shm!(App);
delegate_seat!(App);
delegate_keyboard!(App);
delegate_layer!(App);
delegate_xdg_shell!(App);
delegate_xdg_window!(App);
delegate_registry!(App);
delegate_noop!(App: WpViewporter);
delegate_noop!(App: WpViewport);
delegate_noop!(App: ZwpIdleInhibitManagerV1);
delegate_noop!(App: ZwpIdleInhibitorV1);

/// Where a display stands on the desk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Desk {
    /// Top left corner, and width and height, in the desktop's own units.
    pub at: (i32, i32),
    pub extent: (u32, u32),
    /// Width and height in millimeters, as the display is turned. Some displays do not tell.
    pub size: Option<(u32, u32)>,
}

/// Every output by connector, as the desktop arranges them. Empty when it cannot be asked.
pub fn desk() -> Vec<(String, Desk)> {
    ask_desk().unwrap_or_default()
}

fn ask_desk() -> Result<Vec<(String, Desk)>> {
    let conn = Connection::connect_to_env()?;
    let (globals, mut queue) = registry_queue_init::<App>(&conn)?;
    let mut app = App::new(
        &globals,
        &queue.handle(),
        Keys {
            escape: Arc::default(),
            enter: Arc::default(),
        },
    )?;
    queue.roundtrip(&mut app)?;
    queue.roundtrip(&mut app)?;
    let found = app.outputs.outputs().filter_map(|o| {
        let info = app.outputs.info(&o)?;
        let both = |(w, h): (i32, i32)| Some((u32::try_from(w).ok()?, u32::try_from(h).ok()?));
        let extent = both(info.logical_size?)?;
        let size = both(info.physical_size).filter(|(w, h)| *w > 0 && *h > 0);
        let turned = |(w, h): (u32, u32)| (extent.0 > extent.1) != (w > h);
        let desk = Desk {
            at: info.logical_position.unwrap_or(info.location),
            extent,
            size: size.map(|(w, h)| if turned((w, h)) { (h, w) } else { (w, h) }),
        };
        Some((info.name?, desk))
    });
    Ok(found.collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::progress::{Later, Pace, Work};

    fn at(canvas: &[u8], w: usize, x: usize, y: usize) -> [u8; 3] {
        let i = (y * w + x) * 4;
        [canvas[i + 2], canvas[i + 1], canvas[i]]
    }

    #[test]
    fn color_fills_all_but_a_readable_caption_strip() {
        let (w, h) = (640, 360);
        for rgb in [[10, 200, 30], [0, 0, 0], [255, 255, 255], [0, 0, 255]] {
            let mut canvas = vec![0u8; w * h * 4];
            let scene = Scene {
                rgb,
                title: "Measuring".into(),
                detail: "Esc stops".into(),
                progress: Some(Pace::default().next(Instant::now(), Work::Fixed(60.0), Later::default())),
            };
            Painter::new().paint(&mut canvas, w, h, &scene);
            let strip = (h as f32 * (1.0 - CAPTION)) as usize;
            for y in 0..strip {
                for x in 0..w {
                    assert_eq!(at(&canvas, w, x, y), rgb, "({x},{y})");
                }
            }
            let contrast = (strip..h)
                .flat_map(|y| (0..w).map(move |x| (x, y)))
                .map(|(x, y)| {
                    (0..3)
                        .map(|c| at(&canvas, w, x, y)[c].abs_diff(rgb[c]))
                        .max()
                        .unwrap_or(0)
                })
                .max();
            assert!(contrast >= Some(0x50), "caption on {rgb:?}: {contrast:?}");
        }
    }
}
