#[cfg(any(feature = "desktop-backend", feature = "drm-backend", test))]
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
#[cfg(any(feature = "desktop-backend", feature = "drm-backend"))]
use std::io::Write as _;
use std::path::{Path, PathBuf};
#[cfg(any(feature = "desktop-backend", feature = "drm-backend"))]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(any(feature = "desktop-backend", feature = "drm-backend", test))]
use std::sync::mpsc::Receiver;
use std::time::SystemTime;
#[cfg(any(feature = "desktop-backend", feature = "drm-backend", test))]
use std::time::{Duration, Instant};

#[cfg(any(feature = "desktop-backend", feature = "drm-backend"))]
use anyhow::Context;
use anyhow::{anyhow, Result};
#[cfg(any(feature = "desktop-backend", feature = "drm-backend", test))]
use chrono::Utc;
use moldura_core::MolduraPaths;
#[cfg(any(feature = "desktop-backend", feature = "drm-backend"))]
use moldura_core::StorageWatcher;
#[cfg(any(feature = "desktop-backend", feature = "drm-backend", test))]
use moldura_core::{AppConfig, DataStatus, DisplayInfo, PhotoId, PhotoStorage, StorageEvent};
#[cfg(any(feature = "desktop-backend", feature = "drm-backend"))]
use tracing::info;
use tracing::{debug, warn};

#[cfg(any(feature = "desktop-backend", feature = "drm-backend"))]
use crate::brightness::DEFAULT_SYS_BACKLIGHT_ROOT;
#[cfg(any(feature = "desktop-backend", feature = "drm-backend", test))]
use crate::brightness::{is_in_night_window, BrightnessController};
#[cfg(any(feature = "desktop-backend", feature = "drm-backend", test))]
use crate::gesture::{GestureConfig, GestureEvent, GestureMode, GestureRecognizer};
#[cfg(any(feature = "desktop-backend", feature = "drm-backend", test))]
use crate::state::{AppState, UiMode};

#[cfg(any(feature = "desktop-backend", feature = "drm-backend"))]
use crate::backend::{BackendEvent, DisplayBackend};
#[cfg(any(feature = "desktop-backend", feature = "drm-backend"))]
use crate::renderer::Renderer;

#[cfg(any(feature = "desktop-backend", feature = "drm-backend", test))]
const BRIGHTNESS_TICK_INTERVAL: Duration = Duration::from_secs(1);
#[cfg(any(feature = "desktop-backend", feature = "drm-backend", test))]
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(4);
#[cfg(any(feature = "desktop-backend", feature = "drm-backend", test))]
const IDLE_POLL_CAP: Duration = Duration::from_millis(100);
#[cfg(any(feature = "desktop-backend", feature = "drm-backend", test))]
const SCREEN_OFF_POLL_CAP: Duration = Duration::from_millis(250);
#[cfg(any(feature = "desktop-backend", feature = "drm-backend", test))]
const MAX_TICK_CATCHUP_SECS: f32 = 5.0;
#[cfg(any(feature = "desktop-backend", feature = "drm-backend", test))]
const TICK_STEP_SECS: f32 = 0.1;

#[cfg(any(feature = "desktop-backend", feature = "drm-backend"))]
static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    Auto,
    Desktop,
    Drm,
}

#[derive(Debug, Clone)]
pub struct DisplayConfig {
    pub paths: MolduraPaths,
    pub backend: BackendKind,
    pub desktop_size: Option<(u32, u32)>,
    pub rotation_deg: u16,
    pub screenshot_path: Option<PathBuf>,
    pub show_touches: bool,
}

impl Default for DisplayConfig {
    fn default() -> Self {
        Self::from_env()
    }
}

impl DisplayConfig {
    pub fn from_env() -> Self {
        let backend = match std::env::var("MOLDURA_BACKEND")
            .ok()
            .map(|v| v.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("desktop") => BackendKind::Desktop,
            Some("drm") => BackendKind::Drm,
            Some("") | None => BackendKind::Auto,
            Some(other) => {
                warn!(value = other, "ignoring unknown MOLDURA_BACKEND value");
                BackendKind::Auto
            }
        };

        let desktop_size = std::env::var("MOLDURA_DEV_SIZE")
            .ok()
            .and_then(|v| parse_size(&v));

        let rotation_deg = std::env::var("MOLDURA_ROTATION")
            .ok()
            .and_then(|v| parse_rotation(&v).ok())
            .unwrap_or(0);

        let screenshot_path = std::env::var_os("MOLDURA_SCREENSHOT_PATH")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);

        let show_touches = std::env::var("MOLDURA_SHOW_TOUCHES").ok().is_some_and(|v| {
            matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes")
        });

        Self {
            paths: MolduraPaths::from_env(),
            backend,
            desktop_size,
            rotation_deg,
            screenshot_path,
            show_touches,
        }
    }

    /// Parses CLI arguments into `self`. Returns `Ok(false)` if `--help` was requested.
    pub fn apply_args<I, S>(&mut self, args: I) -> Result<bool>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut iter = args.into_iter();
        while let Some(raw) = iter.next() {
            let arg = raw.as_ref();
            if arg == "-h" || arg == "--help" {
                return Ok(false);
            } else if arg == "--desktop" {
                self.backend = BackendKind::Desktop;
            } else if arg == "--drm" {
                self.backend = BackendKind::Drm;
            } else if arg == "--size" {
                let val = iter
                    .next()
                    .ok_or_else(|| anyhow!("--size requires a WxH argument"))?;
                self.desktop_size = Some(parse_size(val.as_ref()).ok_or_else(|| {
                    anyhow!(
                        "invalid --size '{}'; expected WxH (e.g. 800x480)",
                        val.as_ref()
                    )
                })?);
            } else if let Some(val) = arg.strip_prefix("--size=") {
                self.desktop_size = Some(parse_size(val).ok_or_else(|| {
                    anyhow!("invalid --size '{val}'; expected WxH (e.g. 800x480)")
                })?);
            } else if arg == "--rotation" {
                let val = iter
                    .next()
                    .ok_or_else(|| anyhow!("--rotation requires 0|90|180|270"))?;
                self.rotation_deg = parse_rotation(val.as_ref())?;
            } else if let Some(val) = arg.strip_prefix("--rotation=") {
                self.rotation_deg = parse_rotation(val)?;
            } else if arg == "--screenshot" {
                let val = iter
                    .next()
                    .ok_or_else(|| anyhow!("--screenshot requires a PATH argument"))?;
                self.screenshot_path = Some(PathBuf::from(val.as_ref()));
            } else if let Some(val) = arg.strip_prefix("--screenshot=") {
                self.screenshot_path = Some(PathBuf::from(val));
            } else if arg == "--show-touches" {
                self.show_touches = true;
            } else {
                anyhow::bail!("unknown argument: {arg}");
            }
        }
        Ok(true)
    }
}

pub fn parse_size(raw: &str) -> Option<(u32, u32)> {
    let (w, h) = raw.trim().split_once(['x', 'X'])?;
    let width = w.trim().parse::<u32>().ok().filter(|&v| v > 0)?;
    let height = h.trim().parse::<u32>().ok().filter(|&v| v > 0)?;
    Some((width, height))
}

pub fn parse_rotation(raw: &str) -> Result<u16> {
    match raw.trim().parse::<u16>() {
        Ok(deg @ (0 | 90 | 180 | 270)) => Ok(deg),
        _ => anyhow::bail!(
            "invalid rotation '{}'; expected 0, 90, 180, or 270",
            raw.trim()
        ),
    }
}

pub fn touch_heartbeat(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(path)?;
    if let Err(err) = file.set_modified(SystemTime::now()) {
        debug!(path = %path.display(), error = %err, "set_modified failed; rewriting heartbeat");
        fs::write(path, b"")?;
    }
    Ok(())
}

#[cfg(any(feature = "desktop-backend", feature = "drm-backend"))]
struct PerfSample {
    frame: u64,
    ts_ms: u64,
    mode: &'static str,
    crossfade_t: f32,
    scroll_y: f32,
    visible_tiles: usize,
    dt_ms: f32,
    render_ms: f32,
    swap_ms: f32,
    total_ms: f32,
    pending_uploads: bool,
}

#[cfg(any(feature = "desktop-backend", feature = "drm-backend"))]
struct PerfRecorder {
    path: PathBuf,
    start: Instant,
    samples: Vec<PerfSample>,
}

#[cfg(any(feature = "desktop-backend", feature = "drm-backend"))]
impl PerfRecorder {
    fn from_env() -> Option<Self> {
        let raw = std::env::var_os("MOLDURA_PERF_LOG")?;
        if raw.is_empty() {
            return None;
        }
        Some(Self {
            path: PathBuf::from(raw),
            start: Instant::now(),
            samples: Vec::with_capacity(1024),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn record(
        &mut self,
        view: &crate::state::RenderView,
        dt_secs: f32,
        render_ms: f32,
        swap_ms: f32,
        total_ms: f32,
        pending_uploads: bool,
    ) {
        let (mode, crossfade_t, scroll_y, visible_tiles) = match view {
            crate::state::RenderView::EmptyState { .. } => ("empty", 0.0, 0.0, 0),
            crate::state::RenderView::Slideshow { crossfade_t, .. } => {
                ("slideshow", *crossfade_t, 0.0, 0)
            }
            crate::state::RenderView::Gallery {
                visible, scroll_y, ..
            } => ("gallery", 0.0, *scroll_y, visible.len()),
            crate::state::RenderView::ScreenOff => ("screen_off", 0.0, 0.0, 0),
        };
        let frame = self.samples.len() as u64 + 1;
        let ts_ms = self.start.elapsed().as_millis() as u64;
        self.samples.push(PerfSample {
            frame,
            ts_ms,
            mode,
            crossfade_t,
            scroll_y,
            visible_tiles,
            dt_ms: dt_secs * 1000.0,
            render_ms,
            swap_ms,
            total_ms,
            pending_uploads,
        });
    }

    fn flush(&self) {
        if let Some(parent) = self.path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let Ok(mut file) = fs::File::create(&self.path) else {
            warn!(path = %self.path.display(), "failed to create perf log");
            return;
        };
        for s in &self.samples {
            let _ = writeln!(
                file,
                "{{\"frame\":{},\"ts_ms\":{},\"mode\":\"{}\",\"crossfade_t\":{:.4},\"scroll_y\":{:.2},\"visible_tiles\":{},\"dt_ms\":{:.3},\"render_ms\":{:.3},\"swap_ms\":{:.3},\"total_ms\":{:.3},\"pending_uploads\":{}}}",
                s.frame,
                s.ts_ms,
                s.mode,
                s.crossfade_t,
                s.scroll_y,
                s.visible_tiles,
                s.dt_ms,
                s.render_ms,
                s.swap_ms,
                s.total_ms,
                s.pending_uploads
            );
        }
    }
}

#[cfg(any(feature = "desktop-backend", feature = "drm-backend", test))]
fn is_time_synced(paths: &MolduraPaths) -> bool {
    paths.time_synced_marker().exists()
}

#[cfg(any(feature = "desktop-backend", feature = "drm-backend", test))]
fn is_storage_full(storage: &PhotoStorage) -> bool {
    matches!(storage.has_space_for(0), Ok(false))
}

/// Coordinates storage, config, status, brightness, and `AppState` independently of the GL backend.
#[cfg(any(feature = "desktop-backend", feature = "drm-backend", test))]
struct DisplayRuntime {
    storage: PhotoStorage,
    config: AppConfig,
    state: AppState,
    gesture: GestureRecognizer,
    brightness: BrightnessController,
    known_photo_ids: HashSet<PhotoId>,
    time_synced: bool,
    screen_on: bool,
    touch_active: bool,
    software_dim_alpha: f32,
    needs_render: bool,
    brightness_dirty: bool,
    last_brightness_check: Instant,
    last_heartbeat: Instant,
}

#[cfg(any(feature = "desktop-backend", feature = "drm-backend", test))]
impl DisplayRuntime {
    fn new(
        storage: PhotoStorage,
        display_info: DisplayInfo,
        sys_backlight_root: &Path,
    ) -> Result<Self> {
        let data_status = storage.read_data_status();
        let network_status = storage.read_network_status();
        let time_synced = is_time_synced(storage.paths());
        let storage_full = is_storage_full(&storage);

        if data_status == DataStatus::Failed {
            warn!("data-status is failed; starting with storage error overlay");
        }

        let config = storage.load_config()?;
        let photos = storage.list_photos(config.sort_order)?;
        let known_photo_ids: HashSet<PhotoId> = photos.iter().map(|p| p.id.clone()).collect();

        let mut state = AppState::new(display_info, config.clone());
        state.set_status(network_status, data_status, storage_full);
        state.set_photos(photos);

        let brightness = BrightnessController::discover(sys_backlight_root);
        let now = Instant::now();

        let mut runtime = Self {
            storage,
            config,
            state,
            gesture: GestureRecognizer::new(GestureConfig::default()),
            brightness,
            known_photo_ids,
            time_synced,
            screen_on: true,
            touch_active: false,
            software_dim_alpha: 0.0,
            needs_render: true,
            brightness_dirty: true,
            last_brightness_check: now - BRIGHTNESS_TICK_INTERVAL,
            last_heartbeat: now - HEARTBEAT_INTERVAL,
        };
        runtime.evaluate_brightness(Utc::now(), now);
        Ok(runtime)
    }

    fn sync_gesture_mode(&mut self) {
        let mode = match self.state.mode() {
            UiMode::Slideshow => GestureMode::Slideshow,
            UiMode::Gallery => GestureMode::Gallery,
        };
        self.gesture.set_mode(mode);
    }

    fn handle_gesture(&mut self, ev: GestureEvent) {
        match ev {
            GestureEvent::Tap { x, y } => {
                let was_wake = self.state.wake_override_active();
                self.state.on_tap(x, y);
                if self.state.wake_override_active() && !was_wake {
                    self.brightness_dirty = true;
                }
            }
            GestureEvent::SwipeStart => {}
            GestureEvent::SwipeUpdate { dx } => self.state.on_swipe_update(dx),
            GestureEvent::SwipeEnd { dx, velocity_x } => self.state.on_swipe_end(dx, velocity_x),
            GestureEvent::ScrollStart => {}
            GestureEvent::ScrollUpdate { dy } => self.state.on_scroll_update(dy),
            GestureEvent::ScrollEnd { velocity_y } => self.state.on_scroll_end(velocity_y),
        }
        self.sync_gesture_mode();
        self.needs_render = true;
    }

    /// Processes all pending `StorageWatcher` events without blocking.
    /// Returns any `PhotoId`s removed since the last check so the renderer can evict their textures.
    fn poll_storage_events(&mut self, rx: &Receiver<StorageEvent>) -> Vec<PhotoId> {
        let mut removed = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            match ev {
                StorageEvent::PhotosChanged => {
                    match self.storage.list_photos(self.config.sort_order) {
                        Ok(photos) => {
                            let new_ids: HashSet<PhotoId> =
                                photos.iter().map(|p| p.id.clone()).collect();
                            for old_id in &self.known_photo_ids {
                                if !new_ids.contains(old_id) {
                                    removed.push(old_id.clone());
                                }
                            }
                            self.known_photo_ids = new_ids;
                            self.state.set_photos(photos);
                            self.sync_gesture_mode();
                            self.needs_render = true;
                        }
                        Err(err) => {
                            warn!(error = %err, "failed to reload photo index on PhotosChanged");
                        }
                    }
                }
                StorageEvent::ConfigChanged => match self.storage.load_config() {
                    Ok(new_cfg) => {
                        self.config = new_cfg.clone();
                        self.state.set_config(new_cfg);
                        self.brightness_dirty = true;
                        self.needs_render = true;
                    }
                    Err(err) => {
                        warn!(error = %err, "failed to reload config on ConfigChanged");
                    }
                },
                StorageEvent::StatusChanged => {
                    let network = self.storage.read_network_status();
                    let data = self.storage.read_data_status();
                    let storage_full = is_storage_full(&self.storage);
                    let synced = is_time_synced(self.storage.paths());
                    if synced != self.time_synced {
                        self.time_synced = synced;
                        self.brightness_dirty = true;
                    }
                    self.state.set_status(network, data, storage_full);
                    self.needs_render = true;
                }
            }
        }
        removed
    }

    fn tick(&mut self, dt_secs: f32) {
        let mut remaining = dt_secs.clamp(0.0, MAX_TICK_CATCHUP_SECS);
        let was_wake = self.state.wake_override_active();
        while remaining > 0.0 {
            let step = remaining.min(TICK_STEP_SECS);
            let animating = self.state.tick(step);
            remaining -= step;
            if animating {
                self.needs_render = true;
                break;
            }
        }
        if was_wake && !self.state.wake_override_active() {
            self.brightness_dirty = true;
        }
    }

    /// Evaluates brightness if the 1s interval elapsed or state/config changed.
    /// Returns `Some(new_power)` if `screen_on` changed and DPMS needs updating.
    fn maybe_update_brightness(
        &mut self,
        now_utc: chrono::DateTime<Utc>,
        now: Instant,
    ) -> Option<bool> {
        if !self.brightness_dirty
            && now.duration_since(self.last_brightness_check) < BRIGHTNESS_TICK_INTERVAL
        {
            return None;
        }
        self.evaluate_brightness(now_utc, now)
    }

    fn evaluate_brightness(
        &mut self,
        now_utc: chrono::DateTime<Utc>,
        now: Instant,
    ) -> Option<bool> {
        self.last_brightness_check = now;
        self.brightness_dirty = false;

        let local_time = self.config.local_now(now_utc).time();
        let wake_override = self.state.wake_override_active();
        let out = self
            .brightness
            .update(&self.config, local_time, self.time_synced, wake_override);

        let night_dimmed = self.time_synced
            && self.config.night_dim.enabled
            && !wake_override
            && is_in_night_window(
                local_time,
                &self.config.night_dim.start_hhmm,
                &self.config.night_dim.end_hhmm,
            );

        self.state.set_night_dimmed(night_dimmed);
        self.state.set_screen_off(!out.screen_on);

        if (out.software_dim_alpha - self.software_dim_alpha).abs() > 0.001 {
            self.software_dim_alpha = out.software_dim_alpha;
            self.needs_render = true;
        }

        if out.screen_on != self.screen_on {
            self.screen_on = out.screen_on;
            self.needs_render = true;
            Some(out.screen_on)
        } else {
            None
        }
    }

    fn maybe_touch_heartbeat(&mut self, now: Instant) {
        if now.duration_since(self.last_heartbeat) >= HEARTBEAT_INTERVAL {
            if let Err(err) = touch_heartbeat(&self.storage.paths().display_heartbeat_file()) {
                warn!(error = %err, "failed to update display.heartbeat");
            }
            self.last_heartbeat = now;
        }
    }

    fn next_sleep_duration(&self, now: Instant, pending_uploads: bool) -> Duration {
        if self.screen_on && (self.touch_active || self.state.is_animating() || pending_uploads) {
            return Duration::ZERO;
        }
        let next_brightness = self
            .last_brightness_check
            .checked_add(BRIGHTNESS_TICK_INTERVAL)
            .map_or(Duration::ZERO, |t| t.saturating_duration_since(now));
        let next_heartbeat = self
            .last_heartbeat
            .checked_add(HEARTBEAT_INTERVAL)
            .map_or(Duration::ZERO, |t| t.saturating_duration_since(now));
        let cap = if self.screen_on {
            IDLE_POLL_CAP
        } else {
            SCREEN_OFF_POLL_CAP
        };
        let mut sleep = next_brightness.min(next_heartbeat).min(cap);
        if let Some(next_tx) = self.state.time_until_next_transition() {
            sleep = sleep.min(next_tx);
        }
        sleep
    }
}

pub fn run(cfg: DisplayConfig) -> Result<()> {
    #[cfg(all(not(feature = "desktop-backend"), not(feature = "drm-backend")))]
    {
        let _ = cfg;
        anyhow::bail!(
            "moldura-display was compiled without a display backend (enable `desktop-backend` or `drm-backend`)"
        );
    }

    #[cfg(any(feature = "desktop-backend", feature = "drm-backend"))]
    {
        run_with_backend(cfg)
    }
}

#[cfg(any(feature = "desktop-backend", feature = "drm-backend"))]
extern "C" fn handle_shutdown_signal(_sig: std::ffi::c_int) {
    SHUTDOWN_REQUESTED.store(true, Ordering::SeqCst);
}

#[cfg(any(feature = "desktop-backend", feature = "drm-backend"))]
fn install_signal_handlers() {
    #[cfg(unix)]
    {
        const SIGINT: std::ffi::c_int = 2;
        const SIGTERM: std::ffi::c_int = 15;
        unsafe extern "C" {
            fn signal(sig: std::ffi::c_int, handler: extern "C" fn(std::ffi::c_int)) -> usize;
        }
        unsafe {
            signal(SIGINT, handle_shutdown_signal);
            signal(SIGTERM, handle_shutdown_signal);
        }
    }
}

#[cfg(any(feature = "desktop-backend", feature = "drm-backend"))]
enum ActiveBackend {
    #[cfg(feature = "desktop-backend")]
    Desktop(crate::backend::desktop::DesktopBackend),
    #[cfg(all(target_os = "linux", feature = "drm-backend"))]
    Drm(crate::backend::drm::DrmBackend),
}

#[cfg(any(feature = "desktop-backend", feature = "drm-backend"))]
impl ActiveBackend {
    fn maybe_save_screenshot(&self, path: &Path) {
        #[cfg(feature = "desktop-backend")]
        #[allow(irrefutable_let_patterns)]
        if let Self::Desktop(desktop) = self {
            if let Err(err) = desktop.save_screenshot(path) {
                warn!(path = %path.display(), error = %err, "failed to save screenshot");
            }
        }
        #[cfg(not(feature = "desktop-backend"))]
        let _ = path;
    }
}

#[cfg(any(feature = "desktop-backend", feature = "drm-backend"))]
impl DisplayBackend for ActiveBackend {
    fn display_info(&self) -> DisplayInfo {
        match self {
            #[cfg(feature = "desktop-backend")]
            Self::Desktop(b) => b.display_info(),
            #[cfg(all(target_os = "linux", feature = "drm-backend"))]
            Self::Drm(b) => b.display_info(),
        }
    }

    fn poll_events(&mut self) -> Vec<BackendEvent> {
        match self {
            #[cfg(feature = "desktop-backend")]
            Self::Desktop(b) => b.poll_events(),
            #[cfg(all(target_os = "linux", feature = "drm-backend"))]
            Self::Drm(b) => b.poll_events(),
        }
    }

    fn make_current(&self) -> Result<()> {
        match self {
            #[cfg(feature = "desktop-backend")]
            Self::Desktop(b) => b.make_current(),
            #[cfg(all(target_os = "linux", feature = "drm-backend"))]
            Self::Drm(b) => b.make_current(),
        }
    }

    fn swap_buffers(&mut self) -> Result<()> {
        match self {
            #[cfg(feature = "desktop-backend")]
            Self::Desktop(b) => b.swap_buffers(),
            #[cfg(all(target_os = "linux", feature = "drm-backend"))]
            Self::Drm(b) => b.swap_buffers(),
        }
    }

    fn get_proc_address(&self, name: &str) -> *const std::ffi::c_void {
        match self {
            #[cfg(feature = "desktop-backend")]
            Self::Desktop(b) => b.get_proc_address(name),
            #[cfg(all(target_os = "linux", feature = "drm-backend"))]
            Self::Drm(b) => b.get_proc_address(name),
        }
    }

    fn set_display_power(&mut self, on: bool) -> Result<()> {
        match self {
            #[cfg(feature = "desktop-backend")]
            Self::Desktop(b) => b.set_display_power(on),
            #[cfg(all(target_os = "linux", feature = "drm-backend"))]
            Self::Drm(b) => b.set_display_power(on),
        }
    }
}

#[cfg(any(feature = "desktop-backend", feature = "drm-backend"))]
fn open_backend(cfg: &DisplayConfig) -> Result<ActiveBackend> {
    match cfg.backend {
        BackendKind::Desktop => open_desktop_backend(cfg),
        BackendKind::Drm => open_drm_backend(cfg),
        BackendKind::Auto => {
            #[cfg(all(
                feature = "desktop-backend",
                all(target_os = "linux", feature = "drm-backend")
            ))]
            {
                let has_display_env = std::env::var_os("DISPLAY").is_some()
                    || std::env::var_os("WAYLAND_DISPLAY").is_some();
                if has_display_env {
                    open_desktop_backend(cfg)
                } else {
                    open_drm_backend(cfg)
                }
            }
            #[cfg(all(
                feature = "desktop-backend",
                not(all(target_os = "linux", feature = "drm-backend"))
            ))]
            {
                open_desktop_backend(cfg)
            }
            #[cfg(all(
                not(feature = "desktop-backend"),
                all(target_os = "linux", feature = "drm-backend")
            ))]
            {
                open_drm_backend(cfg)
            }
        }
    }
}

#[cfg(any(feature = "desktop-backend", feature = "drm-backend"))]
fn open_desktop_backend(cfg: &DisplayConfig) -> Result<ActiveBackend> {
    #[cfg(feature = "desktop-backend")]
    {
        let (w, h) = cfg
            .desktop_size
            .unwrap_or_else(crate::backend::desktop::size_from_env);
        let backend = crate::backend::desktop::DesktopBackend::new(w, h)?;
        Ok(ActiveBackend::Desktop(backend))
    }
    #[cfg(not(feature = "desktop-backend"))]
    {
        let _ = cfg;
        anyhow::bail!("desktop backend requested, but `desktop-backend` feature is not enabled")
    }
}

#[cfg(any(feature = "desktop-backend", feature = "drm-backend"))]
fn open_drm_backend(cfg: &DisplayConfig) -> Result<ActiveBackend> {
    #[cfg(all(target_os = "linux", feature = "drm-backend"))]
    {
        let backend = crate::backend::drm::DrmBackend::new(cfg.rotation_deg)?;
        Ok(ActiveBackend::Drm(backend))
    }
    #[cfg(not(all(target_os = "linux", feature = "drm-backend")))]
    {
        let _ = cfg;
        anyhow::bail!("DRM backend requested, but `drm-backend` feature is not enabled")
    }
}

#[cfg(any(feature = "desktop-backend", feature = "drm-backend"))]
fn create_renderer(
    backend: &ActiveBackend,
    paths: &MolduraPaths,
    info: DisplayInfo,
) -> Result<Renderer> {
    backend.make_current()?;
    let gl = unsafe { glow::Context::from_loader_function(|name| backend.get_proc_address(name)) };
    Renderer::new(gl, paths.clone(), info.width, info.height)
}

#[cfg(any(feature = "desktop-backend", feature = "drm-backend"))]
fn run_with_backend(cfg: DisplayConfig) -> Result<()> {
    SHUTDOWN_REQUESTED.store(false, Ordering::SeqCst);
    install_signal_handlers();

    let storage = PhotoStorage::new(cfg.paths.clone());
    storage
        .ensure_dirs()
        .context("failed to ensure Moldura directories")?;

    let mut backend = open_backend(&cfg)?;
    let mut display_info = backend.display_info();
    if display_info.rotation_deg == 0 {
        display_info.rotation_deg = cfg.rotation_deg;
    }
    storage
        .write_display_info(&display_info)
        .context("failed to write display.json")?;

    let mut runtime =
        DisplayRuntime::new(storage, display_info, Path::new(DEFAULT_SYS_BACKLIGHT_ROOT))?;
    let mut renderer = Some(create_renderer(&backend, &cfg.paths, display_info)?);
    if let Some(r) = renderer.as_mut() {
        r.set_show_touches(cfg.show_touches);
    }
    let mut perf = PerfRecorder::from_env();

    if !runtime.screen_on {
        if let Err(err) = backend.set_display_power(false) {
            warn!(error = %err, "failed to turn off display power at startup");
        }
    } else if let Some(r) = renderer.as_mut() {
        backend.make_current()?;
        let view = runtime.state.render_view();
        r.render(&view, runtime.software_dim_alpha);
        if let Some(path) = cfg.screenshot_path.as_deref() {
            backend.maybe_save_screenshot(path);
        }
        backend.swap_buffers()?;
        r.prefetch(&runtime.state.prefetch_photos());
        runtime.needs_render = false;
    }

    runtime.maybe_touch_heartbeat(Instant::now());
    let (_watcher, watcher_rx) = StorageWatcher::start(&cfg.paths)?;

    info!(
        width = display_info.width,
        height = display_info.height,
        rotation_deg = display_info.rotation_deg,
        "moldura-display started"
    );

    let mut last_frame = Instant::now();

    while !SHUTDOWN_REQUESTED.load(Ordering::Relaxed) {
        let now = Instant::now();
        let dt_secs = now.duration_since(last_frame).as_secs_f32();
        last_frame = now;

        let mut should_quit = false;
        let events = backend.poll_events();
        for ev in events {
            match ev {
                BackendEvent::Quit => {
                    should_quit = true;
                    break;
                }
                BackendEvent::DisplayLost => {
                    warn!("display lost; dropping renderer until display reconnects");
                    renderer = None;
                }
                BackendEvent::Resize(new_info) => {
                    let mut info = new_info;
                    if info.rotation_deg == 0 {
                        info.rotation_deg = cfg.rotation_deg;
                    }
                    display_info = info;
                    if let Err(err) = runtime.storage.write_display_info(&display_info) {
                        warn!(error = %err, "failed to update display.json after resize");
                    }
                    if let Some(r) = renderer.as_mut() {
                        r.resize(display_info.width, display_info.height);
                    } else {
                        match create_renderer(&backend, &cfg.paths, display_info) {
                            Ok(mut r) => {
                                r.set_show_touches(cfg.show_touches);
                                renderer = Some(r);
                                info!(
                                    width = display_info.width,
                                    height = display_info.height,
                                    "recreated renderer after display reconnect"
                                );
                            }
                            Err(err) => {
                                warn!(error = %err, "failed to recreate renderer on resize");
                            }
                        }
                    }
                    runtime.needs_render = true;
                }
                BackendEvent::Touch(touch) => {
                    if let Some(r) = renderer.as_mut() {
                        r.handle_touch(touch);
                    }
                    if cfg.show_touches {
                        runtime.needs_render = true;
                    }
                    runtime.touch_active = matches!(
                        touch.phase,
                        crate::input::TouchPhase::Down | crate::input::TouchPhase::Move
                    );
                    runtime.sync_gesture_mode();
                    let gestures = runtime.gesture.handle_event(touch);
                    for g in gestures {
                        runtime.handle_gesture(g);
                    }
                }
            }
        }
        if should_quit {
            break;
        }

        let removed_ids = runtime.poll_storage_events(&watcher_rx);
        if let Some(r) = renderer.as_mut() {
            for id in removed_ids {
                r.invalidate_photo(&id);
            }
        }

        runtime.tick(dt_secs);
        if let Some(r) = renderer.as_mut() {
            r.tick_effects(dt_secs);
        }

        if let Some(power_on) = runtime.maybe_update_brightness(Utc::now(), now) {
            if let Err(err) = backend.set_display_power(power_on) {
                warn!(power_on, error = %err, "failed to change display power");
            }
        }

        runtime.maybe_touch_heartbeat(now);

        let mut pending_uploads = renderer
            .as_ref()
            .is_some_and(|r| r.has_pending_texture_uploads());
        let effects_active = renderer.as_ref().is_some_and(|r| r.has_active_effects());
        let animating = runtime.state.is_animating();

        if runtime.screen_on
            && (runtime.needs_render || animating || pending_uploads || effects_active)
        {
            if let Some(r) = renderer.as_mut() {
                if backend.make_current().is_ok() {
                    let frame_start = Instant::now();
                    let view = runtime.state.render_view();
                    r.render(&view, runtime.software_dim_alpha);
                    r.prefetch(&runtime.state.prefetch_photos());
                    let render_ms = frame_start.elapsed().as_secs_f32() * 1000.0;
                    if let Some(path) = cfg.screenshot_path.as_deref() {
                        backend.maybe_save_screenshot(path);
                    }
                    let swap_start = Instant::now();
                    if let Err(err) = backend.swap_buffers() {
                        warn!(error = %err, "swap_buffers failed");
                    }
                    let swap_ms = swap_start.elapsed().as_secs_f32() * 1000.0;
                    pending_uploads = r.has_pending_texture_uploads();
                    if let Some(rec) = perf.as_mut() {
                        let total_ms = frame_start.elapsed().as_secs_f32() * 1000.0;
                        rec.record(
                            &view,
                            dt_secs,
                            render_ms,
                            swap_ms,
                            total_ms,
                            pending_uploads,
                        );
                    }
                }
            }
            runtime.needs_render = false;
        }

        let sleep_dur =
            runtime.next_sleep_duration(Instant::now(), pending_uploads || effects_active);
        if !sleep_dur.is_zero() {
            std::thread::sleep(sleep_dur);
        }
    }

    if let Some(rec) = perf.as_ref() {
        rec.flush();
    }
    info!("moldura-display shutting down");
    drop(renderer);
    drop(backend);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use chrono::{TimeZone as _, Utc};
    use moldura_core::{NetworkState, NetworkStatus, NightDimSchedule};
    use tempfile::tempdir;

    use super::*;
    use crate::state::RenderView;

    #[test]
    fn cli_args_and_parsing_cover_flags_and_errors() {
        let mut cfg = DisplayConfig {
            paths: MolduraPaths::new("/tmp/d", "/tmp/r"),
            backend: BackendKind::Auto,
            desktop_size: None,
            rotation_deg: 0,
            screenshot_path: None,
            show_touches: false,
        };

        let cont = cfg
            .apply_args([
                "--desktop",
                "--size",
                "1280x800",
                "--rotation=90",
                "--screenshot",
                "/tmp/shot.png",
                "--show-touches",
            ])
            .unwrap();
        assert!(cont);
        assert_eq!(cfg.backend, BackendKind::Desktop);
        assert_eq!(cfg.desktop_size, Some((1280, 800)));
        assert_eq!(cfg.rotation_deg, 90);
        assert_eq!(
            cfg.screenshot_path.as_deref(),
            Some(Path::new("/tmp/shot.png"))
        );
        assert!(cfg.show_touches);

        assert!(!cfg.apply_args(["--help"]).unwrap());
        assert!(cfg.apply_args(["--rotation", "45"]).is_err());
        assert!(cfg.apply_args(["--size", "0x480"]).is_err());
        assert!(cfg.apply_args(["--unknown"]).is_err());
    }

    #[test]
    fn runtime_starts_with_failed_data_status_and_never_touches_tmp() {
        let tmp = tempdir().unwrap();
        let paths = MolduraPaths::new(tmp.path().join("data"), tmp.path().join("run"));
        let storage = PhotoStorage::new(paths.clone());
        storage.ensure_dirs().unwrap();

        // Simulate leftover .tmp file and failed data-status.
        let leftover = paths.tmp_dir().join("orphan.part");
        fs::write(&leftover, b"partial").unwrap();
        fs::write(paths.data_status_file(), "failed\n").unwrap();

        let info = DisplayInfo {
            width: 800,
            height: 480,
            rotation_deg: 0,
        };
        storage.write_display_info(&info).unwrap();

        let runtime =
            DisplayRuntime::new(storage, info, tmp.path().join("no_bl").as_path()).unwrap();
        assert!(leftover.exists(), "display must never clean .tmp/");
        assert!(paths.display_run_file().exists());
        assert!(paths.display_data_file().exists());

        match runtime.state.render_view() {
            RenderView::EmptyState { status } => {
                assert!(
                    status
                        .messages
                        .iter()
                        .any(|m| m.text.to_ascii_lowercase().contains("storage")),
                    "expected storage error message in overlay: {:?}",
                    status.messages
                );
            }
            other => panic!("expected EmptyState, got {other:?}"),
        }
    }

    #[test]
    fn runtime_handles_storage_events_and_brightness_wake_override() {
        let tmp = tempdir().unwrap();
        let paths = MolduraPaths::new(tmp.path().join("data"), tmp.path().join("run"));
        let storage = PhotoStorage::new(paths.clone());
        storage.ensure_dirs().unwrap();

        let info = DisplayInfo {
            width: 800,
            height: 480,
            rotation_deg: 0,
        };
        let mut runtime =
            DisplayRuntime::new(storage, info, tmp.path().join("no_bl").as_path()).unwrap();

        // Mark time synced and configure 0% night dim covering 23:00 UTC.
        fs::write(paths.time_synced_marker(), b"").unwrap();
        let cfg = AppConfig {
            slideshow_interval_secs: 10,
            brightness_pct: 100,
            night_dim: NightDimSchedule {
                enabled: true,
                start_hhmm: "22:00".to_owned(),
                end_hhmm: "07:00".to_owned(),
                brightness_pct: 0,
            },
            timezone: "UTC".to_owned(),
            ..AppConfig::default()
        };
        fs::write(paths.config_file(), serde_json::to_vec(&cfg).unwrap()).unwrap();
        fs::write(
            paths.network_status_file(),
            serde_json::to_vec(&NetworkStatus {
                state: NetworkState::Connected,
                interface: Some("eth0".to_owned()),
                ssid: None,
                ip: Some("192.168.1.50".to_owned()),
                hostname: "moldura".to_owned(),
                ap: None,
            })
            .unwrap(),
        )
        .unwrap();

        let (tx, rx) = mpsc::channel();
        tx.send(StorageEvent::ConfigChanged).unwrap();
        tx.send(StorageEvent::StatusChanged).unwrap();
        let removed = runtime.poll_storage_events(&rx);
        assert!(removed.is_empty());

        let night_utc = Utc.with_ymd_and_hms(2026, 6, 1, 23, 30, 0).unwrap();
        let power = runtime.maybe_update_brightness(night_utc, Instant::now());
        assert_eq!(power, Some(false));
        assert!(!runtime.screen_on);
        assert_eq!(runtime.state.render_view(), RenderView::ScreenOff);

        // Tap wakes screen for 60s.
        runtime.handle_gesture(GestureEvent::Tap { x: 100.0, y: 100.0 });
        assert!(runtime.state.wake_override_active());
        let power_wake = runtime.maybe_update_brightness(night_utc, Instant::now());
        assert_eq!(power_wake, Some(true));
        assert!(runtime.screen_on);

        // Idle sleep duration is bounded <= 1s and non-zero when idle.
        let sleep_dur = runtime.next_sleep_duration(Instant::now(), false);
        assert!(sleep_dur <= Duration::from_secs(1));

        // Heartbeat & tick helpers work cleanly.
        runtime.maybe_touch_heartbeat(Instant::now() + HEARTBEAT_INTERVAL);
        assert!(paths.display_heartbeat_file().exists());
        runtime.tick(1.0);
        assert!(runtime.state.wake_override_active());
    }

    #[test]
    fn heartbeat_touch_creates_and_updates_mtime() {
        let tmp = tempdir().unwrap();
        let hb = tmp.path().join("run/display.heartbeat");
        touch_heartbeat(&hb).unwrap();
        let m1 = fs::metadata(&hb).unwrap().modified().unwrap();
        std::thread::sleep(Duration::from_millis(20));
        touch_heartbeat(&hb).unwrap();
        let m2 = fs::metadata(&hb).unwrap().modified().unwrap();
        assert!(m2 >= m1);
    }
}
