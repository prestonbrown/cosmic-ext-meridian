//! The full-screen patch the meter reads, on one chosen output. It carries its own
//! instructions and progress, because it can cover the only display there is.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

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
use smithay_client_toolkit::shm::slot::SlotPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{
    delegate_compositor, delegate_keyboard, delegate_layer, delegate_output, delegate_registry, delegate_seat,
    delegate_shm, registry_handlers,
};
use wayland_client::globals::registry_queue_init;
use wayland_client::protocol::{wl_keyboard, wl_output, wl_seat, wl_shm, wl_surface};
use wayland_client::{Connection, QueueHandle, delegate_noop};
use wayland_protocols::wp::idle_inhibit::zv1::client::{
    zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1, zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1,
};
use wayland_protocols::wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter};

const REPLY_LIMIT: Duration = Duration::from_secs(5);
/// Dim enough that its light does not reach the meter.
const TEXT: Color = Color::rgb(0x70, 0x70, 0x70);

/// What the patch screen shows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Scene {
    pub rgb: [u8; 3],
    /// Color the whole screen instead of the center square.
    pub fill: bool,
    /// Mark where the meter goes.
    pub ring: bool,
    pub title: String,
    pub detail: String,
    /// 0 to 1, drawn as a bar.
    pub progress: Option<f32>,
}

enum Request {
    Show(Scene, Sender<()>),
    Close,
}

pub struct PatchScreen {
    requests: Sender<Request>,
    failure: Arc<Mutex<Option<String>>>,
    thread: Option<JoinHandle<()>>,
}

impl PatchScreen {
    /// Covers the output named `connector`. Esc on it sets `cancel`.
    pub fn open(connector: &str, cancel: Arc<AtomicBool>) -> Result<Self> {
        let (requests, inbox) = channel();
        let failure = Arc::new(Mutex::new(None));
        let (name, report) = (connector.to_string(), failure.clone());
        let thread = thread::spawn(move || {
            if let Err(e) = run(&name, inbox, cancel)
                && let Ok(mut f) = report.lock()
            {
                *f = Some(format!("{e:#}"));
            }
        });
        Ok(Self {
            requests,
            failure,
            thread: Some(thread),
        })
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

struct App {
    registry: RegistryState,
    outputs: OutputState,
    seats: SeatState,
    shm: Shm,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    cancel: Arc<AtomicBool>,
    /// Logical size, once the compositor has given one.
    size: Option<(u32, u32)>,
    closed: bool,
    waiting: Option<Sender<()>>,
}

fn run(connector: &str, inbox: Receiver<Request>, cancel: Arc<AtomicBool>) -> Result<()> {
    let conn = Connection::connect_to_env().context("no Wayland session")?;
    let (globals, mut queue) = registry_queue_init::<App>(&conn)?;
    let qh = queue.handle();
    let compositor = CompositorState::bind(&globals, &qh)?;
    let layers = LayerShell::bind(&globals, &qh).context("the compositor has no layer shell")?;
    let viewporter: WpViewporter = globals
        .bind(&qh, 1..=1, ())
        .context("the compositor has no viewporter")?;
    let inhibit: Option<ZwpIdleInhibitManagerV1> = globals.bind(&qh, 1..=1, ()).ok();
    let mut app = App {
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &qh),
        seats: SeatState::new(&globals, &qh),
        shm: Shm::bind(&globals, &qh)?,
        keyboard: None,
        cancel,
        size: None,
        closed: false,
        waiting: None,
    };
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

    let surface = compositor.create_surface(&qh);
    let viewport = viewporter.get_viewport(&surface, &qh, ());
    let inhibitor = inhibit.as_ref().map(|m| m.create_inhibitor(&surface, &qh, ()));
    let layer = layers.create_layer_surface(&qh, surface, Layer::Overlay, Some("meridian-patch"), Some(&output));
    layer.set_anchor(Anchor::all());
    layer.set_exclusive_zone(-1);
    layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
    layer.commit();
    while app.size.is_none() {
        queue.blocking_dispatch(&mut app)?;
    }

    let mut painter = Painter::new();
    let mut pool: Option<SlotPool> = None;
    loop {
        match inbox.try_recv() {
            Ok(Request::Show(scene, done)) => {
                let (lw, lh) = app.size.unwrap_or_default();
                // A rotated output's mode is still given unrotated.
                let turned = (lw > lh) != (pixels.0 > pixels.1);
                let (w, h) = if turned { (pixels.1, pixels.0) } else { pixels };
                let bytes = (w * h * 4) as usize;
                let pool = match &mut pool {
                    Some(p) => p,
                    None => pool.insert(SlotPool::new(bytes * 2, &app.shm)?),
                };
                let (buffer, canvas) = pool.create_buffer(w, h, w * 4, wl_shm::Format::Xrgb8888)?;
                painter.paint(canvas, w as usize, h as usize, &scene);
                let surface = layer.wl_surface();
                viewport.set_destination(lw as i32, lh as i32);
                buffer.attach_to(surface)?;
                surface.damage_buffer(0, 0, w, h);
                surface.frame(&qh, surface.clone());
                app.waiting = Some(done);
                layer.commit();
            }
            Err(TryRecvError::Empty) => {}
            Ok(Request::Close) | Err(TryRecvError::Disconnected) => break,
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
    drop(layer);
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

/// The square the meter reads: left, top and side.
fn square(w: usize, h: usize) -> (usize, usize, usize) {
    let side = w.min(h) * 6 / 10;
    ((w - side) / 2, (h - side) / 2, side)
}

impl Painter {
    fn new() -> Self {
        Self {
            fonts: FontSystem::new(),
            glyphs: SwashCache::new(),
        }
    }

    fn paint(&mut self, canvas: &mut [u8], w: usize, h: usize, scene: &Scene) {
        let pixel = |rgb: [u8; 3]| [rgb[2], rgb[1], rgb[0], 0xFF];
        let ground = pixel(if scene.fill { scene.rgb } else { [0, 0, 0] });
        canvas.chunks_exact_mut(4).for_each(|p| p.copy_from_slice(&ground));
        if scene.fill {
            return;
        }
        let (left, top, side) = square(w, h);
        let patch = pixel(scene.rgb);
        for row in canvas.chunks_exact_mut(w * 4).skip(top).take(side) {
            row[left * 4..(left + side) * 4]
                .chunks_exact_mut(4)
                .for_each(|p| p.copy_from_slice(&patch));
        }
        if scene.ring {
            ring(canvas, w, h, side as f32 * 0.3, h as f32 / 270.0);
        }
        let unit = h as f32 / 1080.0;
        let below = (top + side) as f32;
        self.text(canvas, w, h, &scene.title, below + 36.0 * unit, 34.0 * unit);
        self.text(canvas, w, h, &scene.detail, below + 86.0 * unit, 20.0 * unit);
        if let Some(done) = scene.progress {
            let y0 = (below + 134.0 * unit) as usize;
            let filled = left + (side as f32 * done.clamp(0.0, 1.0)) as usize;
            for y in y0..y0 + (6.0 * unit).max(2.0) as usize {
                for x in left..left + side {
                    set(canvas, w, x, y, if x < filled { [0x70; 3] } else { [0x20; 3] });
                }
            }
        }
    }

    fn text(&mut self, canvas: &mut [u8], w: usize, h: usize, text: &str, top: f32, size: f32) {
        if text.is_empty() {
            return;
        }
        let mut buffer = Buffer::new(&mut self.fonts, Metrics::new(size, size * 1.3));
        buffer.set_size(&mut self.fonts, Some(w as f32), None);
        let attrs = Attrs::new().family(Family::SansSerif);
        buffer.set_text(&mut self.fonts, text, &attrs, Shaping::Advanced);
        for line in &mut buffer.lines {
            line.set_align(Some(Align::Center));
        }
        buffer.shape_until_scroll(&mut self.fonts, false);
        buffer.draw(&mut self.fonts, &mut self.glyphs, TEXT, |x, y, gw, gh, color| {
            let shade = |c: u8| (u16::from(c) * u16::from(color.a()) / 255) as u8;
            let rgb = [shade(color.r()), shade(color.g()), shade(color.b())];
            for dy in 0..gh as i32 {
                for dx in 0..gw as i32 {
                    let (px, py) = (x + dx, top as i32 + y + dy);
                    if px >= 0 && (px as usize) < w && py >= 0 && (py as usize) < h && color.a() > 0 {
                        set(canvas, w, px as usize, py as usize, rgb);
                    }
                }
            }
        });
    }
}

fn ring(canvas: &mut [u8], w: usize, h: usize, radius: f32, thickness: f32) {
    let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
    let reach = radius + thickness;
    for y in (cy - reach).max(0.0) as usize..((cy + reach) as usize + 1).min(h) {
        for x in (cx - reach).max(0.0) as usize..((cx + reach) as usize + 1).min(w) {
            let d = (x as f32 + 0.5 - cx).hypot(y as f32 + 0.5 - cy);
            if (d - radius).abs() <= thickness / 2.0 {
                set(canvas, w, x, y, [0x60, 0x60, 0x60]);
            }
        }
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
        if let Some(done) = self.waiting.take() {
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
    }
    fn leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_keyboard::WlKeyboard,
        _: &wl_surface::WlSurface,
        _: u32,
    ) {
    }
    fn press_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, key: KeyEvent) {
        if key.keysym == Keysym::Escape {
            self.cancel.store(true, Ordering::Relaxed);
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
delegate_registry!(App);
delegate_noop!(App: WpViewporter);
delegate_noop!(App: WpViewport);
delegate_noop!(App: ZwpIdleInhibitManagerV1);
delegate_noop!(App: ZwpIdleInhibitorV1);

#[cfg(test)]
mod tests {
    use super::*;

    fn at(canvas: &[u8], w: usize, x: usize, y: usize) -> [u8; 3] {
        let i = (y * w + x) * 4;
        [canvas[i + 2], canvas[i + 1], canvas[i]]
    }

    #[test]
    fn patch_color_fills_the_center_and_text_stays_outside_it() {
        let (w, h) = (640, 360);
        let mut canvas = vec![0u8; w * h * 4];
        let scene = Scene {
            rgb: [10, 200, 30],
            title: "Measuring".into(),
            detail: "Esc to stop".into(),
            progress: Some(0.5),
            ..Scene::default()
        };
        Painter::new().paint(&mut canvas, w, h, &scene);
        let (left, top, side) = square(w, h);
        for y in top..top + side {
            for x in left..left + side {
                assert_eq!(at(&canvas, w, x, y), [10, 200, 30], "({x},{y})");
            }
        }
        assert_eq!(at(&canvas, w, left - 1, h / 2), [0, 0, 0]);
        let lit_below = (top + side..h).any(|y| (0..w).any(|x| at(&canvas, w, x, y) != [0, 0, 0]));
        assert!(lit_below, "no text or progress drawn");
    }
}
