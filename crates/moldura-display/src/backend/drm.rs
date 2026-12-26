use std::ffi::c_void;

use moldura_core::DisplayInfo;

use crate::backend::{BackendEvent, DisplayBackend};

pub struct DrmBackend {
    info: DisplayInfo,
}

impl DrmBackend {
    pub fn new(_rotation_deg: u16) -> anyhow::Result<Self> {
        todo!("implemented in issue 011")
    }
}

impl DisplayBackend for DrmBackend {
    fn display_info(&self) -> DisplayInfo {
        self.info
    }

    fn poll_events(&mut self) -> Vec<BackendEvent> {
        todo!("implemented in issue 011")
    }

    fn make_current(&self) -> anyhow::Result<()> {
        todo!("implemented in issue 011")
    }

    fn swap_buffers(&mut self) -> anyhow::Result<()> {
        todo!("implemented in issue 011")
    }

    fn get_proc_address(&self, _name: &str) -> *const c_void {
        todo!("implemented in issue 011")
    }

    fn set_display_power(&mut self, _on: bool) -> anyhow::Result<()> {
        todo!("implemented in issue 011")
    }
}
