pub mod empty_state;
pub mod font;
pub mod shaders;
pub mod status_overlay;
pub mod textures;

use anyhow::Result;
use moldura_core::{MolduraPaths, PhotoId};

use crate::state::RenderView;

pub struct Renderer {
    _private: (),
}

impl Renderer {
    pub fn new(
        _gl: glow::Context,
        _paths: MolduraPaths,
        _screen_w: u32,
        _screen_h: u32,
    ) -> Result<Self> {
        todo!("implemented in issue 009")
    }

    pub fn resize(&mut self, _screen_w: u32, _screen_h: u32) {
        todo!("implemented in issue 009")
    }

    pub fn render(&mut self, _view: &RenderView, _software_dim_alpha: f32) {
        todo!("implemented in issue 009")
    }

    pub fn invalidate_photo(&mut self, _id: &PhotoId) {
        todo!("implemented in issue 009")
    }

    pub fn clear_cache(&mut self) {
        todo!("implemented in issue 009")
    }

    pub fn has_pending_texture_uploads(&self) -> bool {
        todo!("implemented in issue 009")
    }
}
