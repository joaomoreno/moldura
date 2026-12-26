use std::ffi::c_void;

use moldura_core::DisplayInfo;

use crate::backend::{BackendEvent, DisplayBackend};

pub struct DesktopBackend {
    info: DisplayInfo,
}

impl DesktopBackend {
    pub fn new(width: u32, height: u32) -> anyhow::Result<Self> {
        let _ = (width, height);
        todo!("implemented in issue 010")
    }
}

impl DisplayBackend for DesktopBackend {
    fn display_info(&self) -> DisplayInfo {
        self.info
    }

    fn poll_events(&mut self) -> Vec<BackendEvent> {
        todo!("implemented in issue 010")
    }

    fn make_current(&self) -> anyhow::Result<()> {
        todo!("implemented in issue 010")
    }

    fn swap_buffers(&mut self) -> anyhow::Result<()> {
        todo!("implemented in issue 010")
    }

    fn get_proc_address(&self, _name: &str) -> *const c_void {
        todo!("implemented in issue 010")
    }

    fn set_display_power(&mut self, _on: bool) -> anyhow::Result<()> {
        todo!("implemented in issue 010")
    }
}
