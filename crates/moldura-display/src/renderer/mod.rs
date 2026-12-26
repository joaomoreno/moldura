pub mod empty_state;
pub mod font;
pub mod shaders;
pub mod status_overlay;
pub mod textures;

use std::time::Instant;

use anyhow::{anyhow, Result};
use glow::HasContext;
use moldura_core::{MolduraPaths, NetworkState, PhotoId, PhotoMeta};

use self::empty_state::build_empty_state_plan;
use self::font::{
    build_font_atlas_rgba, layout_text_quads, measure_text, ATLAS_H, ATLAS_W, CELL_H,
};
use self::shaders::{ShaderDialect, SolidProgram, TexturedProgram};
use self::status_overlay::StatusOverlayTracker;
use self::textures::{TextureBudgetConfig, TextureCache, TextureKind, TextureLookup};
use crate::layout::GalleryTile;
use crate::state::{MessageLevel, RenderView, StatusOverlay};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Computes the centered aspect-fit rectangle for `(img_w, img_h)` inside `(screen_w, screen_h)`.
pub fn aspect_fit_rect(img_w: u32, img_h: u32, screen_w: u32, screen_h: u32) -> Rect {
    if img_w == 0 || img_h == 0 || screen_w == 0 || screen_h == 0 {
        return Rect {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
        };
    }
    let sw = screen_w as f32;
    let sh = screen_h as f32;
    let iw = img_w as f32;
    let ih = img_h as f32;
    let scale = (sw / iw).min(sh / ih);
    let w = iw * scale;
    let h = ih * scale;
    Rect {
        x: (sw - w) * 0.5,
        y: (sh - h) * 0.5,
        w,
        h,
    }
}

pub struct Renderer {
    gl: glow::Context,
    paths: MolduraPaths,
    screen_w: u32,
    screen_h: u32,
    textured: TexturedProgram,
    solid: SolidProgram,
    vao: Option<glow::VertexArray>,
    vbo: glow::Buffer,
    font_texture: glow::Texture,
    textures: TextureCache,
    overlay_tracker: StatusOverlayTracker,
}

impl Renderer {
    pub fn new(
        gl: glow::Context,
        paths: MolduraPaths,
        screen_w: u32,
        screen_h: u32,
    ) -> Result<Self> {
        Self::with_texture_budget(
            gl,
            paths,
            screen_w,
            screen_h,
            TextureBudgetConfig::default(),
        )
    }

    pub fn with_texture_budget(
        gl: glow::Context,
        paths: MolduraPaths,
        screen_w: u32,
        screen_h: u32,
        budget: TextureBudgetConfig,
    ) -> Result<Self> {
        let dialect = ShaderDialect::from_context(&gl);
        unsafe {
            let textured = TexturedProgram::new(&gl, dialect)?;
            let solid = match SolidProgram::new(&gl, dialect) {
                Ok(p) => p,
                Err(e) => {
                    textured.destroy(&gl);
                    return Err(e);
                }
            };

            let vao = if dialect.requires_vao() {
                let v = gl.create_vertex_array().map_err(|e| anyhow!(e))?;
                gl.bind_vertex_array(Some(v));
                Some(v)
            } else {
                None
            };

            let vbo = gl.create_buffer().map_err(|e| anyhow!(e))?;
            let font_texture = upload_font_atlas(&gl)?;

            gl.viewport(0, 0, screen_w as i32, screen_h as i32);
            gl.disable(glow::DEPTH_TEST);
            gl.enable(glow::BLEND);
            gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);

            Ok(Self {
                gl,
                paths,
                screen_w,
                screen_h,
                textured,
                solid,
                vao,
                vbo,
                font_texture,
                textures: TextureCache::new(budget),
                overlay_tracker: StatusOverlayTracker::new(Instant::now()),
            })
        }
    }

    pub fn resize(&mut self, screen_w: u32, screen_h: u32) {
        self.screen_w = screen_w.max(1);
        self.screen_h = screen_h.max(1);
        unsafe {
            self.gl
                .viewport(0, 0, self.screen_w as i32, self.screen_h as i32);
        }
    }

    pub fn render(&mut self, view: &RenderView, software_dim_alpha: f32) {
        unsafe {
            self.gl
                .viewport(0, 0, self.screen_w as i32, self.screen_h as i32);
            self.gl.clear_color(0.0, 0.0, 0.0, 1.0);
            self.gl.clear(glow::COLOR_BUFFER_BIT);
            self.gl.enable(glow::BLEND);
            self.gl
                .blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);

            if matches!(view, RenderView::ScreenOff) {
                return;
            }

            self.textures.pump_uploads(&self.gl);

            match view {
                RenderView::EmptyState { status } => {
                    self.render_empty_state(status);
                }
                RenderView::Slideshow {
                    current,
                    next,
                    crossfade_t,
                    drag_offset_px,
                    status,
                } => {
                    self.render_slideshow(current, next.as_ref(), *crossfade_t, *drag_offset_px);
                    if let Some(st) = status {
                        self.render_status_overlay(st);
                    }
                }
                RenderView::Gallery {
                    visible,
                    scroll_y,
                    viewport_w: _,
                    viewport_h: _,
                    status,
                } => {
                    self.render_gallery(visible, *scroll_y);
                    if let Some(st) = status {
                        self.render_status_overlay(st);
                    }
                }
                RenderView::ScreenOff => {}
            }

            let dim = software_dim_alpha.clamp(0.0, 1.0);
            if dim > 0.0 {
                self.draw_solid_quad(
                    0.0,
                    0.0,
                    self.screen_w as f32,
                    self.screen_h as f32,
                    [0.0, 0.0, 0.0, dim],
                );
            }
        }
    }

    pub fn invalidate_photo(&mut self, id: &PhotoId) {
        unsafe {
            self.textures.invalidate_photo(&self.gl, id);
        }
    }

    pub fn clear_cache(&mut self) {
        unsafe {
            self.textures.clear(&self.gl);
        }
    }

    pub fn has_pending_texture_uploads(&self) -> bool {
        self.textures.has_pending_uploads()
    }

    /// Pre-decodes upcoming slideshow photos in the background before they appear.
    pub fn prefetch(&mut self, photos: &[PhotoMeta]) {
        for photo in photos {
            let path = self.paths.photo_path(&photo.filename);
            self.textures.prefetch(&photo.id, TextureKind::Full, path);
        }
    }

    unsafe fn render_slideshow(
        &mut self,
        current: &PhotoMeta,
        next: Option<&PhotoMeta>,
        crossfade_t: f32,
        drag_offset_px: f32,
    ) {
        let sw = self.screen_w as f32;
        if drag_offset_px != 0.0 {
            self.draw_photo_fit(current, drag_offset_px, 1.0);
            if let Some(neighbor) = next {
                let neighbor_offset = if drag_offset_px < 0.0 {
                    drag_offset_px + sw
                } else {
                    drag_offset_px - sw
                };
                self.draw_photo_fit(neighbor, neighbor_offset, 1.0);
            }
        } else {
            let t = crossfade_t.clamp(0.0, 1.0);
            if t > 0.0 {
                if let Some(next_photo) = next {
                    // Exact linear crossfade: (1 - t) * current + t * next
                    // over the cleared black background using additive second pass.
                    self.draw_photo_fit(current, 0.0, 1.0 - t);
                    self.gl.blend_func(glow::SRC_ALPHA, glow::ONE);
                    self.draw_photo_fit(next_photo, 0.0, t);
                    self.gl
                        .blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
                    return;
                }
            }
            self.draw_photo_fit(current, 0.0, 1.0);
        }
    }

    unsafe fn draw_photo_fit(&mut self, photo: &PhotoMeta, x_offset: f32, alpha: f32) {
        let path = self.paths.photo_path(&photo.filename);
        if let TextureLookup::Ready {
            texture,
            width,
            height,
        } = self.textures.request(&photo.id, TextureKind::Full, path)
        {
            let rect = aspect_fit_rect(width, height, self.screen_w, self.screen_h);
            self.draw_textured_quad(
                texture,
                rect.x + x_offset,
                rect.y,
                rect.w,
                rect.h,
                (0.0, 0.0, 1.0, 1.0),
                [1.0, 1.0, 1.0, alpha],
            );
        }
    }

    unsafe fn render_gallery(&mut self, visible: &[GalleryTile], scroll_y: f32) {
        let sh = self.screen_h as f32;
        let mut border_verts = Vec::with_capacity(visible.len() * 12);
        let mut placeholder_verts = Vec::new();
        let mut ready_tiles: Vec<(glow::Texture, f32, f32, f32)> =
            Vec::with_capacity(visible.len());

        for tile in visible {
            let screen_y = tile.y - scroll_y;
            let path = self.paths.thumb_path(&tile.photo.filename);
            if screen_y + tile.size < 0.0 || screen_y > sh {
                // Pre-decode margin rows just above/below the viewport before they scroll in.
                self.textures
                    .prefetch(&tile.photo.id, TextureKind::Thumb, path);
                continue;
            }

            push_solid_quad_verts(
                &mut border_verts,
                tile.x - 1.0,
                screen_y - 1.0,
                tile.size + 2.0,
                tile.size + 2.0,
            );

            match self
                .textures
                .request(&tile.photo.id, TextureKind::Thumb, path)
            {
                TextureLookup::Ready { texture, .. } => {
                    ready_tiles.push((texture, tile.x, screen_y, tile.size));
                }
                TextureLookup::Loading | TextureLookup::Failed => {
                    push_solid_quad_verts(
                        &mut placeholder_verts,
                        tile.x,
                        screen_y,
                        tile.size,
                        tile.size,
                    );
                }
            }
        }

        if !border_verts.is_empty() {
            self.draw_solid_verts(&border_verts, [0.16, 0.16, 0.18, 1.0]);
        }
        if !placeholder_verts.is_empty() {
            self.draw_solid_verts(&placeholder_verts, [0.12, 0.12, 0.14, 1.0]);
        }
        if !ready_tiles.is_empty() {
            self.begin_textured_batch([1.0, 1.0, 1.0, 1.0]);
            for (texture, x, y, size) in ready_tiles {
                #[rustfmt::skip]
                let verts: [f32; 24] = [
                    x,        y,        0.0, 0.0,
                    x + size, y,        1.0, 0.0,
                    x + size, y + size, 1.0, 1.0,
                    x,        y,        0.0, 0.0,
                    x + size, y + size, 1.0, 1.0,
                    x,        y + size, 0.0, 1.0,
                ];
                self.gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                self.gl.buffer_data_u8_slice(
                    glow::ARRAY_BUFFER,
                    f32_slice_as_u8(&verts),
                    glow::STREAM_DRAW,
                );
                self.gl.draw_arrays(glow::TRIANGLES, 0, 6);
            }
        }
    }

    unsafe fn render_empty_state(&mut self, status: &StatusOverlay) {
        let now = Instant::now();
        let ap = self.overlay_tracker.resolve_ap(&self.paths, status, now);
        let plan = build_empty_state_plan(status, ap.as_ref());

        let base_scale = ((self.screen_w.min(self.screen_h) as f32) / 240.0).clamp(2.0, 5.0);
        let line_gap = 6.0 * base_scale;

        let mut total_h = 0.0f32;
        for (i, line) in plan.lines.iter().enumerate() {
            let scale = base_scale * line.scale_mul as f32;
            let (_, lh) = measure_text(&line.text, scale);
            total_h += lh;
            if i + 1 < plan.lines.len() {
                total_h += line_gap;
            }
        }

        let qr_tex = if let Some(creds) = &plan.qr_credentials {
            self.overlay_tracker
                .ensure_qr_texture(&self.gl, &creds.ssid, &creds.password)
        } else {
            None
        };
        let qr_size = if qr_tex.is_some() {
            (self.screen_w.min(self.screen_h) as f32 * 0.28).clamp(96.0, 240.0)
        } else {
            0.0
        };
        if qr_size > 0.0 {
            total_h += line_gap * 2.0 + qr_size;
        }

        let mut y = ((self.screen_h as f32 - total_h) * 0.5).max(16.0);
        let sw = self.screen_w as f32;
        for line in &plan.lines {
            let scale = base_scale * line.scale_mul as f32;
            let (lw, lh) = measure_text(&line.text, scale);
            let x = ((sw - lw) * 0.5).max(8.0);
            let color = if line.is_error {
                [1.0, 0.45, 0.45, 1.0]
            } else if line.scale_mul > 1 {
                [0.95, 0.95, 0.98, 1.0]
            } else {
                [0.78, 0.80, 0.85, 1.0]
            };
            self.draw_text(&line.text, x, y, scale, color);
            y += lh + line_gap;
        }

        if let Some((tex, _, _)) = qr_tex {
            let qr_x = (sw - qr_size) * 0.5;
            let qr_y = y + line_gap;
            self.draw_textured_quad(
                tex,
                qr_x,
                qr_y,
                qr_size,
                qr_size,
                (0.0, 0.0, 1.0, 1.0),
                [1.0, 1.0, 1.0, 1.0],
            );
        }
    }

    unsafe fn render_status_overlay(&mut self, status: &StatusOverlay) {
        let now = Instant::now();
        let content = self
            .overlay_tracker
            .visible_content(&self.paths, status, now);
        if content.lines.is_empty() && status.network_state != NetworkState::SetupAp {
            return;
        }

        let scale = ((self.screen_w.min(self.screen_h) as f32) / 360.0).clamp(1.5, 3.0);
        let pad = 10.0 * (scale / 2.0);
        let line_h = CELL_H as f32 * scale;
        let margin = 16.0;

        let mut max_w = 0.0f32;
        for line in &content.lines {
            let (w, _) = measure_text(&line.text, scale);
            max_w = max_w.max(w);
        }

        let qr_tex = if status.network_state == NetworkState::SetupAp {
            content.ap.as_ref().and_then(|ap| {
                self.overlay_tracker
                    .ensure_qr_texture(&self.gl, &ap.ssid, &ap.password)
            })
        } else {
            None
        };

        let qr_size = if qr_tex.is_some() { 96.0 } else { 0.0 };
        let text_h = content.lines.len() as f32 * line_h;
        let box_w = (max_w + pad * 2.0).max(qr_size + pad * 2.0);
        let box_h = text_h + pad * 2.0 + if qr_size > 0.0 { qr_size + pad } else { 0.0 };

        let box_x = margin;
        let box_y = (self.screen_h as f32 - margin - box_h).max(margin);

        let has_error = content.lines.iter().any(|l| l.level == MessageLevel::Error);
        let bg = if has_error {
            [0.35, 0.06, 0.06, 0.86]
        } else {
            [0.08, 0.09, 0.12, 0.82]
        };
        self.draw_solid_quad(box_x, box_y, box_w, box_h, bg);

        let mut y = box_y + pad;
        for line in &content.lines {
            let color = match line.level {
                MessageLevel::Error => [1.0, 0.55, 0.55, 1.0],
                MessageLevel::Info => [0.92, 0.94, 0.98, 1.0],
            };
            self.draw_text(&line.text, box_x + pad, y, scale, color);
            y += line_h;
        }

        if let Some((tex, _, _)) = qr_tex {
            self.draw_textured_quad(
                tex,
                box_x + pad,
                y + pad * 0.5,
                qr_size,
                qr_size,
                (0.0, 0.0, 1.0, 1.0),
                [1.0, 1.0, 1.0, 1.0],
            );
        }
    }

    unsafe fn draw_solid_quad(&self, x: f32, y: f32, w: f32, h: f32, color: [f32; 4]) {
        #[rustfmt::skip]
        let verts: [f32; 12] = [
            x,     y,
            x + w, y,
            x + w, y + h,
            x,     y,
            x + w, y + h,
            x,     y + h,
        ];
        self.draw_solid_verts(&verts, color);
    }

    unsafe fn draw_solid_verts(&self, verts: &[f32], color: [f32; 4]) {
        if let Some(vao) = self.vao {
            self.gl.bind_vertex_array(Some(vao));
        }
        self.gl.use_program(Some(self.solid.program));
        self.gl.uniform_2_f32(
            Some(&self.solid.u_viewport),
            self.screen_w as f32,
            self.screen_h as f32,
        );
        self.gl.uniform_4_f32(
            Some(&self.solid.u_color),
            color[0],
            color[1],
            color[2],
            color[3],
        );

        self.gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.vbo));
        self.gl.buffer_data_u8_slice(
            glow::ARRAY_BUFFER,
            f32_slice_as_u8(verts),
            glow::STREAM_DRAW,
        );
        self.gl.enable_vertex_attrib_array(0);
        self.gl
            .vertex_attrib_pointer_f32(0, 2, glow::FLOAT, false, 8, 0);
        self.gl.disable_vertex_attrib_array(1);
        self.gl
            .draw_arrays(glow::TRIANGLES, 0, (verts.len() / 2) as i32);
    }

    unsafe fn begin_textured_batch(&self, color: [f32; 4]) {
        if let Some(vao) = self.vao {
            self.gl.bind_vertex_array(Some(vao));
        }
        self.gl.use_program(Some(self.textured.program));
        self.gl.uniform_2_f32(
            Some(&self.textured.u_viewport),
            self.screen_w as f32,
            self.screen_h as f32,
        );
        self.gl.uniform_4_f32(
            Some(&self.textured.u_color),
            color[0],
            color[1],
            color[2],
            color[3],
        );
        self.gl.active_texture(glow::TEXTURE0);
        self.gl.uniform_1_i32(Some(&self.textured.u_tex), 0);
        self.gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.vbo));
        self.gl.enable_vertex_attrib_array(0);
        self.gl
            .vertex_attrib_pointer_f32(0, 2, glow::FLOAT, false, 16, 0);
        self.gl.enable_vertex_attrib_array(1);
        self.gl
            .vertex_attrib_pointer_f32(1, 2, glow::FLOAT, false, 16, 8);
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn draw_textured_quad(
        &self,
        texture: glow::Texture,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        uv: (f32, f32, f32, f32),
        color: [f32; 4],
    ) {
        let (u0, v0, u1, v1) = uv;
        #[rustfmt::skip]
        let verts: [f32; 24] = [
            x,     y,     u0, v0,
            x + w, y,     u1, v0,
            x + w, y + h, u1, v1,
            x,     y,     u0, v0,
            x + w, y + h, u1, v1,
            x,     y + h, u0, v1,
        ];
        self.draw_textured_verts(texture, &verts, 6, color);
    }

    unsafe fn draw_text(&self, text: &str, x: f32, y: f32, scale: f32, color: [f32; 4]) {
        let quads = layout_text_quads(text, x, y, scale);
        if quads.is_empty() {
            return;
        }
        let mut verts = Vec::with_capacity(quads.len() * 24);
        for q in &quads {
            #[rustfmt::skip]
            verts.extend_from_slice(&[
                q.x,       q.y,       q.u0, q.v0,
                q.x + q.w, q.y,       q.u1, q.v0,
                q.x + q.w, q.y + q.h, q.u1, q.v1,
                q.x,       q.y,       q.u0, q.v0,
                q.x + q.w, q.y + q.h, q.u1, q.v1,
                q.x,       q.y + q.h, q.u0, q.v1,
            ]);
        }
        self.draw_textured_verts(self.font_texture, &verts, (quads.len() * 6) as i32, color);
    }

    unsafe fn draw_textured_verts(
        &self,
        texture: glow::Texture,
        verts: &[f32],
        vertex_count: i32,
        color: [f32; 4],
    ) {
        if let Some(vao) = self.vao {
            self.gl.bind_vertex_array(Some(vao));
        }
        self.gl.use_program(Some(self.textured.program));
        self.gl.uniform_2_f32(
            Some(&self.textured.u_viewport),
            self.screen_w as f32,
            self.screen_h as f32,
        );
        self.gl.uniform_4_f32(
            Some(&self.textured.u_color),
            color[0],
            color[1],
            color[2],
            color[3],
        );
        self.gl.active_texture(glow::TEXTURE0);
        self.gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        self.gl.uniform_1_i32(Some(&self.textured.u_tex), 0);

        self.gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.vbo));
        self.gl.buffer_data_u8_slice(
            glow::ARRAY_BUFFER,
            f32_slice_as_u8(verts),
            glow::STREAM_DRAW,
        );
        self.gl.enable_vertex_attrib_array(0);
        self.gl
            .vertex_attrib_pointer_f32(0, 2, glow::FLOAT, false, 16, 0);
        self.gl.enable_vertex_attrib_array(1);
        self.gl
            .vertex_attrib_pointer_f32(1, 2, glow::FLOAT, false, 16, 8);
        self.gl.draw_arrays(glow::TRIANGLES, 0, vertex_count);
    }
}

fn push_solid_quad_verts(out: &mut Vec<f32>, x: f32, y: f32, w: f32, h: f32) {
    #[rustfmt::skip]
    out.extend_from_slice(&[
        x,     y,
        x + w, y,
        x + w, y + h,
        x,     y,
        x + w, y + h,
        x,     y + h,
    ]);
}

impl Drop for Renderer {
    fn drop(&mut self) {
        unsafe {
            self.textures.clear(&self.gl);
            self.overlay_tracker.destroy(&self.gl);
            self.gl.delete_texture(self.font_texture);
            self.gl.delete_buffer(self.vbo);
            if let Some(vao) = self.vao.take() {
                self.gl.delete_vertex_array(vao);
            }
            self.textured.destroy(&self.gl);
            self.solid.destroy(&self.gl);
        }
    }
}

unsafe fn upload_font_atlas(gl: &glow::Context) -> Result<glow::Texture> {
    let rgba = build_font_atlas_rgba();
    let tex = gl.create_texture().map_err(|e| anyhow!(e))?;
    gl.bind_texture(glow::TEXTURE_2D, Some(tex));
    gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
    gl.tex_parameter_i32(
        glow::TEXTURE_2D,
        glow::TEXTURE_MIN_FILTER,
        glow::NEAREST as i32,
    );
    gl.tex_parameter_i32(
        glow::TEXTURE_2D,
        glow::TEXTURE_MAG_FILTER,
        glow::NEAREST as i32,
    );
    gl.tex_parameter_i32(
        glow::TEXTURE_2D,
        glow::TEXTURE_WRAP_S,
        glow::CLAMP_TO_EDGE as i32,
    );
    gl.tex_parameter_i32(
        glow::TEXTURE_2D,
        glow::TEXTURE_WRAP_T,
        glow::CLAMP_TO_EDGE as i32,
    );
    gl.tex_image_2d(
        glow::TEXTURE_2D,
        0,
        glow::RGBA as i32,
        ATLAS_W as i32,
        ATLAS_H as i32,
        0,
        glow::RGBA,
        glow::UNSIGNED_BYTE,
        glow::PixelUnpackData::Slice(Some(&rgba)),
    );
    gl.bind_texture(glow::TEXTURE_2D, None);
    Ok(tex)
}

fn f32_slice_as_u8(slice: &[f32]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(slice.as_ptr().cast::<u8>(), std::mem::size_of_val(slice)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aspect_fit_landscape_on_portrait() {
        let r = aspect_fit_rect(1600, 900, 1080, 1920);
        assert!((r.w - 1080.0).abs() < 0.01);
        assert!((r.h - 607.5).abs() < 0.01);
        assert!(r.x.abs() < 0.01);
        assert!((r.y - 656.25).abs() < 0.01);
    }

    #[test]
    fn aspect_fit_portrait_on_landscape() {
        let r = aspect_fit_rect(900, 1600, 1920, 1080);
        assert!((r.w - 607.5).abs() < 0.01);
        assert!((r.h - 1080.0).abs() < 0.01);
        assert!((r.x - 656.25).abs() < 0.01);
        assert!(r.y.abs() < 0.01);
    }

    #[test]
    fn aspect_fit_exact_and_zero_inputs() {
        let exact = aspect_fit_rect(1920, 1080, 1920, 1080);
        assert_eq!(
            exact,
            Rect {
                x: 0.0,
                y: 0.0,
                w: 1920.0,
                h: 1080.0
            }
        );

        let zero = aspect_fit_rect(0, 1080, 1920, 1080);
        assert_eq!(zero.w, 0.0);
        assert_eq!(zero.h, 0.0);
    }
}
