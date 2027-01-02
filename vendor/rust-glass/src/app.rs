//! Window host: event loop, surface, clipboard, input method and the bridge
//! to screen readers. Draws only when something changes; an idle window uses
//! no CPU or GPU time.

use std::collections::VecDeque;
use std::io::Write as _;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use winit::application::ApplicationHandler;
use winit::dpi::{LogicalPosition, LogicalSize, PhysicalSize};
use winit::event::{ElementState, Ime, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key as WKey, NamedKey};
use winit::window::Theme as WinitTheme;
use winit::window::{CursorIcon, Window, WindowId};

use crate::color::Color;
use crate::context::{Context, Cursor, HostCommand, ImageUpload, Waker};
use crate::geometry::{Rect, vec2};
pub use crate::gpu::{FrameStats, Quality};
use crate::gpu::{Gpu, Renderer};
use crate::input::{Event, Key, Modifiers};

/// Timings of recent frames, passed to [`App::update`].
///
/// `ui_ms`, `encode_ms`, `interval_ms` and `gpu.gpu_ms` are smoothed over
/// many frames, which suits a readout. To find a hitch, look at [`Self::last`]
/// and [`Self::peak`], or set the environment variable `RUST_GLASS_TRACE` to a
/// file name to have startup stages and every frame written there.
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameInfo {
    /// Time spent in UI code and building the draw list, in milliseconds.
    pub ui_ms: f32,
    /// Time spent sending the frame to the GPU, in milliseconds.
    pub encode_ms: f32,
    /// What the renderer did.
    pub gpu: FrameStats,
    /// Time between frames while animating, in milliseconds.
    pub interval_ms: f32,
    /// The last frame, not smoothed.
    pub last: FrameTimes,
    /// The slowest values of the frames in the last two seconds.
    pub peak: FrameTimes,
}

/// Timings of one frame, or the largest of several. See [`FrameInfo`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FrameTimes {
    /// Time in UI code and building the draw list, in milliseconds.
    pub ui_ms: f32,
    /// Time sending the frame to the GPU, in milliseconds.
    pub encode_ms: f32,
    /// GPU time in milliseconds, where the GPU can measure it. The GPU
    /// reports it a frame or two late.
    pub gpu_ms: Option<f32>,
    /// Time since the frame before, in milliseconds. 0 after an idle gap.
    pub interval_ms: f32,
}

impl FrameTimes {
    fn max(self, o: FrameTimes) -> FrameTimes {
        FrameTimes {
            ui_ms: self.ui_ms.max(o.ui_ms),
            encode_ms: self.encode_ms.max(o.encode_ms),
            gpu_ms: match (self.gpu_ms, o.gpu_ms) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            },
            interval_ms: self.interval_ms.max(o.interval_ms),
        }
    }
}

/// The largest timings of the last two seconds.
#[derive(Default)]
pub(crate) struct Peaks(VecDeque<(f64, FrameTimes)>);

impl Peaks {
    pub(crate) fn add(&mut self, time: f64, t: FrameTimes) -> FrameTimes {
        self.0.push_back((time, t));
        while self.0.front().is_some_and(|(at, _)| time - at > 2.0) {
            self.0.pop_front();
        }
        self.0.iter().fold(FrameTimes::default(), |m, (_, t)| m.max(*t))
    }
}

/// Your application. [`run`] calls it to draw each frame.
pub trait App {
    /// Called once, before the first frame. Load images here.
    fn setup(&mut self, _ctx: &mut Context) {}
    /// Describes the whole interface for this frame. Runs only when something
    /// changed or an animation is running.
    fn update(&mut self, ctx: &mut Context, info: &FrameInfo);
    /// Called when a file is dropped on the window.
    fn file_dropped(&mut self, _ctx: &mut Context, _path: &std::path::Path) {}
    /// Called when the user closes the window. Return `false` to keep the
    /// app running, for example after hiding the window with
    /// [`Context::hide_window`] to keep it in the tray.
    fn close_requested(&mut self, _ctx: &mut Context) -> bool {
        true
    }
    /// Called once with the window, after it is created and before it is
    /// shown. It gives the platform handle for calls rust-glass does not make
    /// itself, through `winit::raw_window_handle::HasWindowHandle`.
    fn window_created(&mut self, _window: &winit::window::Window) {}
}

/// An image for the window and the task bar, in RGBA order with 8 bits per
/// channel.
#[derive(Clone, Debug)]
pub struct WindowIcon {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// The pixels, row by row.
    pub rgba: Vec<u8>,
}

/// Settings of the window opened by [`run`].
#[derive(Clone, Debug)]
pub struct Options {
    /// Window title.
    pub title: String,
    /// Initial size in points. The window is made smaller if the screen is.
    pub size: (f32, f32),
    /// Smallest size in points.
    pub min_size: (f32, f32),
    /// Wait for the display refresh before showing a frame.
    pub vsync: bool,
    /// Prefer the integrated GPU on machines with two.
    pub low_power: bool,
    /// Show the window once the first frame is ready. With `false` the app
    /// starts hidden and shows it with [`Context::show_window`].
    pub visible: bool,
    /// Icon of the window and the task bar. Windows and X11 only.
    pub icon: Option<WindowIcon>,
    /// The title bar follows [`Theme::dark`](crate::Theme::dark): a dark
    /// title bar on a dark theme.
    pub title_bar_follows_theme: bool,
    /// Title bar background for the light and the dark theme. Windows 11
    /// only; elsewhere the system draws the title bar.
    pub title_bar_colors: Option<[Color; 2]>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            title: "rust-glass".into(),
            size: (1180.0, 780.0),
            min_size: (480.0, 360.0),
            vsync: true,
            low_power: true,
            visible: true,
            icon: None,
            title_bar_follows_theme: true,
            title_bar_colors: None,
        }
    }
}

/// Events sent to the event loop from other threads.
#[derive(Debug)]
pub(crate) enum HostEvent {
    Access(accesskit_winit::Event),
    Wake,
}

impl From<accesskit_winit::Event> for HostEvent {
    fn from(e: accesskit_winit::Event) -> Self {
        HostEvent::Access(e)
    }
}

/// Writes startup stages and frames to the file named by `RUST_GLASS_TRACE`.
struct Trace {
    out: std::io::BufWriter<std::fs::File>,
    /// First input since the last frame, and what it was.
    input: Option<(Instant, &'static str)>,
    start: Instant,
    resumed_from: Option<Instant>,
}

impl Trace {
    fn open() -> Option<Self> {
        let path = std::env::var_os("RUST_GLASS_TRACE")?;
        match std::fs::File::create(&path) {
            Ok(f) => {
                Some(Trace { out: std::io::BufWriter::new(f), input: None, start: Instant::now(), resumed_from: None })
            }
            Err(e) => {
                log::warn!("cannot write the trace to {}: {e}", path.to_string_lossy());
                None
            }
        }
    }

    fn stage(&mut self, stage: &str, dur: Duration, detail: Option<&str>) {
        self.stage_at(Instant::now(), stage, dur, detail);
    }

    fn stage_at(&mut self, end: Instant, stage: &str, dur: Duration, detail: Option<&str>) {
        let elapsed = end.saturating_duration_since(self.start);
        let _ = writeln!(self.out, "{}", format_startup_stage(elapsed, stage, dur, detail));
        let _ = self.out.flush();
    }
}

fn format_startup_stage(elapsed: Duration, stage: &str, dur: Duration, detail: Option<&str>) -> String {
    let t = elapsed.as_secs_f64();
    let ms = dur.as_secs_f64() * 1000.0;
    match detail.filter(|d| !d.is_empty()) {
        Some(d) => format!("t={t:.3} startup {stage} {ms:.1} ms ({d})"),
        None => format!("t={t:.3} startup {stage} {ms:.1} ms"),
    }
}

/// Runs one frame of UI code, again when sizes were guessed.
pub(crate) fn run_ui(
    ctx: &mut Context,
    app: &mut dyn App,
    info: &FrameInfo,
    size: crate::geometry::Vec2,
    ppp: f32,
    time: f64,
    events: &[Event],
) {
    ctx.begin_frame(size, ppp, time, events);
    app.update(ctx, info);
    ctx.end_frame();
    let mut tries = 0;
    while ctx.wants_relayout() && tries < 3 {
        tries += 1;
        ctx.begin_frame(size, ppp, time, &[]);
        app.update(ctx, info);
        ctx.end_frame();
    }
    if ctx.wants_relayout() {
        ctx.request_repaint();
    }
}

/// Maximum consecutive surface acquisition failures before pausing redraws
/// until a window event (resize, focus, scale change) arrives.
const MAX_SURFACE_RETRIES: u32 = 4;

/// Returns the backoff delay for the `failures`-th consecutive surface
/// acquisition error (1-based), or `None` once retries are exhausted.
fn surface_retry_delay(failures: u32) -> Option<Duration> {
    if failures == 0 || failures > MAX_SURFACE_RETRIES {
        return None;
    }
    Some(Duration::from_millis(16u64 << (failures - 1)))
}

/// Picks the surface format, preferring non-sRGB 8-bit formats.
fn pick_surface_format(formats: &[wgpu::TextureFormat]) -> Option<wgpu::TextureFormat> {
    formats
        .iter()
        .copied()
        .find(|f| matches!(f, wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm))
        .or_else(|| formats.first().copied())
}

/// The device, surface and renderer for `window`.
fn graphics(
    window: &Arc<Window>,
    o: &Options,
    mut trace: Option<&mut Trace>,
    on_deferred_ready: Option<crate::gpu::DeferredReadyCallback>,
) -> Result<(Gpu, wgpu::Surface<'static>, wgpu::SurfaceConfiguration, Renderer), String> {
    let inst_t = Instant::now();
    let instance = Gpu::instance();
    let surface = instance.create_surface(window.clone()).map_err(|e| e.to_string())?;
    if let Some(t) = trace.as_deref_mut() {
        t.stage("gpu_instance", inst_t.elapsed(), None);
    }
    let (gpu, gpu_timings) = Gpu::new_timed(instance, Some(&surface), o.low_power)?;
    if let Some(t) = trace.as_deref_mut() {
        let desc = gpu.describe();
        t.stage_at(gpu_timings.adapter_end, "gpu_adapter", gpu_timings.adapter, Some(&desc));
        t.stage_at(gpu_timings.device_end, "gpu_device", gpu_timings.device, None);
    }
    let surf_t = Instant::now();
    let caps = surface.get_capabilities(&gpu.adapter);
    let format = pick_surface_format(&caps.formats).ok_or("the surface is not supported by the adapter")?;
    let size = window.inner_size();
    let mut config = surface
        .get_default_config(&gpu.adapter, size.width.max(1), size.height.max(1))
        .ok_or("the surface is not supported by the adapter")?;
    config.format = format;
    config.present_mode = if o.vsync { wgpu::PresentMode::AutoVsync } else { wgpu::PresentMode::AutoNoVsync };
    config.desired_maximum_frame_latency = 1;
    surface.configure(&gpu.device, &config);
    if let Some(t) = trace.as_deref_mut() {
        t.stage("surface_config", surf_t.elapsed(), None);
    }
    let (renderer, ren_timings) = Renderer::new_timed(&gpu, format, true, on_deferred_ready);
    if let Some(t) = trace.as_deref_mut() {
        t.stage_at(ren_timings.shaders_end, "shaders", ren_timings.shaders, None);
        t.stage_at(ren_timings.pipeline_shape.1, "pipeline_shape", ren_timings.pipeline_shape.0, None);
        t.stage_at(ren_timings.pipeline_glass.1, "pipeline_glass", ren_timings.pipeline_glass.0, None);
        t.stage_at(ren_timings.pipeline_blur.1, "pipeline_blur", ren_timings.pipeline_blur.0, None);
        t.stage_at(ren_timings.pipeline_present.1, "pipeline_present", ren_timings.pipeline_present.0, None);
        t.stage_at(ren_timings.pipelines_end, "pipelines", ren_timings.pipelines, None);
        t.stage_at(ren_timings.rest_end, "renderer_buffers", ren_timings.rest, None);
    }
    log::info!("rendering on {}", gpu.describe());
    Ok((gpu, surface, config, renderer))
}

struct Live {
    window: Arc<Window>,
    gpu: Gpu,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    renderer: Renderer,
    cursor: Cursor,
    access: accesskit_winit::Adapter,
    /// Caret rectangle given to the input method, `None` while no field has focus.
    ime: Option<Rect>,
}

struct Host<A: App> {
    app: A,
    ctx: Context,
    options: Options,
    live: Option<Live>,
    proxy: EventLoopProxy<HostEvent>,
    events: Vec<Event>,
    modifiers: Modifiers,
    start: Instant,
    last: Instant,
    info: FrameInfo,
    clipboard: Option<arboard::Clipboard>,
    /// Images on the GPU, kept to upload them again after a device loss.
    images: Vec<ImageUpload>,
    redraw: bool,
    was_animating: bool,
    surface_failures: u32,
    error: Option<String>,
    /// Next scheduled wake-up time, set by `request_repaint_after` or surface retry backoff.
    wake_at: Option<Instant>,
    peaks: Peaks,
    trace: Option<Trace>,
    window_dark: Option<bool>,
    font_loader: Option<std::thread::JoinHandle<FontLoadResult>>,
}

struct FontLoadResult {
    fonts: crate::text::LoadedFonts,
    elapsed: Duration,
    finished_at: Instant,
}

/// Opens a window and runs `app` until the window closes.
///
/// # Errors
///
/// Returns an error when the window or the GPU cannot be set up.
pub fn run(options: Options, app: impl App + 'static) -> Result<(), String> {
    let mut trace = Trace::open();
    let start = Instant::now();
    if let Some(t) = trace.as_mut() {
        t.start = start;
    }
    let el_t = Instant::now();
    let el = EventLoop::<HostEvent>::with_user_event().build().map_err(|e| e.to_string())?;
    if let Some(t) = trace.as_mut() {
        t.stage("event_loop", el_t.elapsed(), None);
    }
    let font_loader = std::thread::Builder::new()
        .name("rust-glass-fonts".into())
        .spawn(|| {
            let t = Instant::now();
            let fonts = crate::text::TextEngine::load_fonts();
            let finished_at = Instant::now();
            FontLoadResult { fonts, elapsed: finished_at.saturating_duration_since(t), finished_at }
        })
        .ok();
    let ctx = Context::with_text(crate::text::TextEngine::empty());
    if let Some(t) = trace.as_mut() {
        t.resumed_from = Some(Instant::now());
    }
    let mut host = Host {
        app,
        ctx,
        options,
        live: None,
        proxy: el.create_proxy(),
        events: Vec::new(),
        modifiers: Modifiers::default(),
        start,
        last: Instant::now(),
        info: FrameInfo::default(),
        clipboard: None,
        images: Vec::new(),
        redraw: true,
        was_animating: false,
        surface_failures: 0,
        error: None,
        wake_at: None,
        peaks: Peaks::default(),
        trace,
        window_dark: None,
        font_loader,
    };
    el.run_app(&mut host).map_err(|e| e.to_string())?;
    match host.error {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

impl<A: App> Host<A> {
    fn wake_callback(&self) -> crate::gpu::DeferredReadyCallback {
        let proxy = self.proxy.clone();
        Box::new(move || {
            let _ = proxy.send_event(HostEvent::Wake);
        })
    }

    fn create(&mut self, el: &ActiveEventLoop) -> Result<Live, String> {
        let o = &self.options;
        let attrs = Window::default_attributes()
            .with_title(&o.title)
            .with_inner_size(LogicalSize::new(o.size.0, o.size.1))
            .with_min_inner_size(LogicalSize::new(o.min_size.0, o.min_size.1))
            // Shown after the first frame, so there is no flash.
            .with_visible(false);
        let attrs = match &o.icon {
            Some(i) => match winit::window::Icon::from_rgba(i.rgba.clone(), i.width, i.height) {
                Ok(icon) => attrs.with_window_icon(Some(icon)),
                Err(e) => {
                    log::warn!("window icon: {e}");
                    attrs
                }
            },
            None => attrs,
        };
        if let Some(t) = self.trace.as_mut()
            && let Some(from) = t.resumed_from.take()
        {
            t.stage("event_loop_resumed", from.elapsed(), None);
        }
        let win_t = Instant::now();
        let window = Arc::new(el.create_window(attrs).map_err(|e| e.to_string())?);
        let proxy = self.proxy.clone();
        self.ctx.set_waker(Waker(Arc::new(move || {
            let _ = proxy.send_event(HostEvent::Wake);
        })));
        // Must exist before the window is shown.
        let access = accesskit_winit::Adapter::with_event_loop_proxy(el, &window, self.proxy.clone());
        fit_on_screen(&window);
        if let Some(t) = self.trace.as_mut() {
            t.stage("window", win_t.elapsed(), None);
        }
        let on_deferred_ready = self.wake_callback();
        let (gpu, surface, config, renderer) = graphics(&window, o, self.trace.as_mut(), Some(on_deferred_ready))?;
        let font_res = match self.font_loader.take().and_then(|h| h.join().ok()) {
            Some(res) => res,
            None => {
                let t = Instant::now();
                let fonts = crate::text::TextEngine::load_fonts();
                let finished_at = Instant::now();
                FontLoadResult { fonts, elapsed: finished_at.saturating_duration_since(t), finished_at }
            }
        };
        self.ctx.text.install_loaded(font_res.fonts);
        if let Some(t) = self.trace.as_mut() {
            t.stage_at(font_res.finished_at, "context_fonts", font_res.elapsed, None);
        }
        Ok(Live { window, gpu, surface, config, renderer, cursor: Cursor::Default, access, ime: None })
    }

    /// A lost device never works again: make a new one for the same window and
    /// upload the images and glyphs again.
    fn recover(&mut self) -> Result<(), String> {
        if !self.live.as_ref().is_some_and(|l| l.gpu.lost.load(Ordering::Relaxed)) {
            return Ok(());
        }
        let Some(Live { window, gpu, surface, config, renderer, cursor, access, ime }) = self.live.take() else {
            return Ok(());
        };
        let next = renderer.next_image();
        // A window can have only one surface, so the old one goes first.
        drop((renderer, surface, config, gpu));
        let on_deferred_ready = self.wake_callback();
        let (gpu, surface, config, mut renderer) = graphics(&window, &self.options, None, Some(on_deferred_ready))?;
        renderer.restore_images(&self.images, next);
        self.ctx.text.rebuild();
        self.live = Some(Live { window, gpu, surface, config, renderer, cursor, access, ime });
        Ok(())
    }

    fn frame(&mut self) {
        let Some(live) = &mut self.live else { return };
        let PhysicalSize { width, height } = live.window.inner_size();
        if width == 0 || height == 0 {
            return;
        }
        if (width, height) != (live.config.width, live.config.height) {
            live.config.width = width;
            live.config.height = height;
            live.surface.configure(&live.gpu.device, &live.config);
        }
        let now = Instant::now();
        let mut interval = 0.0;
        if self.was_animating {
            interval = (now - self.last).as_secs_f32() * 1000.0;
            self.info.interval_ms =
                if self.info.interval_ms == 0.0 { interval } else { self.info.interval_ms * 0.9 + interval * 0.1 };
        }
        self.last = now;
        self.wake_at = None;

        if let Some(dt) = live.renderer.take_deferred_timings()
            && let Some(t) = self.trace.as_mut()
        {
            t.stage_at(dt.half_end, "pipeline_half", dt.half, None);
            t.stage_at(dt.stats_end, "pipeline_stats", dt.stats, None);
        }
        let stats = live.renderer.poll_stats();
        self.ctx.apply_stats(stats);
        let ppp = live.window.scale_factor() as f32;
        let size = vec2(width as f32, height as f32) / ppp;
        let events = std::mem::take(&mut self.events);
        let time = (now - self.start).as_secs_f64();
        run_ui(&mut self.ctx, &mut self.app, &self.info, size, ppp, time, &events);
        if self.ctx.accessibility() {
            let (ctx, title) = (&self.ctx, &self.options.title);
            live.access.update_if_active(|| ctx.access_update(title));
        }
        if live.ime != self.ctx.ime_area {
            match self.ctx.ime_area {
                Some(r) => {
                    if live.ime.is_none() {
                        live.window.set_ime_allowed(true);
                    }
                    live.window.set_ime_cursor_area(
                        LogicalPosition::new(r.min.x, r.min.y),
                        LogicalSize::new(r.width().max(1.0), r.height().max(1.0)),
                    );
                }
                None => live.window.set_ime_allowed(false),
            }
            live.ime = self.ctx.ime_area;
        }
        let ui_done = Instant::now();
        let smooth = |old: f32, new: f32| if old == 0.0 { new } else { old * 0.9 + new * 0.1 };
        let ui_ms = (ui_done - now).as_secs_f32() * 1000.0;
        self.info.ui_ms = smooth(self.info.ui_ms, ui_ms);

        for u in self.ctx.uploads.drain(..) {
            let id = live.renderer.add_image(u.w, u.h, &u.rgba);
            debug_assert_eq!(id, u.id);
            // shortcut: a copy of every live image stays in memory for device
            // loss; let the app supply them again if that gets heavy.
            self.images.push(u);
        }
        for id in self.ctx.removed_images.drain(..) {
            self.images.retain(|u| u.id != id);
            live.renderer.remove_image(id);
        }
        live.renderer.upload_atlas(&mut self.ctx.text);

        use wgpu::CurrentSurfaceTexture as C;
        let frame = match live.surface.get_current_texture() {
            C::Success(t) => {
                self.surface_failures = 0;
                t
            }
            C::Suboptimal(t) => {
                self.surface_failures = 0;
                // Use it now, reconfigure on the next frame.
                live.config.width = 0;
                t
            }
            C::Outdated | C::Lost => {
                live.surface.configure(&live.gpu.device, &live.config);
                self.schedule_surface_retry();
                return;
            }
            _ => {
                if !live.window.is_minimized().unwrap_or(false) {
                    self.schedule_surface_retry();
                }
                return;
            }
        };
        let enc = Instant::now();
        let view = frame.texture.create_view(&Default::default());
        live.renderer.render(&self.ctx.paint.data, &view, width, height);
        live.window.pre_present_notify();
        live.gpu.queue.present(frame);
        let encode_ms = enc.elapsed().as_secs_f32() * 1000.0;
        self.info.encode_ms = smooth(self.info.encode_ms, encode_ms);
        self.info.gpu = live.renderer.frame_stats;
        let last = FrameTimes { ui_ms, encode_ms, gpu_ms: self.info.gpu.gpu_ms_last, interval_ms: interval };
        self.info.last = last;
        self.info.peak = self.peaks.add(time, last);
        if let Some(t) = &mut self.trace {
            let g = &self.info.gpu;
            let gpu = g.gpu_ms_last.map_or("-".into(), |ms| format!("{ms:.2}"));
            let _ = write!(
                t.out,
                "t={time:.3} frame ui {ui_ms:.2} encode {encode_ms:.2} gpu {gpu} interval {interval:.1} ms, \
                 {} passes, {} kpx redrawn, {} kpx captured",
                g.passes,
                g.redrawn_px / 1000,
                g.captured_px / 1000,
            );
            if let Some((at, what)) = t.input.take() {
                let _ = write!(t.out, ", {what} to present {:.1} ms", at.elapsed().as_secs_f32() * 1000.0);
            }
            let _ = writeln!(t.out);
            let _ = t.out.flush();
        }

        if live.cursor != self.ctx.cursor {
            live.cursor = self.ctx.cursor;
            live.window.set_cursor(match live.cursor {
                Cursor::Default => CursorIcon::Default,
                Cursor::Pointer => CursorIcon::Pointer,
                Cursor::Text => CursorIcon::Text,
                Cursor::Grab => CursorIcon::Default,
                Cursor::ResizeHorizontal => CursorIcon::EwResize,
                Cursor::NotAllowed => CursorIcon::NotAllowed,
            });
        }
        self.was_animating = self.ctx.wants_repaint();
        self.redraw |= self.was_animating;
        self.wake_at = self.ctx.repaint_deadline().map(|at| self.start + Duration::from_secs_f64(at.max(0.0)));
        self.sync_window_theme();
    }

    /// Schedules a bounded backoff retry after a surface acquisition failure.
    fn schedule_surface_retry(&mut self) {
        self.surface_failures = self.surface_failures.saturating_add(1);
        if let Some(delay) = surface_retry_delay(self.surface_failures) {
            self.wake_at = Some(Instant::now() + delay);
        }
    }

    /// A dark title bar on a dark theme, and the title bar colors of the
    /// options.
    fn sync_window_theme(&mut self) {
        let Some(live) = &self.live else { return };
        let dark = self.ctx.theme.dark;
        if !self.options.title_bar_follows_theme || self.window_dark == Some(dark) {
            return;
        }
        self.window_dark = Some(dark);
        live.window.set_theme(Some(if dark { WinitTheme::Dark } else { WinitTheme::Light }));
        #[cfg(target_os = "windows")]
        if let Some(colors) = self.options.title_bar_colors {
            use winit::platform::windows::{Color as WinColor, WindowExtWindows};
            let c = colors[dark as usize].to_array();
            let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
            let background = WinColor::from_rgb(byte(c[0]), byte(c[1]), byte(c[2]));
            live.window.set_title_background_color(Some(background));
            let text = if dark { WinColor::from_rgb(255, 255, 255) } else { WinColor::from_rgb(0, 0, 0) };
            live.window.set_title_text_color(text);
        }
    }

    fn run_commands(&mut self, el: &ActiveEventLoop) {
        for c in std::mem::take(&mut self.ctx.host_commands) {
            match c {
                HostCommand::Copy(s) => {
                    if self.clipboard.is_none() {
                        self.clipboard = arboard::Clipboard::new().ok();
                    }
                    if let Some(cb) = &mut self.clipboard {
                        let _ = cb.set_text(s);
                    }
                }
                HostCommand::OpenUrl(u) => open_url(&u),
                HostCommand::Close => {
                    self.app.close_requested(&mut self.ctx);
                    el.exit();
                }
                HostCommand::Hide => {
                    if let Some(l) = &self.live {
                        l.window.set_visible(false);
                    }
                }
                HostCommand::Show => {
                    if let Some(l) = &self.live {
                        l.window.set_visible(true);
                        l.window.set_minimized(false);
                        l.window.focus_window();
                        self.redraw = true;
                    }
                }
            }
        }
    }

    fn key(&mut self, k: &WKey) -> Option<Key> {
        Some(match k {
            WKey::Named(n) => match n {
                NamedKey::Enter => Key::Enter,
                NamedKey::Escape => Key::Escape,
                NamedKey::Tab => Key::Tab,
                NamedKey::Space => Key::Space,
                NamedKey::Backspace => Key::Backspace,
                NamedKey::Delete => Key::Delete,
                NamedKey::ArrowLeft => Key::Left,
                NamedKey::ArrowRight => Key::Right,
                NamedKey::ArrowUp => Key::Up,
                NamedKey::ArrowDown => Key::Down,
                NamedKey::Home => Key::Home,
                NamedKey::End => Key::End,
                NamedKey::PageUp => Key::PageUp,
                NamedKey::PageDown => Key::PageDown,
                _ => return None,
            },
            WKey::Character(s) => Key::Char(s.chars().next()?.to_ascii_lowercase()),
            _ => return None,
        })
    }
}

impl<A: App> ApplicationHandler<HostEvent> for Host<A> {
    fn user_event(&mut self, _: &ActiveEventLoop, ev: HostEvent) {
        use accesskit_winit::WindowEvent as W;
        let ev = match ev {
            HostEvent::Access(ev) => ev,
            HostEvent::Wake => {
                self.redraw = true;
                return;
            }
        };
        match ev.window_event {
            W::InitialTreeRequested => self.ctx.set_accessibility(true),
            W::ActionRequested(req) => {
                if let Some((id, a)) = crate::accessibility::from_accesskit(&req) {
                    self.events.push(Event::Access(id, a));
                }
            }
            W::AccessibilityDeactivated => self.ctx.set_accessibility(false),
        }
        self.redraw = true;
    }

    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.live.is_some() {
            return;
        }
        match self.create(el) {
            Ok(l) => {
                let wc_t = Instant::now();
                self.app.window_created(&l.window);
                if let Some(t) = self.trace.as_mut() {
                    t.stage("window_created", wc_t.elapsed(), None);
                }
                self.live = Some(l);
                let setup_t = Instant::now();
                self.app.setup(&mut self.ctx);
                if let Some(t) = self.trace.as_mut() {
                    t.stage("app_setup", setup_t.elapsed(), None);
                }
                let frame_t = Instant::now();
                self.frame();
                if let Some(t) = self.trace.as_mut() {
                    t.stage("first_frame", frame_t.elapsed(), None);
                }
                if let Some(l) = &self.live
                    && self.options.visible
                {
                    let vis_t = Instant::now();
                    l.window.set_visible(true);
                    if let Some(t) = self.trace.as_mut() {
                        t.stage("set_visible", vis_t.elapsed(), None);
                    }
                }
                if let Some(t) = self.trace.as_mut() {
                    t.stage("total", self.start.elapsed(), None);
                }
                self.redraw = true;
                self.run_commands(el);
            }
            Err(e) => {
                self.error = Some(e);
                el.exit();
            }
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, ev: WindowEvent) {
        if let Some(l) = &mut self.live {
            l.access.process_event(&l.window, &ev);
        }
        let ppp = self.live.as_ref().map_or(1.0, |l| l.window.scale_factor());
        let mut dirty = true;
        let label = match &ev {
            WindowEvent::MouseInput { state: ElementState::Pressed, .. } => "press",
            WindowEvent::MouseInput { .. } => "release",
            WindowEvent::KeyboardInput { .. } => "key",
            WindowEvent::MouseWheel { .. } => "scroll",
            WindowEvent::CursorMoved { .. } => "move",
            _ => "input",
        };
        match ev {
            WindowEvent::CloseRequested => {
                if self.app.close_requested(&mut self.ctx) {
                    el.exit();
                    return;
                }
            }
            WindowEvent::RedrawRequested => {
                self.redraw = false;
                if let Err(e) = self.recover() {
                    self.error = Some(e);
                    el.exit();
                    return;
                }
                self.frame();
                dirty = false;
            }
            WindowEvent::CursorMoved { position, .. } => {
                let p = position.to_logical::<f32>(ppp);
                self.events.push(Event::PointerMoved(vec2(p.x, p.y)));
            }
            WindowEvent::CursorLeft { .. } => self.events.push(Event::PointerLeft),
            WindowEvent::MouseInput { state, button, .. } => match (state, button) {
                (ElementState::Pressed, MouseButton::Left) => {
                    if let Some(l) = &self.live {
                        set_pointer_capture(&l.window, true);
                    }
                    self.events.push(Event::PointerDown);
                }
                (ElementState::Released, MouseButton::Left) => {
                    if let Some(l) = &self.live {
                        set_pointer_capture(&l.window, false);
                    }
                    self.events.push(Event::PointerUp);
                }
                (ElementState::Pressed, MouseButton::Right) => self.events.push(Event::SecondaryDown),
                _ => dirty = false,
            },
            WindowEvent::Touch(t) => {
                let p = t.location.to_logical::<f32>(ppp);
                self.events.push(Event::PointerMoved(vec2(p.x, p.y)));
                match t.phase {
                    winit::event::TouchPhase::Started => self.events.push(Event::PointerDown),
                    winit::event::TouchPhase::Moved => {}
                    _ => {
                        self.events.push(Event::PointerUp);
                        self.events.push(Event::PointerLeft);
                    }
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let d = match delta {
                    MouseScrollDelta::LineDelta(x, y) => vec2(x, y) * 56.0,
                    MouseScrollDelta::PixelDelta(p) => {
                        let p = p.to_logical::<f32>(ppp);
                        vec2(p.x, p.y)
                    }
                };
                self.events.push(Event::Scroll(d));
            }
            WindowEvent::ModifiersChanged(m) => {
                let s = m.state();
                let mods = Modifiers {
                    shift: s.shift_key(),
                    ctrl: s.control_key(),
                    alt: s.alt_key(),
                    command: if cfg!(target_os = "macos") { s.super_key() } else { s.control_key() },
                };
                self.modifiers = mods;
                self.events.push(Event::Modifiers(mods));
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                let key = self.key(&event.logical_key);
                let modifiers = self.modifiers;
                let clipboard = &mut self.clipboard;
                push_keyboard_events(&mut self.events, key, event.text.as_deref(), modifiers, || {
                    if clipboard.is_none() {
                        *clipboard = arboard::Clipboard::new().ok();
                    }
                    clipboard.as_mut().and_then(|c| c.get_text().ok())
                });
            }
            WindowEvent::Ime(Ime::Commit(t)) => {
                self.events.push(Event::Preedit(String::new(), None));
                self.events.push(Event::Text(t));
            }
            WindowEvent::Ime(Ime::Preedit(t, c)) => self.events.push(Event::Preedit(t, c)),
            WindowEvent::Ime(Ime::Disabled) => self.events.push(Event::Preedit(String::new(), None)),
            WindowEvent::Focused(f) => {
                if f {
                    self.surface_failures = 0;
                } else {
                    if let Some(l) = &self.live {
                        set_pointer_capture(&l.window, false);
                    }
                    self.modifiers = Modifiers::default();
                    self.events.push(Event::Modifiers(Modifiers::default()));
                }
                self.events.push(Event::Focus(f));
            }
            WindowEvent::DroppedFile(p) => self.app.file_dropped(&mut self.ctx, &p),
            WindowEvent::Resized(s) => {
                if s.width > 0 && s.height > 0 {
                    self.surface_failures = 0;
                }
            }
            WindowEvent::ScaleFactorChanged { .. } | WindowEvent::Occluded(false) => {
                self.surface_failures = 0;
            }
            WindowEvent::ThemeChanged(_) => {}
            _ => dirty = false,
        }
        self.redraw |= dirty;
        if dirty
            && let Some(t) = &mut self.trace
            && t.input.is_none()
        {
            t.input = Some((Instant::now(), label));
        }
        self.run_commands(el);
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        self.run_commands(el);
        let Some(live) = &mut self.live else { return };
        let now = Instant::now();
        if self.wake_at.is_some_and(|at| at <= now) {
            self.wake_at = None;
            self.redraw = true;
        }
        if self.redraw {
            live.window.request_redraw();
            el.set_control_flow(ControlFlow::Wait);
            return;
        }
        // Nothing to draw, but measurements may still be on their way.
        let mut until = self.wake_at;
        if live.renderer.stats_pending() {
            let stats = live.renderer.poll_stats();
            if self.ctx.apply_stats(stats) {
                live.window.request_redraw();
            }
            let soon = now + Duration::from_millis(8);
            until = Some(until.map_or(soon, |at| at.min(soon)));
        }
        el.set_control_flow(match until {
            Some(at) => ControlFlow::WaitUntil(at),
            None => ControlFlow::Wait,
        });
    }
}

/// Center the window on its monitor, smaller if it would not fit.
fn fit_on_screen(window: &Window) {
    let Some(m) = window.current_monitor().or_else(|| window.primary_monitor()) else { return };
    let (area, at) = (m.size(), m.position());
    // Room for a taskbar or dock and the title bar.
    let reserve = (96.0 * m.scale_factor()) as u32;
    let size = window.inner_size();
    let w = size.width.min(area.width.saturating_sub(reserve / 4));
    let h = size.height.min(area.height.saturating_sub(reserve));
    if (w, h) != (size.width, size.height) {
        let _ = window.request_inner_size(PhysicalSize::new(w, h));
    }
    let x = at.x + (area.width.saturating_sub(w) / 2) as i32;
    let y = at.y + (area.height.saturating_sub(h + reserve / 2) / 3) as i32;
    window.set_outer_position(winit::dpi::PhysicalPosition::new(x, y));
}

/// Translates a pressed key and optional text using the up-to-date modifier state.
fn push_keyboard_events(
    events: &mut Vec<Event>,
    key: Option<Key>,
    text: Option<&str>,
    modifiers: Modifiers,
    paste: impl FnOnce() -> Option<String>,
) {
    if let Some(k) = key {
        if k == Key::Char('v') && modifiers.command {
            if let Some(t) = paste() {
                events.push(Event::Paste(t));
            }
        } else {
            events.push(Event::Key(k));
        }
    }
    if !modifiers.command
        && let Some(t) = text
        && !t.chars().all(char::is_control)
    {
        events.push(Event::Text(t.to_string()));
    }
}

/// Captures or releases the mouse pointer on Windows so drags outside the window
/// keep receiving move and release events instead of getting stuck.
#[cfg(target_os = "windows")]
fn set_pointer_capture(window: &Window, capture: bool) {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    #[link(name = "user32")]
    unsafe extern "system" {
        fn SetCapture(hwnd: isize) -> isize;
        fn ReleaseCapture() -> i32;
    }
    if capture {
        if let Ok(handle) = window.window_handle()
            && let RawWindowHandle::Win32(h) = handle.as_raw()
        {
            unsafe {
                SetCapture(h.hwnd.get());
            }
        }
    } else {
        unsafe {
            ReleaseCapture();
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn set_pointer_capture(_window: &Window, _capture: bool) {}

fn open_url(u: &str) {
    if !(u.starts_with("https://") || u.starts_with("http://")) {
        return;
    }
    #[cfg(target_os = "windows")]
    let r = std::process::Command::new("explorer").arg(u).spawn();
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg(u).spawn();
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let r = std::process::Command::new("xdg-open").arg(u).spawn();
    if let Err(e) = r {
        log::warn!("could not open {u}: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pick_surface_format_handles_empty_and_prefers_unorm() {
        assert_eq!(pick_surface_format(&[]), None);
        assert_eq!(
            pick_surface_format(&[wgpu::TextureFormat::Bgra8UnormSrgb, wgpu::TextureFormat::Rgba8Unorm]),
            Some(wgpu::TextureFormat::Rgba8Unorm),
        );
        assert_eq!(
            pick_surface_format(&[wgpu::TextureFormat::Bgra8UnormSrgb]),
            Some(wgpu::TextureFormat::Bgra8UnormSrgb),
        );
    }

    #[test]
    fn surface_retry_delay_backs_off_and_caps_retries() {
        assert_eq!(surface_retry_delay(0), None);
        assert_eq!(surface_retry_delay(1), Some(Duration::from_millis(16)));
        assert_eq!(surface_retry_delay(2), Some(Duration::from_millis(32)));
        assert_eq!(surface_retry_delay(3), Some(Duration::from_millis(64)));
        assert_eq!(surface_retry_delay(4), Some(Duration::from_millis(128)));
        assert_eq!(surface_retry_delay(5), None);
        assert_eq!(surface_retry_delay(u32::MAX), None);
    }

    #[test]
    fn keyboard_events_use_current_modifiers_for_paste_and_text() {
        let mut events = Vec::new();
        let cmd = Modifiers { ctrl: true, command: true, ..Default::default() };
        push_keyboard_events(&mut events, Some(Key::Char('v')), Some("v"), cmd, || Some("hello".into()));
        assert_eq!(events.len(), 1);
        assert!(matches!(&events[0], Event::Paste(t) if t == "hello"));

        events.clear();
        push_keyboard_events(&mut events, Some(Key::Char('v')), Some("v"), Modifiers::default(), || {
            panic!("paste should not be called without command modifier")
        });
        assert_eq!(events.len(), 2);
        assert!(matches!(events[0], Event::Key(Key::Char('v'))));
        assert!(matches!(&events[1], Event::Text(t) if t == "v"));
    }

    #[test]
    fn startup_stage_formats_with_and_without_detail() {
        assert_eq!(
            format_startup_stage(Duration::from_millis(1240), "context_fonts", Duration::from_millis(1235), None),
            "t=1.240 startup context_fonts 1235.0 ms",
        );
        assert_eq!(
            format_startup_stage(
                Duration::from_millis(1410),
                "gpu_adapter",
                Duration::from_millis(130),
                Some("Intel UHD 620 (Dx12)"),
            ),
            "t=1.410 startup gpu_adapter 130.0 ms (Intel UHD 620 (Dx12))",
        );
        assert_eq!(
            format_startup_stage(Duration::from_millis(10), "window", Duration::from_micros(500), Some("")),
            "t=0.010 startup window 0.5 ms",
        );
    }
}
