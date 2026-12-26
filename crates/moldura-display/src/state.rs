use std::collections::HashMap;
use std::time::Duration;

use moldura_core::{
    AppConfig, DataStatus, DisplayInfo, NetworkState, NetworkStatus, PhotoId, PhotoMeta, SortOrder,
};

use crate::gesture::SwipeDirection;
use crate::layout::{
    compute_gallery_layout, hit_test, scroll_y_for_index, visible_tiles, GalleryLayout, GalleryTile,
};
use crate::shuffle::ShuffleDeck;

pub const WAKE_SECS: f32 = 60.0;

const MAX_DT_SECS: f32 = 0.1;
const CROSSFADE_DURATION_SECS: f32 = 0.5;
const SWIPE_SNAP_DURATION_SECS: f32 = 0.25;
const SWIPE_DISTANCE_FRACTION: f32 = 0.25;
const SWIPE_VELOCITY_THRESHOLD: f32 = 450.0;
const SCROLL_DECAY_RATE: f32 = 6.0;
const SCROLL_STOP_VELOCITY: f32 = 10.0;
const MAX_SCROLL_VELOCITY: f32 = 4500.0;
const RUBBER_BAND_STIFFNESS: f32 = 18.0;
const DEFAULT_SHUFFLE_SEED: u64 = 0x4D4F_4C44_5552_4131;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiMode {
    Slideshow,
    Gallery,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageLevel {
    Info,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusMessage {
    pub level: MessageLevel,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusOverlay {
    pub hostname: String,
    pub ip: Option<String>,
    pub network_state: NetworkState,
    pub messages: Vec<StatusMessage>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RenderView {
    EmptyState {
        status: StatusOverlay,
    },
    Slideshow {
        current: PhotoMeta,
        next: Option<PhotoMeta>,
        crossfade_t: f32,
        drag_offset_px: f32,
        status: Option<StatusOverlay>,
    },
    Gallery {
        visible: Vec<GalleryTile>,
        scroll_y: f32,
        viewport_w: f32,
        viewport_h: f32,
        status: Option<StatusOverlay>,
    },
    ScreenOff,
}

#[derive(Debug, Clone, Copy)]
struct CrossfadeState {
    target_index: usize,
    elapsed: f32,
    duration: f32,
}

#[derive(Debug, Clone, Copy)]
struct SwipeAnimState {
    start_x: f32,
    target_x: f32,
    elapsed: f32,
    duration: f32,
    commit_dir: Option<SwipeDirection>,
}

#[derive(Debug)]
pub struct AppState {
    display: DisplayInfo,
    config: AppConfig,
    mode: UiMode,
    photos: Vec<PhotoMeta>,
    id_to_index: HashMap<PhotoId, usize>,
    current_index: usize,
    shuffle_deck: ShuffleDeck,

    // Slideshow & swipe state
    slideshow_elapsed: f32,
    crossfade: Option<CrossfadeState>,
    is_dragging: bool,
    drag_offset_px: f32,
    swipe_anim: Option<SwipeAnimState>,

    // Gallery state
    gallery_layout: GalleryLayout,
    scroll_y: f32,
    scroll_velocity_y: f32,
    is_scrolling: bool,

    // Power / brightness / status
    screen_off: bool,
    night_dimmed: bool,
    wake_remaining_secs: f32,
    status_overlay: StatusOverlay,
}

impl AppState {
    pub fn new(display: DisplayInfo, config: AppConfig) -> Self {
        Self::with_shuffle_seed(display, config, DEFAULT_SHUFFLE_SEED)
    }

    pub fn with_shuffle_seed(display: DisplayInfo, config: AppConfig, seed: u64) -> Self {
        let status_overlay = build_status_overlay(&NetworkStatus::default(), DataStatus::Ok, false);
        Self {
            display,
            config,
            mode: UiMode::Slideshow,
            photos: Vec::new(),
            id_to_index: HashMap::new(),
            current_index: 0,
            shuffle_deck: ShuffleDeck::new(seed),
            slideshow_elapsed: 0.0,
            crossfade: None,
            is_dragging: false,
            drag_offset_px: 0.0,
            swipe_anim: None,
            gallery_layout: GalleryLayout::default(),
            scroll_y: 0.0,
            scroll_velocity_y: 0.0,
            is_scrolling: false,
            screen_off: false,
            night_dimmed: false,
            wake_remaining_secs: 0.0,
            status_overlay,
        }
    }

    pub fn mode(&self) -> UiMode {
        self.mode
    }

    /// Replaces the photo list while preserving the currently viewed `PhotoId` if present.
    pub fn set_photos(&mut self, photos: Vec<PhotoMeta>) {
        let active_id = self.active_photo_id();

        let ids: Vec<PhotoId> = photos.iter().map(|p| p.id.clone()).collect();
        self.id_to_index = ids
            .iter()
            .enumerate()
            .map(|(i, id)| (id.clone(), i))
            .collect();
        self.photos = photos;
        self.shuffle_deck.set_photos(&ids);

        if self.photos.is_empty() {
            self.current_index = 0;
            self.slideshow_elapsed = 0.0;
            self.crossfade = None;
            self.is_dragging = false;
            self.drag_offset_px = 0.0;
            self.swipe_anim = None;
            self.gallery_layout = GalleryLayout::default();
            self.scroll_y = 0.0;
            self.scroll_velocity_y = 0.0;
            self.is_scrolling = false;
            self.mode = UiMode::Slideshow;
            return;
        }

        if let Some(id) = active_id.as_ref() {
            if let Some(&idx) = self.id_to_index.get(id) {
                self.current_index = idx;
            } else {
                self.current_index = self.current_index.min(self.photos.len() - 1);
            }
        } else {
            self.current_index = self.current_index.min(self.photos.len() - 1);
        }

        if self.config.sort_order == SortOrder::Shuffle {
            if let Some(id) = self.shuffle_deck.current() {
                if let Some(&idx) = self.id_to_index.get(id) {
                    self.current_index = idx;
                }
            }
        }

        if self.photos.len() <= 1 {
            self.crossfade = None;
            self.slideshow_elapsed = 0.0;
        } else if let Some(cf) = self.crossfade {
            if cf.target_index >= self.photos.len() {
                self.crossfade = None;
            }
        }

        self.gallery_layout =
            compute_gallery_layout(&self.photos, self.screen_w(), self.screen_h());
        self.scroll_y = self.scroll_y.clamp(0.0, self.gallery_layout.max_scroll_y);
    }

    pub fn set_config(&mut self, config: AppConfig) {
        let was_shuffle = self.config.sort_order == SortOrder::Shuffle;
        let is_shuffle = config.sort_order == SortOrder::Shuffle;

        if !was_shuffle && is_shuffle {
            if let Some(id) = self.photos.get(self.current_index).map(|p| p.id.clone()) {
                self.shuffle_deck.jump_to(&id);
            }
        } else if was_shuffle && !is_shuffle {
            if let Some(id) = self.shuffle_deck.current() {
                if let Some(&idx) = self.id_to_index.get(id) {
                    self.current_index = idx;
                }
            }
        }

        self.config = config;
    }

    pub fn set_status(&mut self, network: NetworkStatus, data: DataStatus, storage_full: bool) {
        self.status_overlay = build_status_overlay(&network, data, storage_full);
    }

    pub fn set_screen_off(&mut self, off: bool) {
        self.screen_off = off;
    }

    pub fn set_night_dimmed(&mut self, dimmed: bool) {
        self.night_dimmed = dimmed;
    }

    pub fn wake_override_active(&self) -> bool {
        self.wake_remaining_secs > 0.0
    }

    pub fn tick(&mut self, dt_secs: f32) -> bool {
        let dt = if dt_secs.is_finite() {
            dt_secs.clamp(0.0, MAX_DT_SECS)
        } else {
            0.0
        };

        if self.wake_remaining_secs > 0.0 {
            self.wake_remaining_secs = (self.wake_remaining_secs - dt).max(0.0);
        }

        if self.screen_off || self.photos.is_empty() {
            return false;
        }

        match self.mode {
            UiMode::Slideshow => self.tick_slideshow(dt),
            UiMode::Gallery => self.tick_gallery(dt),
        }

        self.is_animating()
    }

    pub fn on_tap(&mut self, x: f32, y: f32) {
        if self.screen_off || self.night_dimmed {
            self.wake_remaining_secs = WAKE_SECS;
            self.screen_off = false;
            self.night_dimmed = false;
            return;
        }

        if self.photos.is_empty() {
            return;
        }

        match self.mode {
            UiMode::Slideshow => {
                let active_idx = self.active_index();
                self.mode = UiMode::Gallery;
                self.crossfade = None;
                self.is_dragging = false;
                self.drag_offset_px = 0.0;
                self.swipe_anim = None;
                self.scroll_velocity_y = 0.0;
                self.is_scrolling = false;
                self.scroll_y =
                    scroll_y_for_index(&self.gallery_layout, active_idx, self.screen_h());
            }
            UiMode::Gallery => {
                if let Some(hit_idx) = hit_test(&self.gallery_layout, self.scroll_y, x, y) {
                    self.select_photo_index(hit_idx);
                }
                self.mode = UiMode::Slideshow;
                self.slideshow_elapsed = 0.0;
                self.scroll_velocity_y = 0.0;
                self.is_scrolling = false;
                self.scroll_y = self.scroll_y.clamp(0.0, self.gallery_layout.max_scroll_y);
            }
        }
    }

    pub fn on_swipe_update(&mut self, dx: f32) {
        if self.screen_off || self.mode != UiMode::Slideshow || self.photos.is_empty() {
            return;
        }
        self.is_dragging = true;
        self.swipe_anim = None;
        self.crossfade = None;
        self.slideshow_elapsed = 0.0;
        self.drag_offset_px = dx;
    }

    pub fn on_swipe_end(&mut self, dx: f32, velocity_x: f32) {
        if self.screen_off || self.mode != UiMode::Slideshow || self.photos.is_empty() {
            self.is_dragging = false;
            self.drag_offset_px = 0.0;
            return;
        }

        self.is_dragging = false;
        self.drag_offset_px = dx;

        let screen_w = self.screen_w().max(1.0);
        let dist_trigger = dx.abs() > screen_w * SWIPE_DISTANCE_FRACTION;
        let vel_trigger = velocity_x.abs() > SWIPE_VELOCITY_THRESHOLD;

        let commit_dir = if self.photos.len() > 1 && (dist_trigger || vel_trigger) {
            if vel_trigger && velocity_x != 0.0 {
                SwipeDirection::from_dx(velocity_x)
            } else {
                SwipeDirection::from_dx(dx)
            }
        } else {
            None
        };

        let target_x = match commit_dir {
            Some(SwipeDirection::Next) => -screen_w,
            Some(SwipeDirection::Prev) => screen_w,
            None => 0.0,
        };

        if (dx - target_x).abs() < 0.5 {
            if let Some(dir) = commit_dir {
                self.commit_step(dir);
            }
            self.drag_offset_px = 0.0;
            self.swipe_anim = None;
            self.slideshow_elapsed = 0.0;
        } else {
            self.swipe_anim = Some(SwipeAnimState {
                start_x: dx,
                target_x,
                elapsed: 0.0,
                duration: SWIPE_SNAP_DURATION_SECS,
                commit_dir,
            });
        }
    }

    pub fn on_scroll_update(&mut self, dy: f32) {
        if self.screen_off || self.mode != UiMode::Gallery {
            return;
        }
        self.is_scrolling = true;
        self.scroll_velocity_y = 0.0;

        let max_y = self.gallery_layout.max_scroll_y;
        let max_over = self.max_overscroll();
        let next_y = self.scroll_y - dy;
        if next_y < 0.0 || next_y > max_y {
            // Rubber-band resistance when dragging past content bounds.
            self.scroll_y = (self.scroll_y - dy * 0.35).clamp(-max_over, max_y + max_over);
        } else {
            self.scroll_y = next_y;
        }
    }

    pub fn on_scroll_end(&mut self, velocity_y: f32) {
        if self.screen_off || self.mode != UiMode::Gallery {
            self.is_scrolling = false;
            return;
        }
        self.is_scrolling = false;
        self.scroll_velocity_y = (-velocity_y).clamp(-MAX_SCROLL_VELOCITY, MAX_SCROLL_VELOCITY);
    }

    pub fn render_view(&self) -> RenderView {
        if self.screen_off {
            return RenderView::ScreenOff;
        }

        if self.photos.is_empty() {
            return RenderView::EmptyState {
                status: self.status_overlay.clone(),
            };
        }

        let overlay = if self.status_overlay.messages.is_empty() {
            None
        } else {
            Some(self.status_overlay.clone())
        };

        match self.mode {
            UiMode::Slideshow => {
                let current_idx = self.active_index();
                let current = self.photos[current_idx].clone();

                let (next, crossfade_t) = if let Some(cf) = self.crossfade {
                    let raw_t = (cf.elapsed / cf.duration).clamp(0.0, 1.0);
                    let smooth_t = raw_t * raw_t * (3.0 - 2.0 * raw_t);
                    (self.photos.get(cf.target_index).cloned(), smooth_t)
                } else if (self.is_dragging || self.swipe_anim.is_some())
                    && self.photos.len() > 1
                    && self.drag_offset_px != 0.0
                {
                    let dir = if self.drag_offset_px < 0.0 {
                        SwipeDirection::Next
                    } else {
                        SwipeDirection::Prev
                    };
                    let neighbor_idx = self.peek_index(dir);
                    (neighbor_idx.and_then(|i| self.photos.get(i).cloned()), 0.0)
                } else {
                    (None, 0.0)
                };

                RenderView::Slideshow {
                    current,
                    next,
                    crossfade_t,
                    drag_offset_px: self.drag_offset_px,
                    status: overlay,
                }
            }
            UiMode::Gallery => RenderView::Gallery {
                visible: visible_tiles(&self.gallery_layout, self.scroll_y, self.screen_h()),
                scroll_y: self.scroll_y,
                viewport_w: self.screen_w(),
                viewport_h: self.screen_h(),
                status: overlay,
            },
        }
    }

    pub fn is_animating(&self) -> bool {
        if self.screen_off || self.photos.is_empty() {
            return false;
        }
        match self.mode {
            UiMode::Slideshow => {
                self.crossfade.is_some() || self.swipe_anim.is_some() || self.is_dragging
            }
            UiMode::Gallery => {
                self.is_scrolling
                    || self.scroll_velocity_y != 0.0
                    || self.scroll_y < 0.0
                    || self.scroll_y > self.gallery_layout.max_scroll_y
            }
        }
    }

    /// Returns upcoming slideshow photos (`next`, `prev`) to pre-decode during idle dwell time.
    pub fn prefetch_photos(&self) -> Vec<PhotoMeta> {
        if self.mode != UiMode::Slideshow || self.photos.len() <= 1 {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(2);
        if let Some(idx) = self.peek_index(SwipeDirection::Next) {
            if let Some(photo) = self.photos.get(idx) {
                out.push(photo.clone());
            }
        }
        if let Some(idx) = self.peek_index(SwipeDirection::Prev) {
            if let Some(photo) = self.photos.get(idx) {
                if !out.iter().any(|p| p.id == photo.id) {
                    out.push(photo.clone());
                }
            }
        }
        out
    }

    /// Returns remaining dwell duration until the next automatic slideshow crossfade begins.
    pub fn time_until_next_transition(&self) -> Option<Duration> {
        if self.screen_off
            || self.mode != UiMode::Slideshow
            || self.photos.len() <= 1
            || self.is_animating()
            || self.is_dragging
        {
            return None;
        }
        let interval = self.config.slideshow_interval_secs.max(1) as f32;
        let remaining = (interval - self.slideshow_elapsed).max(0.0);
        Some(Duration::from_secs_f32(remaining))
    }

    fn screen_w(&self) -> f32 {
        self.display.width as f32
    }

    fn screen_h(&self) -> f32 {
        self.display.height as f32
    }

    fn active_photo_id(&self) -> Option<PhotoId> {
        if self.config.sort_order == SortOrder::Shuffle {
            self.shuffle_deck.current().cloned()
        } else {
            self.photos.get(self.current_index).map(|p| p.id.clone())
        }
    }

    fn active_index(&self) -> usize {
        if self.config.sort_order == SortOrder::Shuffle {
            if let Some(id) = self.shuffle_deck.current() {
                if let Some(&idx) = self.id_to_index.get(id) {
                    return idx;
                }
            }
        }
        self.current_index.min(self.photos.len().saturating_sub(1))
    }

    fn peek_index(&self, dir: SwipeDirection) -> Option<usize> {
        if self.photos.len() <= 1 {
            return None;
        }
        if self.config.sort_order == SortOrder::Shuffle {
            let id = match dir {
                SwipeDirection::Next => self.shuffle_deck.peek_next(),
                SwipeDirection::Prev => self.shuffle_deck.peek_prev(),
            }?;
            return self.id_to_index.get(id).copied();
        }
        let len = self.photos.len();
        let idx = match dir {
            SwipeDirection::Next => (self.current_index + 1) % len,
            SwipeDirection::Prev => (self.current_index + len - 1) % len,
        };
        Some(idx)
    }

    fn commit_step(&mut self, dir: SwipeDirection) {
        if self.photos.len() <= 1 {
            return;
        }
        if self.config.sort_order == SortOrder::Shuffle {
            let next_id = match dir {
                SwipeDirection::Next => self.shuffle_deck.advance().cloned(),
                SwipeDirection::Prev => self.shuffle_deck.prev().cloned(),
            };
            if let Some(id) = next_id {
                if let Some(&idx) = self.id_to_index.get(&id) {
                    self.current_index = idx;
                }
            }
        } else {
            let len = self.photos.len();
            self.current_index = match dir {
                SwipeDirection::Next => (self.current_index + 1) % len,
                SwipeDirection::Prev => (self.current_index + len - 1) % len,
            };
        }
    }

    fn select_photo_index(&mut self, index: usize) {
        if index >= self.photos.len() {
            return;
        }
        self.current_index = index;
        if self.config.sort_order == SortOrder::Shuffle {
            let id = self.photos[index].id.clone();
            self.shuffle_deck.jump_to(&id);
        }
    }

    fn tick_slideshow(&mut self, dt: f32) {
        if let Some(mut anim) = self.swipe_anim {
            anim.elapsed += dt;
            let t = (anim.elapsed / anim.duration).clamp(0.0, 1.0);
            let ease = 1.0 - (1.0 - t).powi(3);
            self.drag_offset_px = anim.start_x + (anim.target_x - anim.start_x) * ease;
            if t >= 1.0 {
                if let Some(dir) = anim.commit_dir {
                    self.commit_step(dir);
                }
                self.drag_offset_px = 0.0;
                self.swipe_anim = None;
                self.slideshow_elapsed = 0.0;
            } else {
                self.swipe_anim = Some(anim);
            }
            return;
        }

        if self.is_dragging {
            return;
        }

        if let Some(mut cf) = self.crossfade {
            cf.elapsed += dt;
            if cf.elapsed >= cf.duration {
                if self.config.sort_order == SortOrder::Shuffle {
                    if let Some(target_id) = self.photos.get(cf.target_index).map(|p| p.id.clone())
                    {
                        if self.shuffle_deck.peek_next() == Some(&target_id) {
                            self.shuffle_deck.advance();
                        } else {
                            self.shuffle_deck.jump_to(&target_id);
                        }
                    }
                }
                self.current_index = cf.target_index.min(self.photos.len().saturating_sub(1));
                self.crossfade = None;
                self.slideshow_elapsed = 0.0;
            } else {
                self.crossfade = Some(cf);
            }
            return;
        }

        if self.photos.len() > 1 {
            self.slideshow_elapsed += dt;
            let interval = self.config.slideshow_interval_secs.max(1) as f32;
            if self.slideshow_elapsed >= interval {
                self.slideshow_elapsed = 0.0;
                if let Some(target_index) = self.peek_index(SwipeDirection::Next) {
                    self.crossfade = Some(CrossfadeState {
                        target_index,
                        elapsed: 0.0,
                        duration: CROSSFADE_DURATION_SECS,
                    });
                }
            }
        }
    }

    fn max_overscroll(&self) -> f32 {
        (self.screen_h() * 0.22).clamp(48.0, 140.0)
    }

    fn tick_gallery(&mut self, dt: f32) {
        if self.is_scrolling {
            return;
        }

        let max_y = self.gallery_layout.max_scroll_y;
        let max_over = self.max_overscroll();
        if self.scroll_velocity_y != 0.0 {
            self.scroll_y += self.scroll_velocity_y * dt;
            if self.scroll_y <= -max_over && self.scroll_velocity_y < 0.0 {
                self.scroll_y = -max_over;
                self.scroll_velocity_y = 0.0;
            } else if self.scroll_y >= max_y + max_over && self.scroll_velocity_y > 0.0 {
                self.scroll_y = max_y + max_over;
                self.scroll_velocity_y = 0.0;
            } else {
                self.scroll_velocity_y *= (-SCROLL_DECAY_RATE * dt).exp();
                if self.scroll_y < 0.0 || self.scroll_y > max_y {
                    self.scroll_velocity_y *= (-SCROLL_DECAY_RATE * 2.0 * dt).exp();
                }
                if self.scroll_velocity_y.abs() < SCROLL_STOP_VELOCITY {
                    self.scroll_velocity_y = 0.0;
                }
            }
        }

        if self.scroll_y < 0.0 {
            let factor = 1.0 - (-RUBBER_BAND_STIFFNESS * dt).exp();
            self.scroll_y += (0.0 - self.scroll_y) * factor;
            if self.scroll_y.abs() < 0.5 && self.scroll_velocity_y == 0.0 {
                self.scroll_y = 0.0;
            }
        } else if self.scroll_y > max_y {
            let factor = 1.0 - (-RUBBER_BAND_STIFFNESS * dt).exp();
            self.scroll_y += (max_y - self.scroll_y) * factor;
            if (self.scroll_y - max_y).abs() < 0.5 && self.scroll_velocity_y == 0.0 {
                self.scroll_y = max_y;
            }
        }
    }
}

fn build_status_overlay(
    network: &NetworkStatus,
    data: DataStatus,
    storage_full: bool,
) -> StatusOverlay {
    let mut messages = Vec::new();
    match network.state {
        NetworkState::SetupAp => {
            let text = match &network.ap {
                Some(ap) if !ap.ssid.is_empty() => {
                    format!(
                        "Setup Wi-Fi: {} (http://{}.local)",
                        ap.ssid, network.hostname
                    )
                }
                _ => format!("Setup Wi-Fi active (http://{}.local)", network.hostname),
            };
            messages.push(StatusMessage {
                level: MessageLevel::Info,
                text,
            });
        }
        NetworkState::Connecting => messages.push(StatusMessage {
            level: MessageLevel::Info,
            text: "Connecting to Wi-Fi...".to_owned(),
        }),
        NetworkState::Failed => messages.push(StatusMessage {
            level: MessageLevel::Error,
            text: "Wi-Fi connection failed".to_owned(),
        }),
        NetworkState::Unconfigured => messages.push(StatusMessage {
            level: MessageLevel::Info,
            text: "Wi-Fi not configured".to_owned(),
        }),
        NetworkState::Connected | NetworkState::Unknown | NetworkState::Other => {}
    }

    match data {
        DataStatus::Readonly => messages.push(StatusMessage {
            level: MessageLevel::Error,
            text: "Storage is read-only".to_owned(),
        }),
        DataStatus::Failed => messages.push(StatusMessage {
            level: MessageLevel::Error,
            text: "Storage error".to_owned(),
        }),
        DataStatus::Ok | DataStatus::Unknown => {}
    }

    if storage_full {
        messages.push(StatusMessage {
            level: MessageLevel::Error,
            text: "Storage full".to_owned(),
        });
    }

    StatusOverlay {
        hostname: network.hostname.clone(),
        ip: network.ip.clone(),
        network_state: network.state,
        messages,
    }
}

#[cfg(test)]
mod tests {
    use chrono::Utc;

    use super::*;

    fn make_photos(count: usize) -> Vec<PhotoMeta> {
        (0..count)
            .map(|i| {
                let id = PhotoId::from_content(format!("state-{i}").as_bytes());
                PhotoMeta {
                    id,
                    filename: format!("20250101T000000Z_{i:012}.jpg"),
                    taken_at: Utc::now(),
                    width: 1920,
                    height: 1080,
                }
            })
            .collect()
    }

    fn test_display() -> DisplayInfo {
        DisplayInfo {
            width: 800,
            height: 480,
            rotation_deg: 0,
        }
    }

    fn test_config() -> AppConfig {
        AppConfig {
            slideshow_interval_secs: 5,
            sort_order: SortOrder::OldestFirst,
            ..AppConfig::default()
        }
    }

    #[test]
    fn empty_state_and_screen_off() {
        let mut state = AppState::new(test_display(), test_config());
        assert!(matches!(state.render_view(), RenderView::EmptyState { .. }));
        assert!(!state.is_animating());

        state.set_screen_off(true);
        assert!(matches!(state.render_view(), RenderView::ScreenOff));
        assert!(!state.tick(0.016));
    }

    #[test]
    fn set_photos_preserves_active_photo_id() {
        let mut state = AppState::new(test_display(), test_config());
        let initial = make_photos(4);
        state.set_photos(initial.clone());

        // Advance to photo 2 via swipe.
        state.on_swipe_end(-300.0, 0.0);
        for _ in 0..10 {
            state.tick(0.05);
        }
        state.on_swipe_end(-300.0, 0.0);
        for _ in 0..10 {
            state.tick(0.05);
        }
        let RenderView::Slideshow { current, .. } = state.render_view() else {
            panic!("expected slideshow");
        };
        assert_eq!(current.id, initial[2].id);

        // Prepend a new photo and drop photo[0]; active photo must stay initial[2].
        let extra = make_photos(10).pop().unwrap();
        let updated = vec![
            extra,
            initial[1].clone(),
            initial[2].clone(),
            initial[3].clone(),
        ];
        state.set_photos(updated);
        let RenderView::Slideshow { current, .. } = state.render_view() else {
            panic!("expected slideshow");
        };
        assert_eq!(current.id, initial[2].id);
    }

    #[test]
    fn auto_advance_crossfades_and_wraps_around() {
        let mut state = AppState::new(test_display(), test_config());
        let photos = make_photos(2);
        state.set_photos(photos.clone());

        // Advance 5.0 seconds in 0.0625s steps (exact in f32) to trigger crossfade.
        for _ in 0..80 {
            state.tick(0.0625);
        }
        let RenderView::Slideshow {
            current,
            next,
            crossfade_t,
            ..
        } = state.render_view()
        else {
            panic!("expected slideshow");
        };
        assert_eq!(current.id, photos[0].id);
        assert!(next.is_some());
        assert_eq!(crossfade_t, 0.0);
        assert!(state.is_animating());

        // Complete the 0.5s crossfade.
        for _ in 0..8 {
            state.tick(0.0625);
        }
        assert!(!state.is_animating());
        let RenderView::Slideshow { current, next, .. } = state.render_view() else {
            panic!("expected slideshow");
        };
        assert_eq!(current.id, photos[1].id);
        assert!(next.is_none());

        // Trigger another auto-advance to verify wrap-around from last to first.
        for _ in 0..88 {
            state.tick(0.0625);
        }
        let RenderView::Slideshow { current, .. } = state.render_view() else {
            panic!("expected slideshow");
        };
        assert_eq!(current.id, photos[0].id);
    }

    #[test]
    fn swipe_distance_velocity_and_cancel_physics() {
        let mut state = AppState::new(test_display(), test_config());
        let photos = make_photos(3);
        state.set_photos(photos.clone());

        // Small drag (< 25% of 800px = 200px) and low velocity springs back to 0.
        state.on_swipe_update(-100.0);
        state.on_swipe_end(-100.0, -50.0);
        assert!(state.is_animating());
        for _ in 0..10 {
            state.tick(0.05);
        }
        assert!(!state.is_animating());
        let RenderView::Slideshow {
            current,
            drag_offset_px,
            ..
        } = state.render_view()
        else {
            panic!("expected slideshow");
        };
        assert_eq!(current.id, photos[0].id);
        assert_eq!(drag_offset_px, 0.0);

        // Fast flick advances even with small distance.
        state.on_swipe_end(-40.0, -600.0);
        for _ in 0..10 {
            state.tick(0.05);
        }
        let RenderView::Slideshow { current, .. } = state.render_view() else {
            panic!("expected slideshow");
        };
        assert_eq!(current.id, photos[1].id);

        // >25% rightward drag rewinds to previous photo.
        state.on_swipe_end(250.0, 0.0);
        for _ in 0..10 {
            state.tick(0.05);
        }
        let RenderView::Slideshow { current, .. } = state.render_view() else {
            panic!("expected slideshow");
        };
        assert_eq!(current.id, photos[0].id);
    }

    #[test]
    fn tap_wakes_screen_without_opening_gallery_and_expires_after_60s() {
        let mut state = AppState::new(test_display(), test_config());
        let photos = make_photos(3);
        state.set_photos(photos);
        state.set_screen_off(true);

        // First tap wakes without opening gallery.
        state.on_tap(400.0, 240.0);
        assert!(state.wake_override_active());
        assert_eq!(state.mode(), UiMode::Slideshow);

        // Second tap within wake window opens gallery.
        state.on_tap(400.0, 240.0);
        assert_eq!(state.mode(), UiMode::Gallery);

        // Advance 60 seconds (960 * 0.0625s, exact in f32) and verify wake override expires.
        for _ in 0..960 {
            state.tick(0.0625);
        }
        assert!(!state.wake_override_active());
    }

    #[test]
    fn gallery_scroll_fling_bounds_and_o_visible() {
        let mut state = AppState::new(test_display(), test_config());
        let photos = make_photos(5_000);
        state.set_photos(photos);

        // Open gallery.
        state.on_tap(100.0, 100.0);
        assert_eq!(state.mode(), UiMode::Gallery);

        // Fling downward (negative velocity_y means finger flicked up -> scroll_y increases).
        state.on_scroll_update(-50.0);
        state.on_scroll_end(-1500.0);
        assert!(state.is_animating());

        for _ in 0..120 {
            state.tick(0.05);
        }
        assert!(!state.is_animating());

        let RenderView::Gallery {
            visible, scroll_y, ..
        } = state.render_view()
        else {
            panic!("expected gallery");
        };
        assert!(scroll_y > 50.0);
        assert!(visible.len() < 50);

        // Fling past top bound (scroll_y < 0) should rubber-band back to 0.0.
        state.on_scroll_update(100.0);
        state.on_scroll_end(5000.0);
        for _ in 0..120 {
            state.tick(0.05);
        }
        let RenderView::Gallery { scroll_y, .. } = state.render_view() else {
            panic!("expected gallery");
        };
        assert_eq!(scroll_y, 0.0);
    }

    #[test]
    fn prefetch_and_transition_timer_behave_accurately() {
        let mut state = AppState::new(test_display(), test_config());
        assert!(state.prefetch_photos().is_empty());
        assert!(state.time_until_next_transition().is_none());

        let photos = make_photos(3);
        state.set_photos(photos.clone());
        let prefetch = state.prefetch_photos();
        assert_eq!(prefetch.len(), 2);
        assert_eq!(prefetch[0].id, photos[1].id);
        assert_eq!(prefetch[1].id, photos[2].id);

        let rem = state.time_until_next_transition().unwrap();
        assert_eq!(rem, Duration::from_secs(5));
        state.tick(0.1);
        let rem_after = state.time_until_next_transition().unwrap();
        assert!(rem_after < rem);

        // Gallery mode does not schedule slideshow transitions or slideshow prefetches.
        state.on_tap(100.0, 100.0);
        assert!(state.prefetch_photos().is_empty());
        assert!(state.time_until_next_transition().is_none());
    }

    #[test]
    fn gallery_scroll_clamps_extreme_velocity_and_overscroll() {
        let mut state = AppState::new(test_display(), test_config());
        state.set_photos(make_photos(100));
        state.on_tap(100.0, 100.0);
        assert_eq!(state.mode(), UiMode::Gallery);

        let max_over = state.max_overscroll();
        let max_y = state.gallery_layout.max_scroll_y;

        // Extreme upward fling (positive velocity_y -> scroll_y goes negative).
        state.on_scroll_end(1_000_000.0);
        for _ in 0..30 {
            state.tick(0.016);
            let RenderView::Gallery {
                visible, scroll_y, ..
            } = state.render_view()
            else {
                panic!("expected gallery");
            };
            assert!(scroll_y >= -max_over - 0.01);
            assert!(scroll_y <= max_y + max_over + 0.01);
            assert!(!visible.is_empty());
        }

        // Extreme downward fling (negative velocity_y -> scroll_y goes past max_y).
        state.on_scroll_end(-1_000_000.0);
        for _ in 0..200 {
            state.tick(0.016);
            let RenderView::Gallery {
                visible, scroll_y, ..
            } = state.render_view()
            else {
                panic!("expected gallery");
            };
            assert!(scroll_y >= -max_over - 0.01);
            assert!(scroll_y <= max_y + max_over + 0.01);
            assert!(!visible.is_empty());
        }
    }

    #[test]
    fn active_drag_and_scroll_report_is_animating() {
        let mut state = AppState::new(test_display(), test_config());
        state.set_photos(make_photos(10));

        assert!(!state.is_animating());
        state.on_swipe_update(-12.0);
        assert!(state.is_animating());
        state.on_swipe_end(0.0, 0.0);
        assert!(!state.is_animating());

        state.on_tap(100.0, 100.0);
        assert_eq!(state.mode(), UiMode::Gallery);
        assert!(!state.is_animating());
        state.on_scroll_update(-20.0);
        assert!(state.is_animating());
        state.on_scroll_end(0.0);
        assert!(!state.is_animating());
    }
}
