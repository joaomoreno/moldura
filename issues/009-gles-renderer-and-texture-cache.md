# 009: GLES Renderer and Texture Cache

- **ID:** 009
- **Wave:** 2
- **Area:** Display (`moldura-display`)
- **Depends on:** 001, 005
- **Blocks:** 010, 011, 013
- **Owned paths:**
  - `crates/moldura-display/src/backend/mod.rs` (keep the `#[cfg(feature = ...)] pub mod desktop; pub mod drm;` lines created by `001`)
  - `crates/moldura-display/src/renderer/mod.rs`
  - `crates/moldura-display/src/renderer/shaders.rs`
  - `crates/moldura-display/src/renderer/textures.rs`
  - `crates/moldura-display/src/renderer/empty_state.rs`
  - `crates/moldura-display/src/renderer/font.rs` (embedded bitmap font)
  - `crates/moldura-display/src/renderer/status_overlay.rs`

---

## Goal

Implement the `DisplayBackend` trait, a `glow`-based OpenGL ES 2.0/3.0 (and Desktop GL 3.3) renderer, and a background-threaded LRU GPU texture cache that renders letterboxed slideshows, smooth crossfades, swipe transitions, scrollable thumbnail galleries, software dimming, and an empty-state screen.

---

## Context & Interface Contracts

Uses `DisplayInfo`, `PhotoId`, `MolduraPaths` from `001` and `RenderView`, `GalleryTile` from `005`.

### Backend Trait (`crates/moldura-display/src/backend/mod.rs`)
```rust
pub trait DisplayBackend {
    fn display_info(&self) -> DisplayInfo;
    fn poll_events(&mut self) -> Vec<BackendEvent>; // TouchEvent, Resize, Quit
    fn make_current(&self) -> anyhow::Result<()>;
    fn swap_buffers(&mut self) -> anyhow::Result<()>;
    fn get_proc_address(&self, name: &str) -> *const std::ffi::c_void;
    /// Screen power. DRM: DPMS off/on. Desktop: draw black and log.
    fn set_display_power(&mut self, on: bool) -> anyhow::Result<()>;
}
```
(The concrete `BackendEvent` enum is defined here: `Touch(TouchEvent)`, `Resize(DisplayInfo)`, `DisplayLost`, `Quit`. `010`, `011`, and `013` use it.)

### Renderer (`crates/moldura-display/src/renderer/mod.rs`)
- `Renderer::new(gl: glow::Context, paths: MolduraPaths, screen_w: u32, screen_h: u32) -> Result<Self>`
- `resize(&mut self, screen_w: u32, screen_h: u32)`
- `render(&mut self, view: &RenderView, software_dim_alpha: f32)`
- `invalidate_photo(&mut self, id: &PhotoId)` / `clear_cache(&mut self)`
- `has_pending_texture_uploads(&self) -> bool` (so the main loop knows to redraw when an async decode finishes!)

---

## Requirements

1. **Letterbox framing (user-chosen):**
   - Clear background to pure black `(0, 0, 0, 1)`.
   - Compute quad aspect-fit rectangle inside `(screen_w, screen_h)` so the entire photo is visible with black bars on top/bottom or left/right.
2. **Slideshow rendering:**
   - Support `drag_offset_px` horizontal translation for both `current` and adjacent `next`/`prev` photo during swipe.
   - Support `crossfade_t` (`0.0..=1.0`) alpha blending between `current` and `next`.
3. **Gallery rendering:**
   - Render `GalleryTile` quads offset by `-scroll_y`, culling tiles outside `[0, screen_h]`.
   - Highlight or cleanly frame tiles with subtle rounded/solid border or spacing.
4. **Software dimming overlay:**
   - If `software_dim_alpha > 0.0`, draw a fullscreen black quad with alpha `software_dim_alpha` as the final pass.
5. **Zero-dependency Empty State (`empty_state.rs`, `font.rs`):**
   - When `RenderView::EmptyState` is active (0 photos), render a clean centered message using an embedded 5×7 or 8×8 bitmap font texture. **No system fonts or `fontconfig` are needed**, which matters for a minimal SquashFS.
   - The message must show **both** `HTTP://<HOSTNAME>.LOCAL` **and** `HTTP://<IP>` from `NetworkStatus`, because `.local` mDNS resolution is unreliable on some Android and Windows clients. If the network is `unconfigured` or `setup_ap`, show Wi-Fi setup instructions instead (`020`).
6. **Status Overlay (`status_overlay.rs`):**
   - Renders the `StatusOverlay` from `RenderView` (`005`) as a small, unobtrusive bitmap-font badge or banner. Typical messages: "NO WI-FI CONFIGURED", "CONNECTING…", "STORAGE ERROR — READ-ONLY", "STORAGE FULL", hostname/IP.
   - Persistent for errors. Transient (about 10 s after boot or after a gallery open) for info such as the IP.
   - In `setup_ap` mode (`020`), show the hotspot SSID and password plus a **QR code** (`WIFI:T:WPA;S:<ssid>;P:<pw>;;`) generated with pure-Rust `qrcodegen` and drawn as a texture.
7. **Missing thumbnails:** draw a neutral placeholder tile when a thumb file is missing or fails to decode, and never panic.
8. **Async Decode & Bounded LRU Texture Cache (`textures.rs`):**
   - Decode JPEGs on a background worker thread (`image` or `zune-jpeg`) so the 60fps render thread never stalls.
   - Upload decoded RGB/RGBA bytes to GL textures on the render thread (budgeted, e.g. 1–2 uploads per frame).
   - Bound GPU memory with an LRU cache (e.g. max ~8 full-res display textures + ~64 thumbnail textures) and call `gl.delete_texture` on eviction.

---

## Implementation Notes & Pitfalls

- Write GLSL shaders compatible with **both** OpenGL ES 2.0/3.0 (`#version 100` or `#version 300 es` with `precision mediump float;`) and Desktop OpenGL 3.3 (`#version 330 core`) by checking `gl.version()` at shader compile time.
- Remember `GL_UNPACK_ALIGNMENT = 1` when uploading RGB (`3`-byte) textures whose width isn't a multiple of 4!
- **GPU memory on RPi4 comes from CMA.** A 1920×1080 RGBA texture is about 8 MB, so 8 full-res textures plus 64 thumbs and the scanout buffers need roughly 100 MB of CMA. Measure actual usage and coordinate the `cma-` value of the `vc4-kms-v3d` overlay with `008`. Make the cache limits configurable (a byte budget, not just a count) for 4K screens.

---

## Acceptance Criteria

- [ ] Shaders compile on both OpenGL ES and Desktop OpenGL.
- [ ] Aspect-fit letterbox math tested for landscape-on-portrait, portrait-on-landscape, and exact-fit screens.
- [ ] LRU texture cache evicts oldest textures and deletes GL resources cleanly.
- [ ] Empty state renders without any external font files and shows both the `.local` URL and the IP.
- [ ] Status overlay renders error and info messages. A missing thumb renders a placeholder.

---

## Verification

```bash
cargo test -p moldura-display renderer
cargo clippy -p moldura-display --all-targets -- -D warnings
```
