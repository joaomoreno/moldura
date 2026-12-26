use moldura_core::{AppConfig, DataStatus, DisplayInfo, NetworkState, NetworkStatus, PhotoMeta};

use crate::layout::GalleryTile;

pub const WAKE_SECS: f32 = 60.0;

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

#[derive(Debug)]
pub struct AppState {
    _display: DisplayInfo,
    _config: AppConfig,
}

impl AppState {
    pub fn new(display: DisplayInfo, config: AppConfig) -> Self {
        Self {
            _display: display,
            _config: config,
        }
    }

    pub fn set_photos(&mut self, _photos: Vec<PhotoMeta>) {
        todo!("implemented in issue 005")
    }

    pub fn set_config(&mut self, _config: AppConfig) {
        todo!("implemented in issue 005")
    }

    pub fn set_status(&mut self, _network: NetworkStatus, _data: DataStatus, _storage_full: bool) {
        todo!("implemented in issue 005")
    }

    pub fn set_screen_off(&mut self, _off: bool) {
        todo!("implemented in issue 005")
    }

    pub fn wake_override_active(&self) -> bool {
        todo!("implemented in issue 005")
    }

    pub fn tick(&mut self, _dt_secs: f32) -> bool {
        todo!("implemented in issue 005")
    }

    pub fn on_tap(&mut self, _x: f32, _y: f32) {
        todo!("implemented in issue 005")
    }

    pub fn on_swipe_update(&mut self, _dx: f32) {
        todo!("implemented in issue 005")
    }

    pub fn on_swipe_end(&mut self, _dx: f32, _velocity_x: f32) {
        todo!("implemented in issue 005")
    }

    pub fn on_scroll_update(&mut self, _dy: f32) {
        todo!("implemented in issue 005")
    }

    pub fn on_scroll_end(&mut self, _velocity_y: f32) {
        todo!("implemented in issue 005")
    }

    pub fn render_view(&self) -> RenderView {
        todo!("implemented in issue 005")
    }

    pub fn is_animating(&self) -> bool {
        todo!("implemented in issue 005")
    }
}
