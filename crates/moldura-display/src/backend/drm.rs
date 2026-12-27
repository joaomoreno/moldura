use std::collections::HashMap;
use std::ffi::c_void;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use drm::control::{
    connector, crtc, framebuffer, property, Device as ControlDevice, Event as DrmEvent, Mode,
    ModeFlags, ModeTypeFlags, PageFlipFlags,
};
use drm::Device as DrmDevice;
use evdev::{AbsoluteAxisType, EventType, InputEvent, Key, Synchronization};
use gbm::{AsRaw, BufferObject, BufferObjectFlags, Format as GbmFormat};
use khronos_egl as egl;
use moldura_core::DisplayInfo;
use tracing::{debug, info, warn};

use crate::backend::{BackendEvent, DisplayBackend};
use crate::input::{map_normalized_touch, TouchEvent, TouchPhase};

const DRI_DIR: &str = "/dev/dri";
const DISPLAY_RETRY_INTERVAL: Duration = Duration::from_secs(2);
const INPUT_RESCAN_INTERVAL: Duration = Duration::from_secs(3);
const EGL_PLATFORM_GBM_KHR: egl::Enum = 0x31D7;

// Linux fcntl constants for O_NONBLOCK on x86_64 and aarch64.
const F_GETFL: i32 = 3;
const F_SETFL: i32 = 4;
const O_NONBLOCK: i32 = 0o4000;

unsafe extern "C" {
    fn fcntl(fd: i32, cmd: i32, ...) -> i32;
}

struct Card(File);

impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl DrmDevice for Card {}
impl ControlDevice for Card {}

enum EglApi {
    V1_5(egl::DynamicInstance<egl::EGL1_5>),
    V1_4(egl::DynamicInstance<egl::EGL1_4>),
}

macro_rules! egl_call {
    ($self:expr, $method:ident $(, $arg:expr)*) => {
        match $self {
            EglApi::V1_5(inst) => inst.$method($($arg),*),
            EglApi::V1_4(inst) => inst.$method($($arg),*),
        }
    };
}

impl EglApi {
    fn load() -> Result<Self> {
        if let Ok(egl15) = unsafe { egl::DynamicInstance::<egl::EGL1_5>::load_required() } {
            return Ok(Self::V1_5(egl15));
        }
        let egl14 = unsafe { egl::DynamicInstance::<egl::EGL1_4>::load_required() }
            .map_err(|e| anyhow!("failed to load libEGL.so.1: {e}"))?;
        Ok(Self::V1_4(egl14))
    }

    unsafe fn get_gbm_display(&self, gbm_ptr: *mut c_void) -> Result<egl::Display> {
        match self {
            Self::V1_5(inst) => inst
                .get_platform_display(EGL_PLATFORM_GBM_KHR, gbm_ptr, &[egl::ATTRIB_NONE])
                .map_err(|e| anyhow!("eglGetPlatformDisplay(GBM) failed: {e}")),
            Self::V1_4(inst) => inst
                .get_display(gbm_ptr)
                .ok_or_else(|| anyhow!("eglGetDisplay(GBM) returned EGL_NO_DISPLAY")),
        }
    }

    fn get_proc_address(&self, name: &str) -> *const c_void {
        egl_call!(self, get_proc_address, name).map_or(std::ptr::null(), |f| f as *const c_void)
    }
}

struct ActiveDrm {
    // Field drop order matters: EGL resources -> front BO -> GBM surface -> GBM device.
    egl: EglApi,
    egl_display: egl::Display,
    egl_context: egl::Context,
    egl_surface: egl::Surface,
    prev_front: Option<(BufferObject<()>, framebuffer::Handle)>,
    gbm_surface: gbm::Surface<()>,
    gbm: gbm::Device<Card>,
    connector: connector::Handle,
    crtc: crtc::Handle,
    mode: Mode,
    panel_w: u32,
    panel_h: u32,
    dpms_prop: Option<DpmsProperty>,
    original_crtc: Option<crtc::Info>,
}

#[derive(Debug, Clone, Copy)]
struct DpmsProperty {
    handle: property::Handle,
    on_value: u64,
    off_value: u64,
}

impl ActiveDrm {
    fn make_current(&self) -> Result<()> {
        egl_call!(
            &self.egl,
            make_current,
            self.egl_display,
            Some(self.egl_surface),
            Some(self.egl_surface),
            Some(self.egl_context)
        )
        .map_err(|e| anyhow!("eglMakeCurrent failed: {e}"))
    }

    fn swap_buffers(&mut self) -> Result<()> {
        egl_call!(&self.egl, swap_buffers, self.egl_display, self.egl_surface)
            .map_err(|e| anyhow!("eglSwapBuffers failed: {e}"))?;

        let bo = unsafe { self.gbm_surface.lock_front_buffer() }
            .map_err(|e| anyhow!("gbm_surface_lock_front_buffer failed: {e}"))?;
        let fb = self
            .gbm
            .add_framebuffer(&bo, 24, 32)
            .context("drmModeAddFB failed")?;

        if self.prev_front.is_none() {
            if let Err(err) = self.gbm.set_crtc(
                self.crtc,
                Some(fb),
                (0, 0),
                &[self.connector],
                Some(self.mode),
            ) {
                let _ = self.gbm.destroy_framebuffer(fb);
                drop(bo);
                return Err(err.into());
            }
        } else {
            if let Err(err) = self
                .gbm
                .page_flip(self.crtc, fb, PageFlipFlags::EVENT, None)
            {
                let _ = self.gbm.destroy_framebuffer(fb);
                drop(bo);
                return Err(err.into());
            }
            if let Err(err) = self.wait_page_flip() {
                let _ = self.gbm.destroy_framebuffer(fb);
                drop(bo);
                return Err(err);
            }
        }

        if let Some((old_bo, old_fb)) = self.prev_front.replace((bo, fb)) {
            let _ = self.gbm.destroy_framebuffer(old_fb);
            drop(old_bo);
        }

        Ok(())
    }

    fn wait_page_flip(&self) -> Result<()> {
        loop {
            match self.gbm.receive_events() {
                Ok(events) => {
                    for event in events {
                        if matches!(event, DrmEvent::PageFlip(_)) {
                            return Ok(());
                        }
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) => return Err(err.into()),
            }
        }
    }

    fn set_power(&mut self, on: bool) -> Result<()> {
        if let Some(dpms) = self.dpms_prop {
            let val = if on { dpms.on_value } else { dpms.off_value };
            self.gbm
                .set_property(self.connector, dpms.handle, val)
                .context("failed to set DRM DPMS property")?;
        } else if !on {
            self.gbm
                .set_crtc(self.crtc, None, (0, 0), &[], None)
                .context("failed to disable CRTC for screen power off")?;
            if let Some((old_bo, old_fb)) = self.prev_front.take() {
                let _ = self.gbm.destroy_framebuffer(old_fb);
                drop(old_bo);
            }
        } else {
            // Re-enable CRTC on next swap_buffers by clearing prev_front.
            if let Some((old_bo, old_fb)) = self.prev_front.take() {
                let _ = self.gbm.destroy_framebuffer(old_fb);
                drop(old_bo);
            }
        }
        Ok(())
    }
}

impl Drop for ActiveDrm {
    fn drop(&mut self) {
        let _ = egl_call!(&self.egl, make_current, self.egl_display, None, None, None);
        let _ = egl_call!(
            &self.egl,
            destroy_surface,
            self.egl_display,
            self.egl_surface
        );
        let _ = egl_call!(
            &self.egl,
            destroy_context,
            self.egl_display,
            self.egl_context
        );
        let _ = egl_call!(&self.egl, terminate, self.egl_display);

        if let Some((old_bo, old_fb)) = self.prev_front.take() {
            let _ = self.gbm.destroy_framebuffer(old_fb);
            drop(old_bo);
        }

        if let Some(orig) = self.original_crtc {
            let connectors = if orig.framebuffer().is_some() && orig.mode().is_some() {
                vec![self.connector]
            } else {
                Vec::new()
            };
            let _ = self.gbm.set_crtc(
                orig.handle(),
                orig.framebuffer(),
                orig.position(),
                &connectors,
                orig.mode(),
            );
        }
    }
}

pub struct DrmBackend {
    info: DisplayInfo,
    rotation_deg: u16,
    max_mode_pixels: Option<u64>,
    active: Option<ActiveDrm>,
    input: InputManager,
    power_on: bool,
    pending_display_lost: bool,
    last_discovery_attempt: Option<Instant>,
}

impl DrmBackend {
    pub fn new(rotation_deg: u16) -> Result<Self> {
        let normalized_rot = normalize_rotation(rotation_deg);
        let max_mode_pixels = max_mode_pixels_from_env();
        match max_mode_pixels {
            Some(px) => info!("auto mode selection capped at {px} pixels (MOLDURA_MAX_RESOLUTION)"),
            None => info!("auto mode selection uncapped (MOLDURA_MAX_RESOLUTION=native)"),
        }
        let active = loop {
            match try_open_active_drm(max_mode_pixels) {
                Ok(Some(active)) => break active,
                Ok(None) => {
                    warn!(
                        "no connected DRM/KMS display found under {}; retrying in {}s",
                        DRI_DIR,
                        DISPLAY_RETRY_INTERVAL.as_secs()
                    );
                    std::thread::sleep(DISPLAY_RETRY_INTERVAL);
                }
                Err(err) => {
                    warn!(
                        "DRM/KMS initialization error: {err:#}; retrying in {}s",
                        DISPLAY_RETRY_INTERVAL.as_secs()
                    );
                    std::thread::sleep(DISPLAY_RETRY_INTERVAL);
                }
            }
        };

        let info = compute_display_info(active.panel_w, active.panel_h, normalized_rot);
        info!(
            "DRM/KMS display ready: {}x{} (panel {}x{}, rotation {}°)",
            info.width, info.height, active.panel_w, active.panel_h, info.rotation_deg
        );

        let input = InputManager::scan_initial(active.panel_w, active.panel_h, normalized_rot);

        Ok(Self {
            info,
            rotation_deg: normalized_rot,
            max_mode_pixels,
            active: Some(active),
            input,
            power_on: true,
            pending_display_lost: false,
            last_discovery_attempt: None,
        })
    }
}

impl DisplayBackend for DrmBackend {
    fn display_info(&self) -> DisplayInfo {
        self.info
    }

    fn poll_events(&mut self) -> Vec<BackendEvent> {
        let mut out = Vec::new();

        if self.pending_display_lost {
            self.pending_display_lost = false;
            out.push(BackendEvent::DisplayLost);
        }

        if self.active.is_none() {
            let should_retry = self
                .last_discovery_attempt
                .is_none_or(|t| t.elapsed() >= DISPLAY_RETRY_INTERVAL);
            if should_retry {
                self.last_discovery_attempt = Some(Instant::now());
                match try_open_active_drm(self.max_mode_pixels) {
                    Ok(Some(active)) => {
                        let new_info =
                            compute_display_info(active.panel_w, active.panel_h, self.rotation_deg);
                        info!(
                            "DRM/KMS display reconnected: {}x{} (panel {}x{}, rotation {}°)",
                            new_info.width,
                            new_info.height,
                            active.panel_w,
                            active.panel_h,
                            new_info.rotation_deg
                        );
                        self.info = new_info;
                        self.input
                            .update_panel_geometry(active.panel_w, active.panel_h);
                        self.active = Some(active);
                        if !self.power_on {
                            if let Some(act) = self.active.as_mut() {
                                let _ = act.set_power(false);
                            }
                        }
                        out.push(BackendEvent::Resize(new_info));
                    }
                    Ok(None) => {
                        debug!("DRM/KMS hotplug poll: still no connected display");
                    }
                    Err(err) => {
                        warn!("DRM/KMS hotplug discovery error: {err:#}");
                    }
                }
            }
        }

        self.input.poll(&mut out);
        out
    }

    fn make_current(&self) -> Result<()> {
        let active = self
            .active
            .as_ref()
            .ok_or_else(|| anyhow!("DRM/KMS display is not currently connected"))?;
        active.make_current()
    }

    fn swap_buffers(&mut self) -> Result<()> {
        if !self.power_on {
            return Ok(());
        }
        let Some(active) = self.active.as_mut() else {
            return Ok(());
        };
        if let Err(err) = active.swap_buffers() {
            if is_disconnect_anyhow(&err) {
                warn!("DRM/KMS display disconnected during swap_buffers: {err:#}");
                self.active = None;
                self.pending_display_lost = true;
                self.last_discovery_attempt = Some(Instant::now());
                return Ok(());
            }
            return Err(err);
        }
        Ok(())
    }

    fn get_proc_address(&self, name: &str) -> *const c_void {
        self.active
            .as_ref()
            .map_or(std::ptr::null(), |act| act.egl.get_proc_address(name))
    }

    fn set_display_power(&mut self, on: bool) -> Result<()> {
        self.power_on = on;
        if let Some(active) = self.active.as_mut() {
            active.set_power(on)?;
        }
        Ok(())
    }
}

fn try_open_active_drm(max_mode_pixels: Option<u64>) -> Result<Option<ActiveDrm>> {
    let cards = discover_dri_cards_in(Path::new(DRI_DIR));
    if cards.is_empty() {
        return Ok(None);
    }

    for card_path in cards {
        let file = match OpenOptions::new().read(true).write(true).open(&card_path) {
            Ok(f) => f,
            Err(err) => {
                debug!("skipping {}: {err}", card_path.display());
                continue;
            }
        };
        let card = Card(file);

        let resources = match card.resource_handles() {
            Ok(res) if !res.connectors().is_empty() && !res.crtcs().is_empty() => res,
            Ok(_) => {
                debug!(
                    "{} has no KMS connectors/CRTCs (render-only node); skipping",
                    card_path.display()
                );
                continue;
            }
            Err(err) => {
                debug!(
                    "{} failed resource_handles ({err}); skipping",
                    card_path.display()
                );
                continue;
            }
        };

        for &conn_handle in resources.connectors() {
            let conn = match card.get_connector(conn_handle, true) {
                Ok(c) => c,
                Err(_) => continue,
            };
            if conn.state() != connector::State::Connected || conn.modes().is_empty() {
                continue;
            }

            let Some(mode) = select_mode(conn.modes(), max_mode_pixels) else {
                continue;
            };

            let Some(crtc_handle) = find_crtc_for_connector(&card, &resources, &conn) else {
                continue;
            };

            let original_crtc = card.get_crtc(crtc_handle).ok();
            let dpms_prop = find_dpms_property(&card, conn_handle);
            let (mode_w, mode_h) = mode.size();
            let panel_w = u32::from(mode_w);
            let panel_h = u32::from(mode_h);

            let gbm = gbm::Device::new(card)
                .with_context(|| format!("gbm::Device::new failed for {}", card_path.display()))?;
            let gbm_surface = gbm
                .create_surface::<()>(
                    panel_w,
                    panel_h,
                    GbmFormat::Xrgb8888,
                    BufferObjectFlags::SCANOUT | BufferObjectFlags::RENDERING,
                )
                .context("gbm::Device::create_surface(XRGB8888) failed")?;

            let egl = EglApi::load()?;
            let egl_display = unsafe { egl.get_gbm_display(gbm.as_raw() as *mut c_void)? };
            let (_major, _minor) = egl_call!(&egl, initialize, egl_display)
                .map_err(|e| anyhow!("eglInitialize failed: {e}"))?;
            egl_call!(&egl, bind_api, egl::OPENGL_ES_API)
                .map_err(|e| anyhow!("eglBindAPI(OPENGL_ES_API) failed: {e}"))?;

            let config = choose_xrgb8888_config(&egl, egl_display)?;
            let ctx_attribs = [egl::CONTEXT_CLIENT_VERSION, 2, egl::NONE];
            let egl_context = egl_call!(
                &egl,
                create_context,
                egl_display,
                config,
                None,
                &ctx_attribs
            )
            .map_err(|e| anyhow!("eglCreateContext(GLES2) failed: {e}"))?;

            let egl_surface = unsafe {
                egl_call!(
                    &egl,
                    create_window_surface,
                    egl_display,
                    config,
                    gbm_surface.as_raw() as egl::NativeWindowType,
                    None
                )
            }
            .map_err(|e| anyhow!("eglCreateWindowSurface failed: {e}"))?;

            egl_call!(
                &egl,
                make_current,
                egl_display,
                Some(egl_surface),
                Some(egl_surface),
                Some(egl_context)
            )
            .map_err(|e| anyhow!("eglMakeCurrent failed: {e}"))?;

            info!(
                "selected DRM card {} (connector {:?}, crtc {:?}, mode {}x{})",
                card_path.display(),
                conn_handle,
                crtc_handle,
                panel_w,
                panel_h
            );

            return Ok(Some(ActiveDrm {
                egl,
                egl_display,
                egl_context,
                egl_surface,
                prev_front: None,
                gbm_surface,
                gbm,
                connector: conn_handle,
                crtc: crtc_handle,
                mode,
                panel_w,
                panel_h,
                dpms_prop,
                original_crtc,
            }));
        }
    }

    Ok(None)
}

fn choose_xrgb8888_config(egl: &EglApi, display: egl::Display) -> Result<egl::Config> {
    let attribs = [
        egl::SURFACE_TYPE,
        egl::WINDOW_BIT,
        egl::RENDERABLE_TYPE,
        egl::OPENGL_ES2_BIT,
        egl::RED_SIZE,
        8,
        egl::GREEN_SIZE,
        8,
        egl::BLUE_SIZE,
        8,
        egl::NONE,
    ];
    let mut configs = Vec::with_capacity(64);
    egl_call!(egl, choose_config, display, &attribs, &mut configs)
        .map_err(|e| anyhow!("eglChooseConfig failed: {e}"))?;

    if configs.is_empty() {
        return Err(anyhow!("no matching EGLConfig for GLES2 + XRGB8888"));
    }

    let target_visual = GbmFormat::Xrgb8888 as egl::Int;
    for &cfg in &configs {
        if let Ok(vis) = egl_call!(egl, get_config_attrib, display, cfg, egl::NATIVE_VISUAL_ID) {
            if vis == target_visual {
                return Ok(cfg);
            }
        }
    }

    Ok(configs[0])
}

fn find_crtc_for_connector(
    card: &Card,
    resources: &drm::control::ResourceHandles,
    conn: &connector::Info,
) -> Option<crtc::Handle> {
    if let Some(enc_handle) = conn.current_encoder() {
        if let Ok(enc) = card.get_encoder(enc_handle) {
            if let Some(crtc) = enc.crtc() {
                return Some(crtc);
            }
        }
    }

    for &enc_handle in conn.encoders() {
        if let Ok(enc) = card.get_encoder(enc_handle) {
            if let Some(crtc) = resources
                .filter_crtcs(enc.possible_crtcs())
                .into_iter()
                .next()
            {
                return Some(crtc);
            }
        }
    }
    None
}

fn find_dpms_property(card: &Card, conn: connector::Handle) -> Option<DpmsProperty> {
    let props = card.get_properties(conn).ok()?;
    for (&handle, _) in props.iter() {
        let Ok(info) = card.get_property(handle) else {
            continue;
        };
        if info.name().to_str() == Ok("DPMS") {
            return Some(DpmsProperty {
                handle,
                on_value: 0,
                off_value: 3,
            });
        }
    }
    None
}

fn discover_dri_cards_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut cards: Vec<(u32, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let s = name.to_str()?;
            let num_str = s.strip_prefix("card")?;
            if num_str.is_empty() || !num_str.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            let num = num_str.parse::<u32>().ok()?;
            Some((num, entry.path()))
        })
        .collect();

    cards.sort_by_key(|(num, _)| *num);
    cards.into_iter().map(|(_, path)| path).collect()
}

/// Default cap for automatic mode selection: 1920x1200 worth of pixels.
///
/// 4K TVs often advertise 2160p as their preferred mode. Rendering the slideshow
/// at that size quadruples GPU fill rate and scanout CMA use on the Pi 4 for no
/// visible gain at photo-frame viewing distances. Pixel count (not width/height)
/// is capped so natively portrait DSI panels (e.g. 720x1280) are unaffected.
const DEFAULT_MAX_MODE_PIXELS: u64 = 1920 * 1200;

/// Reads `MOLDURA_MAX_RESOLUTION` (`WIDTHxHEIGHT` or `native`; set from
/// `MAX_RESOLUTION=` in `/boot/moldura.conf`).
fn max_mode_pixels_from_env() -> Option<u64> {
    match std::env::var("MOLDURA_MAX_RESOLUTION") {
        Ok(v) => parse_max_resolution(&v).unwrap_or_else(|| {
            warn!(value = %v, "invalid MOLDURA_MAX_RESOLUTION; using default 1920x1200");
            Some(DEFAULT_MAX_MODE_PIXELS)
        }),
        Err(_) => Some(DEFAULT_MAX_MODE_PIXELS),
    }
}

/// `None` = invalid value, `Some(None)` = no cap (`native`), `Some(Some(px))` = cap.
fn parse_max_resolution(raw: &str) -> Option<Option<u64>> {
    let v = raw.trim().to_ascii_lowercase();
    if v.is_empty() {
        return Some(Some(DEFAULT_MAX_MODE_PIXELS));
    }
    if v == "native" {
        return Some(None);
    }
    let (w, h) = v.split_once('x')?;
    let w: u64 = w.trim().parse().ok()?;
    let h: u64 = h.trim().parse().ok()?;
    if w == 0 || h == 0 {
        return None;
    }
    Some(Some(w * h))
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ModeDesc {
    w: u32,
    h: u32,
    refresh: u32,
    preferred: bool,
    interlaced: bool,
}

impl ModeDesc {
    fn from_mode(m: &Mode) -> Self {
        let (w, h) = m.size();
        Self {
            w: u32::from(w),
            h: u32::from(h),
            refresh: m.vrefresh(),
            preferred: m.mode_type().contains(ModeTypeFlags::PREFERRED),
            interlaced: m.flags().contains(ModeFlags::INTERLACE),
        }
    }

    fn pixels(&self) -> u64 {
        u64::from(self.w) * u64::from(self.h)
    }
}

fn select_mode(modes: &[Mode], max_pixels: Option<u64>) -> Option<Mode> {
    let descs: Vec<ModeDesc> = modes.iter().map(ModeDesc::from_mode).collect();
    let idx = select_mode_index(&descs, max_pixels)?;
    let chosen = modes[idx];
    let pref = descs.iter().position(|d| d.preferred).unwrap_or(0);
    if idx != pref {
        info!(
            "preferred mode {}x{}@{} exceeds the resolution cap; using {}x{}@{}",
            descs[pref].w,
            descs[pref].h,
            descs[pref].refresh,
            descs[idx].w,
            descs[idx].h,
            descs[idx].refresh
        );
    }
    Some(chosen)
}

/// Picks the connector's preferred mode unless it exceeds `max_pixels`; then the
/// largest progressive mode within the cap, favouring the preferred aspect ratio
/// and a refresh rate close to 60 Hz. Falls back to the preferred mode.
fn select_mode_index(modes: &[ModeDesc], max_pixels: Option<u64>) -> Option<usize> {
    if modes.is_empty() {
        return None;
    }
    let pref_idx = modes.iter().position(|m| m.preferred).unwrap_or(0);
    let pref = modes[pref_idx];
    let Some(max) = max_pixels else {
        return Some(pref_idx);
    };
    if pref.pixels() <= max {
        return Some(pref_idx);
    }

    let pref_aspect = f64::from(pref.w) / f64::from(pref.h.max(1));
    modes
        .iter()
        .enumerate()
        .filter(|(_, m)| !m.interlaced && m.pixels() <= max && m.w > 0 && m.h > 0)
        .max_by_key(|(_, m)| {
            let aspect = f64::from(m.w) / f64::from(m.h);
            let same_aspect = (aspect - pref_aspect).abs() < 0.02;
            let refresh_penalty = m.refresh.abs_diff(60);
            (same_aspect, m.pixels(), std::cmp::Reverse(refresh_penalty))
        })
        .map(|(i, _)| i)
        .or(Some(pref_idx))
}

fn normalize_rotation(rotation_deg: u16) -> u16 {
    match rotation_deg % 360 {
        90 => 90,
        180 => 180,
        270 => 270,
        _ => 0,
    }
}

fn compute_display_info(panel_w: u32, panel_h: u32, rotation_deg: u16) -> DisplayInfo {
    let rot = normalize_rotation(rotation_deg);
    let (width, height) = if rot == 90 || rot == 270 {
        (panel_h, panel_w)
    } else {
        (panel_w, panel_h)
    };
    DisplayInfo {
        width,
        height,
        rotation_deg: rot,
    }
}

fn is_disconnect_io_error(err: &io::Error) -> bool {
    matches!(
        err.raw_os_error(),
        Some(19 /* ENODEV */ | 2 /* ENOENT */ | 5 /* EIO */ | 6 /* ENXIO */ | 108 /* ESHUTDOWN */)
    )
}

fn is_disconnect_anyhow(err: &anyhow::Error) -> bool {
    err.chain()
        .filter_map(|cause| cause.downcast_ref::<io::Error>())
        .any(is_disconnect_io_error)
}

// ---------------------------------------------------------------------------
// evdev touch / keyboard input
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct AxisRange {
    min: i32,
    max: i32,
}

impl AxisRange {
    fn normalize(self, raw: i32) -> f32 {
        if self.max <= self.min {
            return 0.0;
        }
        ((raw - self.min) as f32 / (self.max - self.min) as f32).clamp(0.0, 1.0)
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct MtSlotState {
    tracking_id: Option<i32>,
    raw_x: i32,
    raw_y: i32,
    dirty_down: bool,
    dirty_move: bool,
    dirty_up: bool,
}

#[derive(Debug, Clone)]
enum TouchProtocol {
    MultiTouch {
        x_range: AxisRange,
        y_range: AxisRange,
        current_slot: i32,
        slots: HashMap<i32, MtSlotState>,
    },
    SingleTouch {
        x_range: AxisRange,
        y_range: AxisRange,
        active: bool,
        raw_x: i32,
        raw_y: i32,
        pending_down: bool,
        pending_up: bool,
        moved: bool,
    },
    KeyboardOnly,
}

#[derive(Debug, Clone)]
struct InputDeviceState {
    protocol: TouchProtocol,
    panel_w: u32,
    panel_h: u32,
    rotation_deg: u16,
}

impl InputDeviceState {
    fn new(protocol: TouchProtocol, panel_w: u32, panel_h: u32, rotation_deg: u16) -> Self {
        Self {
            protocol,
            panel_w,
            panel_h,
            rotation_deg: normalize_rotation(rotation_deg),
        }
    }

    fn process_event(&mut self, ev: InputEvent, out: &mut Vec<BackendEvent>) {
        let timestamp = ev
            .timestamp()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();

        match &mut self.protocol {
            TouchProtocol::MultiTouch {
                x_range,
                y_range,
                current_slot,
                slots,
            } => match ev.event_type() {
                EventType::ABSOLUTE => match AbsoluteAxisType(ev.code()) {
                    AbsoluteAxisType::ABS_MT_SLOT => {
                        *current_slot = ev.value();
                    }
                    AbsoluteAxisType::ABS_MT_TRACKING_ID => {
                        let slot = slots.entry(*current_slot).or_default();
                        if ev.value() >= 0 {
                            slot.tracking_id = Some(ev.value());
                            slot.dirty_down = true;
                            slot.dirty_move = false;
                            slot.dirty_up = false;
                        } else if slot.tracking_id.is_some() {
                            slot.dirty_up = true;
                        }
                    }
                    AbsoluteAxisType::ABS_MT_POSITION_X => {
                        let slot = slots.entry(*current_slot).or_default();
                        slot.raw_x = ev.value();
                        if slot.tracking_id.is_some() && !slot.dirty_down {
                            slot.dirty_move = true;
                        }
                    }
                    AbsoluteAxisType::ABS_MT_POSITION_Y => {
                        let slot = slots.entry(*current_slot).or_default();
                        slot.raw_y = ev.value();
                        if slot.tracking_id.is_some() && !slot.dirty_down {
                            slot.dirty_move = true;
                        }
                    }
                    _ => {}
                },
                EventType::SYNCHRONIZATION if ev.code() == Synchronization::SYN_REPORT.0 => {
                    let mut keys: Vec<i32> = slots.keys().copied().collect();
                    keys.sort_unstable();
                    for k in keys {
                        let Some(slot) = slots.get_mut(&k) else {
                            continue;
                        };
                        let id = slot.tracking_id.unwrap_or(k).max(0) as u64;
                        let (x, y) = map_normalized_touch(
                            x_range.normalize(slot.raw_x),
                            y_range.normalize(slot.raw_y),
                            self.panel_w,
                            self.panel_h,
                            self.rotation_deg,
                        );
                        if slot.dirty_down {
                            out.push(BackendEvent::Touch(TouchEvent::new(
                                id,
                                TouchPhase::Down,
                                x,
                                y,
                                timestamp,
                            )));
                            slot.dirty_down = false;
                            slot.dirty_move = false;
                        } else if slot.dirty_move {
                            out.push(BackendEvent::Touch(TouchEvent::new(
                                id,
                                TouchPhase::Move,
                                x,
                                y,
                                timestamp,
                            )));
                            slot.dirty_move = false;
                        }
                        if slot.dirty_up {
                            out.push(BackendEvent::Touch(TouchEvent::new(
                                id,
                                TouchPhase::Up,
                                x,
                                y,
                                timestamp,
                            )));
                            slot.dirty_up = false;
                            slot.tracking_id = None;
                        }
                    }
                }
                EventType::KEY => {
                    if is_quit_key(ev) {
                        out.push(BackendEvent::Quit);
                    }
                }
                _ => {}
            },
            TouchProtocol::SingleTouch {
                x_range,
                y_range,
                active,
                raw_x,
                raw_y,
                pending_down,
                pending_up,
                moved,
            } => match ev.event_type() {
                EventType::ABSOLUTE => match AbsoluteAxisType(ev.code()) {
                    AbsoluteAxisType::ABS_X => {
                        *raw_x = ev.value();
                        *moved = true;
                    }
                    AbsoluteAxisType::ABS_Y => {
                        *raw_y = ev.value();
                        *moved = true;
                    }
                    _ => {}
                },
                EventType::KEY => {
                    let key = Key::new(ev.code());
                    if key == Key::BTN_TOUCH || key == Key::BTN_LEFT {
                        if ev.value() != 0 {
                            *pending_down = true;
                        } else {
                            *pending_up = true;
                        }
                    } else if is_quit_key(ev) {
                        out.push(BackendEvent::Quit);
                    }
                }
                EventType::SYNCHRONIZATION if ev.code() == Synchronization::SYN_REPORT.0 => {
                    let (x, y) = map_normalized_touch(
                        x_range.normalize(*raw_x),
                        y_range.normalize(*raw_y),
                        self.panel_w,
                        self.panel_h,
                        self.rotation_deg,
                    );
                    if *pending_down {
                        *active = true;
                        *pending_down = false;
                        *moved = false;
                        out.push(BackendEvent::Touch(TouchEvent::new(
                            0,
                            TouchPhase::Down,
                            x,
                            y,
                            timestamp,
                        )));
                    } else if *active && *moved {
                        *moved = false;
                        out.push(BackendEvent::Touch(TouchEvent::new(
                            0,
                            TouchPhase::Move,
                            x,
                            y,
                            timestamp,
                        )));
                    }
                    if *pending_up {
                        *pending_up = false;
                        if *active {
                            *active = false;
                            out.push(BackendEvent::Touch(TouchEvent::new(
                                0,
                                TouchPhase::Up,
                                x,
                                y,
                                timestamp,
                            )));
                        }
                    }
                }
                _ => {}
            },
            TouchProtocol::KeyboardOnly => {
                if ev.event_type() == EventType::KEY && is_quit_key(ev) {
                    out.push(BackendEvent::Quit);
                }
            }
        }
    }
}

fn is_quit_key(ev: InputEvent) -> bool {
    ev.value() == 1 && matches!(Key::new(ev.code()), Key::KEY_ESC | Key::KEY_Q)
}

struct OpenedInputDevice {
    path: PathBuf,
    device: evdev::Device,
    state: InputDeviceState,
}

struct InputManager {
    devices: Vec<OpenedInputDevice>,
    panel_w: u32,
    panel_h: u32,
    rotation_deg: u16,
    last_scan: Instant,
}

impl InputManager {
    fn scan_initial(panel_w: u32, panel_h: u32, rotation_deg: u16) -> Self {
        let mut mgr = Self {
            devices: Vec::new(),
            panel_w,
            panel_h,
            rotation_deg,
            last_scan: Instant::now(),
        };
        mgr.rescan();
        if !mgr.has_touch_device() {
            warn!("no evdev touch device found at startup; slideshow will run without touch until one appears");
        }
        mgr
    }

    fn has_touch_device(&self) -> bool {
        self.devices
            .iter()
            .any(|d| !matches!(d.state.protocol, TouchProtocol::KeyboardOnly))
    }

    fn update_panel_geometry(&mut self, panel_w: u32, panel_h: u32) {
        self.panel_w = panel_w;
        self.panel_h = panel_h;
        for dev in &mut self.devices {
            dev.state.panel_w = panel_w;
            dev.state.panel_h = panel_h;
        }
    }

    fn rescan(&mut self) {
        for (path, device) in evdev::enumerate() {
            if self.devices.iter().any(|d| d.path == path) {
                continue;
            }
            let Some(protocol) = detect_touch_protocol(&device) else {
                continue;
            };
            if let Err(err) = set_nonblocking(device.as_raw_fd()) {
                warn!("failed to set O_NONBLOCK on {}: {err}", path.display());
                continue;
            }
            info!(
                "opened evdev input device {} ({})",
                path.display(),
                device.name().unwrap_or("unnamed")
            );
            let state =
                InputDeviceState::new(protocol, self.panel_w, self.panel_h, self.rotation_deg);
            self.devices.push(OpenedInputDevice {
                path,
                device,
                state,
            });
        }
        self.last_scan = Instant::now();
    }

    fn poll(&mut self, out: &mut Vec<BackendEvent>) {
        if self.last_scan.elapsed() >= INPUT_RESCAN_INTERVAL {
            self.rescan();
        }

        let mut disconnected_indices = Vec::new();
        for (idx, dev) in self.devices.iter_mut().enumerate() {
            match dev.device.fetch_events() {
                Ok(events) => {
                    for ev in events {
                        dev.state.process_event(ev, out);
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {}
                Err(err) if is_disconnect_io_error(&err) => {
                    warn!("evdev input device {} disconnected", dev.path.display());
                    disconnected_indices.push(idx);
                }
                Err(err) => {
                    debug!("evdev read error on {}: {err}", dev.path.display());
                }
            }
        }

        for idx in disconnected_indices.into_iter().rev() {
            self.devices.swap_remove(idx);
        }
    }
}

fn detect_touch_protocol(device: &evdev::Device) -> Option<TouchProtocol> {
    let abs_axes = device.supported_absolute_axes();
    let abs_state = device.get_abs_state().ok();

    if let (Some(axes), Some(state)) = (abs_axes, abs_state) {
        if axes.contains(AbsoluteAxisType::ABS_MT_POSITION_X)
            && axes.contains(AbsoluteAxisType::ABS_MT_POSITION_Y)
        {
            let x_info = state[AbsoluteAxisType::ABS_MT_POSITION_X.0 as usize];
            let y_info = state[AbsoluteAxisType::ABS_MT_POSITION_Y.0 as usize];
            return Some(TouchProtocol::MultiTouch {
                x_range: AxisRange {
                    min: x_info.minimum,
                    max: x_info.maximum,
                },
                y_range: AxisRange {
                    min: y_info.minimum,
                    max: y_info.maximum,
                },
                current_slot: 0,
                slots: HashMap::new(),
            });
        }

        let has_touch_btn = device
            .supported_keys()
            .is_some_and(|keys| keys.contains(Key::BTN_TOUCH) || keys.contains(Key::BTN_LEFT));
        if has_touch_btn
            && axes.contains(AbsoluteAxisType::ABS_X)
            && axes.contains(AbsoluteAxisType::ABS_Y)
        {
            let x_info = state[AbsoluteAxisType::ABS_X.0 as usize];
            let y_info = state[AbsoluteAxisType::ABS_Y.0 as usize];
            return Some(TouchProtocol::SingleTouch {
                x_range: AxisRange {
                    min: x_info.minimum,
                    max: x_info.maximum,
                },
                y_range: AxisRange {
                    min: y_info.minimum,
                    max: y_info.maximum,
                },
                active: false,
                raw_x: x_info.minimum,
                raw_y: y_info.minimum,
                pending_down: false,
                pending_up: false,
                moved: false,
            });
        }
    }

    if device
        .supported_keys()
        .is_some_and(|keys| keys.contains(Key::KEY_ESC) || keys.contains(Key::KEY_Q))
    {
        return Some(TouchProtocol::KeyboardOnly);
    }

    None
}

fn set_nonblocking(fd: i32) -> io::Result<()> {
    let flags = unsafe { fcntl(fd, F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    let res = unsafe { fcntl(fd, F_SETFL, flags | O_NONBLOCK) };
    if res < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn syn_report() -> InputEvent {
        InputEvent::new(EventType::SYNCHRONIZATION, Synchronization::SYN_REPORT.0, 0)
    }

    fn md(w: u32, h: u32, refresh: u32, preferred: bool) -> ModeDesc {
        ModeDesc {
            w,
            h,
            refresh,
            preferred,
            interlaced: false,
        }
    }

    #[test]
    fn parses_max_resolution_values() {
        assert_eq!(parse_max_resolution("1920x1080"), Some(Some(1920 * 1080)));
        assert_eq!(parse_max_resolution(" 1280X720 "), Some(Some(1280 * 720)));
        assert_eq!(parse_max_resolution("native"), Some(None));
        assert_eq!(
            parse_max_resolution(""),
            Some(Some(DEFAULT_MAX_MODE_PIXELS))
        );
        assert_eq!(parse_max_resolution("0x1080"), None);
        assert_eq!(parse_max_resolution("big"), None);
        assert_eq!(parse_max_resolution("1920"), None);
    }

    #[test]
    fn keeps_preferred_mode_within_cap() {
        let modes = [md(1920, 1080, 60, false), md(1280, 800, 60, true)];
        assert_eq!(
            select_mode_index(&modes, Some(DEFAULT_MAX_MODE_PIXELS)),
            Some(1)
        );
        // Portrait DSI panel (e.g. Touch Display 2) is not affected by the cap.
        let portrait = [md(720, 1280, 60, true)];
        assert_eq!(
            select_mode_index(&portrait, Some(DEFAULT_MAX_MODE_PIXELS)),
            Some(0)
        );
    }

    #[test]
    fn caps_4k_preferred_mode_to_1080p60_same_aspect() {
        let mut interlaced_1080 = md(1920, 1080, 60, false);
        interlaced_1080.interlaced = true;
        let modes = [
            md(3840, 2160, 30, true),
            md(4096, 2160, 24, false),
            interlaced_1080,
            md(1920, 1080, 50, false),
            md(1920, 1080, 60, false),
            md(1920, 1200, 60, false),
            md(1280, 720, 60, false),
        ];
        // 1920x1200 fits the cap but has a different aspect ratio than 16:9 2160p.
        assert_eq!(
            select_mode_index(&modes, Some(DEFAULT_MAX_MODE_PIXELS)),
            Some(4)
        );
        // native = no cap
        assert_eq!(select_mode_index(&modes, None), Some(0));
        // explicit 720p cap
        assert_eq!(select_mode_index(&modes, Some(1280 * 720)), Some(6));
    }

    #[test]
    fn falls_back_to_preferred_or_first_mode() {
        assert_eq!(select_mode_index(&[], Some(1)), None);
        // nothing fits the cap -> preferred
        let modes = [md(3840, 2160, 60, false), md(2560, 1440, 60, true)];
        assert_eq!(select_mode_index(&modes, Some(100)), Some(1));
        // no preferred flag -> first mode
        let modes = [md(1024, 600, 60, false), md(800, 480, 60, false)];
        assert_eq!(
            select_mode_index(&modes, Some(DEFAULT_MAX_MODE_PIXELS)),
            Some(0)
        );
    }

    #[test]
    fn discover_dri_cards_filters_and_sorts_numerically() {
        let dir = tempdir().unwrap();
        for name in [
            "renderD128",
            "controlD64",
            "card10",
            "card2",
            "card0",
            "card1",
            "cardX",
        ] {
            File::create(dir.path().join(name)).unwrap();
        }

        let found = discover_dri_cards_in(dir.path());
        let names: Vec<String> = found
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["card0", "card1", "card2", "card10"]);
    }

    #[test]
    fn compute_display_info_handles_rotations() {
        assert_eq!(
            compute_display_info(1920, 1080, 0),
            DisplayInfo {
                width: 1920,
                height: 1080,
                rotation_deg: 0,
            }
        );
        assert_eq!(
            compute_display_info(1920, 1080, 90),
            DisplayInfo {
                width: 1080,
                height: 1920,
                rotation_deg: 90,
            }
        );
        assert_eq!(
            compute_display_info(1920, 1080, 180),
            DisplayInfo {
                width: 1920,
                height: 1080,
                rotation_deg: 180,
            }
        );
        assert_eq!(
            compute_display_info(1920, 1080, 270),
            DisplayInfo {
                width: 1080,
                height: 1920,
                rotation_deg: 270,
            }
        );
        assert_eq!(
            compute_display_info(800, 480, 360),
            DisplayInfo {
                width: 800,
                height: 480,
                rotation_deg: 0,
            }
        );
    }

    #[test]
    fn axis_range_normalizes_and_handles_degenerate_bounds() {
        let r = AxisRange { min: 100, max: 500 };
        assert!((r.normalize(100) - 0.0).abs() < 1e-6);
        assert!((r.normalize(300) - 0.5).abs() < 1e-6);
        assert!((r.normalize(500) - 1.0).abs() < 1e-6);
        assert!((r.normalize(0) - 0.0).abs() < 1e-6);
        assert!((r.normalize(999) - 1.0).abs() < 1e-6);

        let degenerate = AxisRange { min: 10, max: 10 };
        assert_eq!(degenerate.normalize(10), 0.0);
    }

    #[test]
    fn multitouch_protocol_scales_and_rotates_all_orientations() {
        for (rot, expected_down, expected_move) in [
            (0u16, (400.0f32, 240.0f32), (800.0f32, 480.0f32)),
            (90, (240.0, 400.0), (480.0, 0.0)),
            (180, (400.0, 240.0), (0.0, 0.0)),
            (270, (240.0, 400.0), (0.0, 800.0)),
        ] {
            let mut state = InputDeviceState::new(
                TouchProtocol::MultiTouch {
                    x_range: AxisRange { min: 0, max: 4000 },
                    y_range: AxisRange { min: 0, max: 4000 },
                    current_slot: 0,
                    slots: HashMap::new(),
                },
                800,
                480,
                rot,
            );

            let mut out = Vec::new();
            state.process_event(
                InputEvent::new(
                    EventType::ABSOLUTE,
                    AbsoluteAxisType::ABS_MT_TRACKING_ID.0,
                    7,
                ),
                &mut out,
            );
            state.process_event(
                InputEvent::new(
                    EventType::ABSOLUTE,
                    AbsoluteAxisType::ABS_MT_POSITION_X.0,
                    2000,
                ),
                &mut out,
            );
            state.process_event(
                InputEvent::new(
                    EventType::ABSOLUTE,
                    AbsoluteAxisType::ABS_MT_POSITION_Y.0,
                    2000,
                ),
                &mut out,
            );
            state.process_event(syn_report(), &mut out);

            state.process_event(
                InputEvent::new(
                    EventType::ABSOLUTE,
                    AbsoluteAxisType::ABS_MT_POSITION_X.0,
                    4000,
                ),
                &mut out,
            );
            state.process_event(
                InputEvent::new(
                    EventType::ABSOLUTE,
                    AbsoluteAxisType::ABS_MT_POSITION_Y.0,
                    4000,
                ),
                &mut out,
            );
            state.process_event(syn_report(), &mut out);

            state.process_event(
                InputEvent::new(
                    EventType::ABSOLUTE,
                    AbsoluteAxisType::ABS_MT_TRACKING_ID.0,
                    -1,
                ),
                &mut out,
            );
            state.process_event(syn_report(), &mut out);

            assert_eq!(out.len(), 3, "rot={rot}");
            match &out[0] {
                BackendEvent::Touch(t) => {
                    assert_eq!(t.id, 7);
                    assert_eq!(t.phase, TouchPhase::Down);
                    assert!((t.x - expected_down.0).abs() < 0.01);
                    assert!((t.y - expected_down.1).abs() < 0.01);
                }
                other => panic!("unexpected event: {other:?}"),
            }
            match &out[1] {
                BackendEvent::Touch(t) => {
                    assert_eq!(t.phase, TouchPhase::Move);
                    assert!((t.x - expected_move.0).abs() < 0.01);
                    assert!((t.y - expected_move.1).abs() < 0.01);
                }
                other => panic!("unexpected event: {other:?}"),
            }
            match &out[2] {
                BackendEvent::Touch(t) => {
                    assert_eq!(t.phase, TouchPhase::Up);
                }
                other => panic!("unexpected event: {other:?}"),
            }
        }
    }

    #[test]
    fn single_touch_protocol_emits_down_move_up() {
        let mut state = InputDeviceState::new(
            TouchProtocol::SingleTouch {
                x_range: AxisRange { min: 0, max: 1000 },
                y_range: AxisRange { min: 0, max: 1000 },
                active: false,
                raw_x: 0,
                raw_y: 0,
                pending_down: false,
                pending_up: false,
                moved: false,
            },
            1000,
            500,
            0,
        );

        let mut out = Vec::new();
        state.process_event(
            InputEvent::new(EventType::KEY, Key::BTN_TOUCH.0, 1),
            &mut out,
        );
        state.process_event(
            InputEvent::new(EventType::ABSOLUTE, AbsoluteAxisType::ABS_X.0, 250),
            &mut out,
        );
        state.process_event(
            InputEvent::new(EventType::ABSOLUTE, AbsoluteAxisType::ABS_Y.0, 500),
            &mut out,
        );
        state.process_event(syn_report(), &mut out);

        state.process_event(
            InputEvent::new(EventType::ABSOLUTE, AbsoluteAxisType::ABS_X.0, 750),
            &mut out,
        );
        state.process_event(syn_report(), &mut out);

        state.process_event(
            InputEvent::new(EventType::KEY, Key::BTN_TOUCH.0, 0),
            &mut out,
        );
        state.process_event(syn_report(), &mut out);

        assert_eq!(out.len(), 3);
        assert!(matches!(
            out[0],
            BackendEvent::Touch(TouchEvent {
                id: 0,
                phase: TouchPhase::Down,
                x,
                y,
                ..
            }) if (x - 250.0).abs() < 0.01 && (y - 250.0).abs() < 0.01
        ));
        assert!(matches!(
            out[1],
            BackendEvent::Touch(TouchEvent {
                phase: TouchPhase::Move,
                x,
                ..
            }) if (x - 750.0).abs() < 0.01
        ));
        assert!(matches!(
            out[2],
            BackendEvent::Touch(TouchEvent {
                phase: TouchPhase::Up,
                ..
            })
        ));
    }

    #[test]
    fn disconnect_io_errors_are_detected() {
        assert!(is_disconnect_io_error(&io::Error::from_raw_os_error(19)));
        assert!(is_disconnect_io_error(&io::Error::from_raw_os_error(2)));
        assert!(is_disconnect_io_error(&io::Error::from_raw_os_error(5)));
        assert!(!is_disconnect_io_error(&io::Error::from_raw_os_error(16))); // EBUSY
    }

    #[test]
    fn keyboard_quit_key_emits_quit() {
        let mut state = InputDeviceState::new(TouchProtocol::KeyboardOnly, 800, 480, 0);
        let mut out = Vec::new();
        state.process_event(InputEvent::new(EventType::KEY, Key::KEY_ESC.0, 1), &mut out);
        assert_eq!(out, vec![BackendEvent::Quit]);
    }
}
