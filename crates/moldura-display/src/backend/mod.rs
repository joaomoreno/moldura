#[cfg(feature = "desktop-backend")]
pub mod desktop;

#[cfg(all(target_os = "linux", feature = "drm-backend"))]
pub mod drm;

use std::ffi::c_void;

use moldura_core::DisplayInfo;

use crate::input::TouchEvent;

#[derive(Debug, Clone, PartialEq)]
pub enum BackendEvent {
    Touch(TouchEvent),
    Resize(DisplayInfo),
    DisplayLost,
    Quit,
}

pub trait DisplayBackend {
    fn display_info(&self) -> DisplayInfo;
    fn poll_events(&mut self) -> Vec<BackendEvent>;
    fn make_current(&self) -> anyhow::Result<()>;
    fn swap_buffers(&mut self) -> anyhow::Result<()>;
    fn get_proc_address(&self, name: &str) -> *const c_void;
    /// Screen power. DRM: DPMS off/on. Desktop: draw black and log.
    fn set_display_power(&mut self, on: bool) -> anyhow::Result<()>;
}
