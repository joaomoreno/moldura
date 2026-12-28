use std::ffi::{c_void, CString};
use std::num::NonZeroU32;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use glow::HasContext;
use glutin::config::{Config, ConfigTemplateBuilder, GlConfig};
use glutin::context::{
    ContextApi, ContextAttributesBuilder, NotCurrentGlContext, PossiblyCurrentContext,
    PossiblyCurrentGlContext, Version,
};
use glutin::display::{GetGlDisplay, GlDisplay};
use glutin::surface::{GlSurface, Surface, SurfaceAttributesBuilder, SwapInterval, WindowSurface};
use glutin_winit::DisplayBuilder;
use moldura_core::DisplayInfo;
use raw_window_handle::HasWindowHandle;
use tracing::{debug, info};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::platform::pump_events::{EventLoopExtPumpEvents, PumpStatus};
use winit::window::{Window, WindowAttributes, WindowId};

use crate::backend::{BackendEvent, DisplayBackend};
use crate::input::{TouchEvent, TouchPhase};

const DEFAULT_WIDTH: u32 = 800;
const DEFAULT_HEIGHT: u32 = 480;
const SYNTHETIC_TOUCH_ID_BASE: u64 = 10_000;

/// Parses a `WIDTHxHEIGHT` string (e.g. `"800x480"` or `"1280x720"`).
pub fn parse_size(raw: &str) -> Option<(u32, u32)> {
    let (w, h) = raw.trim().split_once(['x', 'X'])?;
    let width = w.trim().parse::<u32>().ok().filter(|&v| v > 0)?;
    let height = h.trim().parse::<u32>().ok().filter(|&v| v > 0)?;
    Some((width, height))
}

/// Returns `(width, height)` from `MOLDURA_DEV_SIZE` or defaults to `(800, 480)`.
pub fn size_from_env() -> (u32, u32) {
    std::env::var("MOLDURA_DEV_SIZE")
        .ok()
        .and_then(|v| parse_size(&v))
        .unwrap_or((DEFAULT_WIDTH, DEFAULT_HEIGHT))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopShortcut {
    Quit,
    NextPhoto,
    PrevPhoto,
    ToggleGallery,
    Redraw,
}

/// Pure, window-free input & event translation state for `DesktopBackend`.
///
/// Translates mouse, wheel, keyboard, and resize events into `BackendEvent`s
/// so all gesture/shortcut mappings can be unit-tested without an X11/Wayland server.
#[derive(Debug)]
pub struct DesktopInputState {
    info: DisplayInfo,
    start_time: Instant,
    cursor_pos: (f32, f32),
    active_touch_id: Option<u64>,
    next_touch_id: u64,
    synthetic_touch_id: u64,
}

impl DesktopInputState {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            info: DisplayInfo {
                width: width.max(1),
                height: height.max(1),
                rotation_deg: 0,
            },
            start_time: Instant::now(),
            cursor_pos: ((width.max(1) as f32) * 0.5, (height.max(1) as f32) * 0.5),
            active_touch_id: None,
            next_touch_id: 1,
            synthetic_touch_id: SYNTHETIC_TOUCH_ID_BASE,
        }
    }

    pub fn display_info(&self) -> DisplayInfo {
        self.info
    }

    fn elapsed(&self) -> Duration {
        self.start_time.elapsed()
    }

    fn alloc_synthetic_id(&mut self) -> u64 {
        let id = self.synthetic_touch_id;
        self.synthetic_touch_id = self.synthetic_touch_id.wrapping_add(1);
        id
    }

    pub fn handle_cursor_moved(&mut self, x: f32, y: f32) -> Option<BackendEvent> {
        self.cursor_pos = (x, y);
        self.active_touch_id.map(|id| {
            BackendEvent::Touch(TouchEvent::new(id, TouchPhase::Move, x, y, self.elapsed()))
        })
    }

    pub fn handle_mouse_button(
        &mut self,
        button: MouseButton,
        state: ElementState,
    ) -> Option<BackendEvent> {
        if button != MouseButton::Left {
            return None;
        }
        let (x, y) = self.cursor_pos;
        match state {
            ElementState::Pressed => {
                if self.active_touch_id.is_some() {
                    return None;
                }
                let id = self.next_touch_id;
                self.next_touch_id = self.next_touch_id.wrapping_add(1);
                self.active_touch_id = Some(id);
                Some(BackendEvent::Touch(TouchEvent::new(
                    id,
                    TouchPhase::Down,
                    x,
                    y,
                    self.elapsed(),
                )))
            }
            ElementState::Released => {
                let id = self.active_touch_id.take()?;
                Some(BackendEvent::Touch(TouchEvent::new(
                    id,
                    TouchPhase::Up,
                    x,
                    y,
                    self.elapsed(),
                )))
            }
        }
    }

    pub fn handle_mouse_wheel(&mut self, delta: MouseScrollDelta) -> Vec<BackendEvent> {
        let dy = match delta {
            MouseScrollDelta::LineDelta(_, lines_y) => lines_y * 48.0,
            MouseScrollDelta::PixelDelta(pos) => pos.y as f32,
        };
        if dy.abs() < 1.0 {
            return Vec::new();
        }
        let id = self.alloc_synthetic_id();
        let (x, y) = self.cursor_pos;
        let t0 = self.elapsed();
        let t1 = t0 + Duration::from_millis(16);
        let t2 = t0 + Duration::from_millis(32);
        // Emit a synthetic vertical drag exceeding touch slop so Gallery mode scrolls.
        let step_y = if dy.abs() < 20.0 {
            dy.signum() * 20.0
        } else {
            dy
        };
        vec![
            BackendEvent::Touch(TouchEvent::new(id, TouchPhase::Down, x, y, t0)),
            BackendEvent::Touch(TouchEvent::new(id, TouchPhase::Move, x, y + step_y, t1)),
            BackendEvent::Touch(TouchEvent::new(id, TouchPhase::Up, x, y + step_y, t2)),
        ]
    }

    pub fn classify_key(key: &Key, state: ElementState) -> Option<DesktopShortcut> {
        if state != ElementState::Pressed {
            return None;
        }
        match key {
            Key::Named(NamedKey::Escape) => Some(DesktopShortcut::Quit),
            Key::Named(NamedKey::ArrowRight) => Some(DesktopShortcut::NextPhoto),
            Key::Named(NamedKey::ArrowLeft) => Some(DesktopShortcut::PrevPhoto),
            Key::Named(NamedKey::Space) => Some(DesktopShortcut::ToggleGallery),
            Key::Character(s) => match s.as_str() {
                "q" | "Q" => Some(DesktopShortcut::Quit),
                "g" | "G" => Some(DesktopShortcut::ToggleGallery),
                "r" | "R" => Some(DesktopShortcut::Redraw),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn handle_shortcut(&mut self, shortcut: DesktopShortcut) -> Vec<BackendEvent> {
        match shortcut {
            DesktopShortcut::Quit => vec![BackendEvent::Quit],
            DesktopShortcut::Redraw => Vec::new(),
            DesktopShortcut::ToggleGallery => {
                let id = self.alloc_synthetic_id();
                let cx = self.info.width as f32 * 0.5;
                let cy = self.info.height as f32 * 0.5;
                let t0 = self.elapsed();
                let t1 = t0 + Duration::from_millis(20);
                vec![
                    BackendEvent::Touch(TouchEvent::new(id, TouchPhase::Down, cx, cy, t0)),
                    BackendEvent::Touch(TouchEvent::new(id, TouchPhase::Up, cx, cy, t1)),
                ]
            }
            DesktopShortcut::NextPhoto | DesktopShortcut::PrevPhoto => {
                let id = self.alloc_synthetic_id();
                let cx = self.info.width as f32 * 0.5;
                let cy = self.info.height as f32 * 0.5;
                let swipe_px = (self.info.width as f32 * 0.30).max(60.0);
                // Next = leftward swipe (dx < 0), Prev = rightward swipe (dx > 0).
                let dx = if shortcut == DesktopShortcut::NextPhoto {
                    -swipe_px
                } else {
                    swipe_px
                };
                let t0 = self.elapsed();
                let t1 = t0 + Duration::from_millis(16);
                let t2 = t0 + Duration::from_millis(32);
                vec![
                    BackendEvent::Touch(TouchEvent::new(id, TouchPhase::Down, cx, cy, t0)),
                    BackendEvent::Touch(TouchEvent::new(id, TouchPhase::Move, cx + dx, cy, t1)),
                    BackendEvent::Touch(TouchEvent::new(id, TouchPhase::Up, cx + dx, cy, t2)),
                ]
            }
        }
    }

    pub fn handle_resize(&mut self, width: u32, height: u32) -> BackendEvent {
        self.info.width = width.max(1);
        self.info.height = height.max(1);
        BackendEvent::Resize(self.info)
    }
}

struct EventPump<'a> {
    input: &'a mut DesktopInputState,
    window: &'a Window,
    gl_surface: &'a Surface<WindowSurface>,
    gl_context: &'a PossiblyCurrentContext,
    events: Vec<BackendEvent>,
    redraw_requested: bool,
}

impl ApplicationHandler for EventPump<'_> {
    fn resumed(&mut self, _event_loop: &ActiveEventLoop) {}

    fn window_event(
        &mut self,
        _event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        if window_id != self.window.id() {
            return;
        }
        match event {
            WindowEvent::CloseRequested => {
                self.events.push(BackendEvent::Quit);
            }
            WindowEvent::Resized(size) => {
                let w = size.width.max(1);
                let h = size.height.max(1);
                if let (Some(nz_w), Some(nz_h)) = (NonZeroU32::new(w), NonZeroU32::new(h)) {
                    self.gl_surface.resize(self.gl_context, nz_w, nz_h);
                }
                self.events.push(self.input.handle_resize(w, h));
            }
            WindowEvent::CursorMoved { position, .. } => {
                if let Some(ev) = self
                    .input
                    .handle_cursor_moved(position.x as f32, position.y as f32)
                {
                    self.events.push(ev);
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                if let Some(ev) = self.input.handle_mouse_button(button, state) {
                    self.events.push(ev);
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                self.events.extend(self.input.handle_mouse_wheel(delta));
            }
            WindowEvent::KeyboardInput {
                event: KeyEvent {
                    logical_key, state, ..
                },
                ..
            } => {
                if let Some(shortcut) = DesktopInputState::classify_key(&logical_key, state) {
                    if shortcut == DesktopShortcut::Redraw {
                        self.window.request_redraw();
                    }
                    self.events.extend(self.input.handle_shortcut(shortcut));
                }
            }
            WindowEvent::RedrawRequested => {
                self.redraw_requested = true;
            }
            _ => {}
        }
    }
}

pub struct DesktopBackend {
    event_loop: EventLoop<()>,
    window: Window,
    gl_surface: Surface<WindowSurface>,
    gl_context: PossiblyCurrentContext,
    gl_display: glutin::display::Display,
    input: DesktopInputState,
    display_power_on: bool,
    redraw_requested: bool,
}

impl DesktopBackend {
    /// Creates a windowed desktop backend with the given initial physical pixel dimensions.
    pub fn new(width: u32, height: u32) -> Result<Self> {
        let width = width.max(1);
        let height = height.max(1);

        let event_loop = EventLoop::new().context("failed to create winit EventLoop")?;
        event_loop.set_control_flow(ControlFlow::Poll);

        let window_attrs = WindowAttributes::default()
            .with_title("Moldura (Desktop Dev)")
            .with_inner_size(PhysicalSize::new(width, height));

        let template = ConfigTemplateBuilder::new().with_alpha_size(8);

        let display_builder = DisplayBuilder::new().with_window_attributes(Some(window_attrs));
        let (maybe_window, gl_config) = display_builder
            .build(&event_loop, template, pick_best_gl_config)
            .map_err(|e| anyhow!("glutin DisplayBuilder::build failed: {e}"))?;

        let window =
            maybe_window.ok_or_else(|| anyhow!("DisplayBuilder did not create a Window"))?;
        let raw_window_handle = window
            .window_handle()
            .map_err(|e| anyhow!("failed to get raw window handle: {e}"))?
            .as_raw();

        let gl_display = gl_config.display();

        let context_attrs_gl33 = ContextAttributesBuilder::new()
            .with_context_api(ContextApi::OpenGl(Some(Version::new(3, 3))))
            .build(Some(raw_window_handle));
        let context_attrs_fallback = ContextAttributesBuilder::new().build(Some(raw_window_handle));

        let not_current_context = unsafe {
            gl_display
                .create_context(&gl_config, &context_attrs_gl33)
                .or_else(|err| {
                    debug!("OpenGL 3.3 context creation failed ({err}), falling back to default context");
                    gl_display.create_context(&gl_config, &context_attrs_fallback)
                })
                .context("failed to create glutin GL context")?
        };

        let inner = window.inner_size();
        let actual_w = inner.width.max(1);
        let actual_h = inner.height.max(1);
        let surface_attrs = SurfaceAttributesBuilder::<WindowSurface>::new().build(
            raw_window_handle,
            NonZeroU32::new(actual_w).unwrap(),
            NonZeroU32::new(actual_h).unwrap(),
        );

        let gl_surface = unsafe {
            gl_display
                .create_window_surface(&gl_config, &surface_attrs)
                .context("failed to create glutin window surface")?
        };

        let gl_context = not_current_context
            .make_current(&gl_surface)
            .context("failed to make glutin GL context current")?;

        if let Err(err) = gl_surface
            .set_swap_interval(&gl_context, SwapInterval::Wait(NonZeroU32::new(1).unwrap()))
        {
            debug!("unable to enable vsync swap interval: {err}");
        }

        info!(
            width = actual_w,
            height = actual_h,
            "initialized desktop display backend"
        );

        Ok(Self {
            event_loop,
            window,
            gl_surface,
            gl_context,
            gl_display,
            input: DesktopInputState::new(actual_w, actual_h),
            display_power_on: true,
            redraw_requested: true,
        })
    }

    /// Creates a `DesktopBackend` using `MOLDURA_DEV_SIZE` or the `800x480` default.
    pub fn from_env() -> Result<Self> {
        let (w, h) = size_from_env();
        Self::new(w, h)
    }

    /// Creates a `glow::Context` bound to this backend's GL loader.
    pub fn create_glow_context(&self) -> glow::Context {
        unsafe { glow::Context::from_loader_function(|name| self.get_proc_address(name)) }
    }

    /// Requests a window redraw from `winit`.
    pub fn request_redraw(&self) {
        self.window.request_redraw();
    }

    /// Returns whether a redraw was requested during the last `poll_events` call.
    pub fn take_redraw_requested(&mut self) -> bool {
        std::mem::take(&mut self.redraw_requested)
    }

    /// Reads the current front/back framebuffer as top-down RGBA8 bytes `(width, height, rgba)`.
    pub fn read_pixels_rgba(&self) -> Result<(u32, u32, Vec<u8>)> {
        self.make_current()?;
        let info = self.input.display_info();
        let w = info.width;
        let h = info.height;
        let gl = self.create_glow_context();
        let mut flipped = vec![0u8; (w as usize) * (h as usize) * 4];
        unsafe {
            gl.pixel_store_i32(glow::PACK_ALIGNMENT, 1);
            gl.read_pixels(
                0,
                0,
                w as i32,
                h as i32,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut flipped)),
            );
        }
        // OpenGL read_pixels returns bottom-up rows; flip vertically to top-down.
        let stride = (w as usize) * 4;
        let mut top_down = vec![0u8; flipped.len()];
        for y in 0..(h as usize) {
            let src = (h as usize - 1 - y) * stride;
            let dst = y * stride;
            top_down[dst..dst + stride].copy_from_slice(&flipped[src..src + stride]);
        }
        Ok((w, h, top_down))
    }

    /// Captures the current framebuffer and writes it atomically as an uncompressed RGBA PNG.
    pub fn save_screenshot(&self, path: &Path) -> Result<()> {
        let (w, h, rgba) = self.read_pixels_rgba()?;
        let png_bytes = encode_uncompressed_png(w, h, &rgba);
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let tmp_name = format!(
            ".{}.tmp",
            path.file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("screenshot.png")
        );
        let tmp_path = path.with_file_name(tmp_name);
        std::fs::write(&tmp_path, png_bytes)?;
        std::fs::rename(&tmp_path, path)?;
        Ok(())
    }
}

impl DisplayBackend for DesktopBackend {
    fn display_info(&self) -> DisplayInfo {
        self.input.display_info()
    }

    fn poll_events(&mut self) -> Vec<BackendEvent> {
        let mut pump = EventPump {
            input: &mut self.input,
            window: &self.window,
            gl_surface: &self.gl_surface,
            gl_context: &self.gl_context,
            events: Vec::new(),
            redraw_requested: false,
        };
        if let PumpStatus::Exit(_) = self
            .event_loop
            .pump_app_events(Some(Duration::ZERO), &mut pump)
        {
            pump.events.push(BackendEvent::Quit);
        }
        if pump.redraw_requested {
            self.redraw_requested = true;
        }
        pump.events
    }

    fn make_current(&self) -> Result<()> {
        self.gl_context
            .make_current(&self.gl_surface)
            .context("failed to make glutin context current")
    }

    fn swap_buffers(&mut self) -> Result<()> {
        if !self.display_power_on {
            let gl = self.create_glow_context();
            unsafe {
                gl.clear_color(0.0, 0.0, 0.0, 1.0);
                gl.clear(glow::COLOR_BUFFER_BIT);
            }
        }
        self.gl_surface
            .swap_buffers(&self.gl_context)
            .context("failed to swap glutin buffers")
    }

    fn get_proc_address(&self, name: &str) -> *const c_void {
        match CString::new(name) {
            Ok(c_name) => self.gl_display.get_proc_address(&c_name),
            Err(_) => std::ptr::null(),
        }
    }

    fn set_display_power(&mut self, on: bool) -> Result<()> {
        self.display_power_on = on;
        info!(power_on = on, "desktop display power state changed");
        if !on {
            self.make_current()?;
            let gl = self.create_glow_context();
            unsafe {
                gl.clear_color(0.0, 0.0, 0.0, 1.0);
                gl.clear(glow::COLOR_BUFFER_BIT);
            }
            self.gl_surface
                .swap_buffers(&self.gl_context)
                .context("failed to swap buffers on display power off")?;
        }
        Ok(())
    }
}

fn pick_best_gl_config<'a>(configs: Box<dyn Iterator<Item = Config> + 'a>) -> Config {
    configs
        .reduce(|best, cfg| {
            // Prefer software/standard configs without forcing MSAA, pick first or lowest sample count
            // unless we want default; keeping the lowest sample count avoids llvmpipe quirks.
            if cfg.num_samples() < best.num_samples() {
                cfg
            } else {
                best
            }
        })
        .expect("no compatible glutin GL config found")
}

/// Encodes RGBA8 pixels into a valid uncompressed PNG (zlib stored blocks).
fn encode_uncompressed_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let row_len = (width as usize) * 4 + 1;
    let raw_len = row_len * (height as usize);
    let mut raw = Vec::with_capacity(raw_len);
    for y in 0..(height as usize) {
        raw.push(0); // filter type 0 (None)
        let start = y * (width as usize) * 4;
        let end = start + (width as usize) * 4;
        raw.extend_from_slice(&rgba[start..end]);
    }

    // Wrap raw scanlines in a zlib stream using uncompressed DEFLATE stored blocks (BTYPE=00).
    let mut zlib = Vec::with_capacity(raw.len() + 64);
    zlib.push(0x78); // CMF: deflate, 32K window
    zlib.push(0x01); // FLG: no dict, fastest
    let mut offset = 0;
    while offset < raw.len() {
        let chunk_len = (raw.len() - offset).min(65535);
        let is_final = u8::from(offset + chunk_len == raw.len());
        zlib.push(is_final);
        let len_le = (chunk_len as u16).to_le_bytes();
        let nlen_le = (!chunk_len as u16).to_le_bytes();
        zlib.extend_from_slice(&len_le);
        zlib.extend_from_slice(&nlen_le);
        zlib.extend_from_slice(&raw[offset..offset + chunk_len]);
        offset += chunk_len;
    }
    if raw.is_empty() {
        zlib.extend_from_slice(&[0x01, 0x00, 0x00, 0xFF, 0xFF]);
    }
    let adler = adler32(&raw);
    zlib.extend_from_slice(&adler.to_be_bytes());

    let mut out = Vec::with_capacity(zlib.len() + 64);
    out.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]); // PNG signature

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
    write_png_chunk(&mut out, b"IHDR", &ihdr);
    write_png_chunk(&mut out, b"IDAT", &zlib);
    write_png_chunk(&mut out, b"IEND", &[]);
    out
}

fn write_png_chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(tag);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(tag);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
}

fn adler32(data: &[u8]) -> u32 {
    const MOD_ADLER: u32 = 65521;
    // Largest n such that 255 * n * (n + 1) / 2 + (n + 1) * (MOD_ADLER - 1) <= 2^32 - 1.
    const NMAX: usize = 5552;
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for chunk in data.chunks(NMAX) {
        for &byte in chunk {
            a += u32::from(byte);
            b += a;
        }
        a %= MOD_ADLER;
        b %= MOD_ADLER;
    }
    (b << 16) | a
}

const CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        let idx = ((crc ^ u32::from(byte)) & 0xFF) as usize;
        crc = (crc >> 8) ^ CRC32_TABLE[idx];
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_size_valid_and_invalid() {
        assert_eq!(parse_size("800x480"), Some((800, 480)));
        assert_eq!(parse_size(" 1280X720 "), Some((1280, 720)));
        assert_eq!(parse_size("0x480"), None);
        assert_eq!(parse_size("800x0"), None);
        assert_eq!(parse_size("invalid"), None);
    }

    #[test]
    fn mouse_drag_emits_down_move_up_sequence() {
        let mut state = DesktopInputState::new(800, 480);

        // Moving without pressing emits nothing.
        assert_eq!(state.handle_cursor_moved(100.0, 200.0), None);

        // Left press emits Down at current cursor position.
        let down = state
            .handle_mouse_button(MouseButton::Left, ElementState::Pressed)
            .expect("expected Down");
        let id = match down {
            BackendEvent::Touch(ev) => {
                assert_eq!(ev.phase, TouchPhase::Down);
                assert_eq!((ev.x, ev.y), (100.0, 200.0));
                ev.id
            }
            other => panic!("unexpected event: {other:?}"),
        };

        // Right button is ignored.
        assert_eq!(
            state.handle_mouse_button(MouseButton::Right, ElementState::Pressed),
            None
        );

        // Moving while pressed emits Move with same touch id.
        let mv = state
            .handle_cursor_moved(140.0, 210.0)
            .expect("expected Move");
        match mv {
            BackendEvent::Touch(ev) => {
                assert_eq!(ev.id, id);
                assert_eq!(ev.phase, TouchPhase::Move);
                assert_eq!((ev.x, ev.y), (140.0, 210.0));
            }
            other => panic!("unexpected event: {other:?}"),
        }

        // Left release emits Up with same touch id.
        let up = state
            .handle_mouse_button(MouseButton::Left, ElementState::Released)
            .expect("expected Up");
        match up {
            BackendEvent::Touch(ev) => {
                assert_eq!(ev.id, id);
                assert_eq!(ev.phase, TouchPhase::Up);
                assert_eq!((ev.x, ev.y), (140.0, 210.0));
            }
            other => panic!("unexpected event: {other:?}"),
        }

        // Moving after release emits nothing.
        assert_eq!(state.handle_cursor_moved(150.0, 220.0), None);
    }

    #[test]
    fn keyboard_shortcuts_map_to_expected_events() {
        let mut state = DesktopInputState::new(800, 480);

        assert_eq!(
            DesktopInputState::classify_key(&Key::Named(NamedKey::Escape), ElementState::Pressed),
            Some(DesktopShortcut::Quit)
        );
        assert_eq!(
            DesktopInputState::classify_key(&Key::Character("q".into()), ElementState::Pressed),
            Some(DesktopShortcut::Quit)
        );
        assert_eq!(
            DesktopInputState::classify_key(&Key::Character("Q".into()), ElementState::Released),
            None
        );
        assert_eq!(
            DesktopInputState::classify_key(&Key::Character("r".into()), ElementState::Pressed),
            Some(DesktopShortcut::Redraw)
        );

        assert_eq!(
            state.handle_shortcut(DesktopShortcut::Quit),
            vec![BackendEvent::Quit]
        );

        // NextPhoto emits leftward swipe (dx < 0).
        let next_events = state.handle_shortcut(DesktopShortcut::NextPhoto);
        assert_eq!(next_events.len(), 3);
        if let (BackendEvent::Touch(down), BackendEvent::Touch(mv), BackendEvent::Touch(up)) =
            (&next_events[0], &next_events[1], &next_events[2])
        {
            assert_eq!(down.phase, TouchPhase::Down);
            assert_eq!(mv.phase, TouchPhase::Move);
            assert_eq!(up.phase, TouchPhase::Up);
            assert!(mv.x < down.x);
            assert_eq!(mv.x, up.x);
        } else {
            panic!("expected 3 touch events for NextPhoto");
        }

        // PrevPhoto emits rightward swipe (dx > 0).
        let prev_events = state.handle_shortcut(DesktopShortcut::PrevPhoto);
        assert_eq!(prev_events.len(), 3);
        if let (BackendEvent::Touch(down), BackendEvent::Touch(up)) =
            (&prev_events[0], &prev_events[2])
        {
            assert!(up.x > down.x);
        } else {
            panic!("expected touch events for PrevPhoto");
        }

        // ToggleGallery emits a center tap (Down + Up).
        let tap_events = state.handle_shortcut(DesktopShortcut::ToggleGallery);
        assert_eq!(tap_events.len(), 2);
        if let (BackendEvent::Touch(down), BackendEvent::Touch(up)) =
            (&tap_events[0], &tap_events[1])
        {
            assert_eq!(down.phase, TouchPhase::Down);
            assert_eq!(up.phase, TouchPhase::Up);
            assert_eq!((down.x, down.y), (400.0, 240.0));
            assert_eq!((up.x, up.y), (400.0, 240.0));
        } else {
            panic!("expected 2 touch events for ToggleGallery");
        }
    }

    #[test]
    fn mouse_wheel_and_resize_emit_expected_events() {
        let mut state = DesktopInputState::new(800, 480);

        let scroll = state.handle_mouse_wheel(MouseScrollDelta::LineDelta(0.0, -1.0));
        assert_eq!(scroll.len(), 3);
        if let (BackendEvent::Touch(down), BackendEvent::Touch(up)) = (&scroll[0], &scroll[2]) {
            assert_eq!(down.phase, TouchPhase::Down);
            assert_eq!(up.phase, TouchPhase::Up);
            assert!(up.y < down.y);
        } else {
            panic!("expected 3 touch events for mouse wheel");
        }

        let resize = state.handle_resize(1280, 720);
        assert_eq!(
            resize,
            BackendEvent::Resize(DisplayInfo {
                width: 1280,
                height: 720,
                rotation_deg: 0,
            })
        );
        assert_eq!(state.display_info().width, 1280);
        assert_eq!(state.display_info().height, 720);
    }

    #[test]
    fn encode_uncompressed_png_has_valid_signature_and_chunks() {
        let rgba = [255, 0, 0, 255, 0, 255, 0, 255];
        let png = encode_uncompressed_png(2, 1, &rgba);
        assert_eq!(&png[0..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        assert_eq!(&png[12..16], b"IHDR");
        assert!(png.windows(4).any(|w| w == b"IDAT"));
        assert!(png.ends_with(b"IEND\xAE\x42\x60\x82"));
    }

    #[test]
    fn checksums_match_standard_vectors() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
    }
}
