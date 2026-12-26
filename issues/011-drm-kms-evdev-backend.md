# 011: DRM/KMS and `evdev` Touch Backend (Raspberry Pi 4)

- **ID:** 011
- **Wave:** 2
- **Area:** Display (`moldura-display`)
- **Depends on:** 001, 004, 009
- **Blocks:** 013
- **Owned paths:**
  - `crates/moldura-display/src/backend/drm.rs`
  - `crates/moldura-display/Cargo.toml` (add `drm`, `gbm`, `khronos-egl`, `evdev` behind `drm-backend` feature)

---

## Goal

Implement the production Raspberry Pi 4 display and touch backend (`--features drm-backend`) using direct Linux DRM/KMS + GBM + EGL (no X11, no Wayland compositor) and non-blocking `evdev` touch input, auto-detecting the connected display's native resolution.

---

## Context & Interface Contracts

Implements `DisplayBackend` from `009` and emits `TouchEvent`s from `004`.

### Auto-Detected `DisplayInfo`
- Reads the preferred/first mode from the connected DRM connector (`mode.size()` -> `width`, `height`).
- Optional `MOLDURA_ROTATION` env var (`0`, `90`, `180`, `270`, default `0`) for portrait-mounted frames; swaps `DisplayInfo.width` / `height` when `90` or `270` and transforms touch coordinates accordingly.

---

## Requirements

1. **DRM/KMS + GBM + EGL initialization:**
   - Scan `/dev/dri/card*` (prefer the KMS-capable card — on RPi4, `vc4` is KMS while `v3d` is render-only! Verify `drm` device has connectors/CRTCs).
   - Find the first `Connected` connector, pick its preferred mode (fallback: first mode), and find a compatible encoder/CRTC.
   - Create a `gbm::Device` and `gbm::Surface` (`XRGB8888`, `SCANOUT | RENDERING`).
   - Initialize `EGL` (`EGL_PLATFORM_GBM_KHR` / `eglGetPlatformDisplay`), choose an `EGLConfig` matching `XRGB8888` (`EGL_OPENGL_ES2_BIT`), create an OpenGL ES 2.0/3.0 context, and `eglCreateWindowSurface`.
2. **Double-buffered vsync page flipping:**
   - On `swap_buffers()`: `eglSwapBuffers`, lock front BO from `gbm::Surface`, get/create DRM framebuffer (`add_framebuffer`), call `set_crtc` on first frame and `page_flip` (with `PAGE_FLIP_EVENT` wait) on subsequent frames, releasing the previous BO.
3. **`evdev` touch input:**
   - Scan `/dev/input/event*` for devices supporting `ABS_MT_POSITION_X`/`ABS_MT_POSITION_Y` (multi-touch type B) or `ABS_X`/`ABS_Y` + `BTN_TOUCH` (single-touch).
   - Set file descriptors `O_NONBLOCK` and poll them in `poll_events()`.
   - Read `absinfo` (`minimum`, `maximum`) for X and Y axes and linearly scale raw touch coordinates to `[0, screen_w)` × `[0, screen_h)`.
   - Apply touch coordinate rotation if `MOLDURA_ROTATION` is `90`, `180`, or `270`.
4. **Clean restore on exit:**
   - Save original CRTC state on startup and restore it on `Drop` (nice for SSH/console debugging).

---

## Implementation Notes & Pitfalls

- **RPi4 dual-DRM trap:** Raspberry Pi 4 exposes `/dev/dri/card0` (`v3d`, render-only, 0 connectors) and `/dev/dri/card1` (`vc4`, KMS display, HDMI/DSI connectors) — or vice versa depending on probe order. Always iterate `/dev/dri/card*` and pick the first card that has a `Connected` connector!
- `evdev` touch devices may appear slightly after boot if USB/I2C probes late; if no touch device is found initially, log a warning and optionally re-scan periodically rather than crashing the slideshow.
- Gate everything behind `#[cfg(all(target_os = "linux", feature = "drm-backend"))]`.

---

## Acceptance Criteria

- [ ] `cargo check -p moldura-display --no-default-features --features drm-backend` compiles cleanly on Linux.
- [ ] Card discovery selects the KMS card with a connected display rather than assuming `card0`.
- [ ] Touch coordinate scaling & 0/90/180/270° rotation math is unit-tested.
- [ ] Cleanly handles missing touch device (displays slideshow without panicking).

---

## Verification

```bash
cargo check -p moldura-display --no-default-features --features drm-backend
cargo test -p moldura-display --no-default-features --features drm-backend
cargo clippy -p moldura-display --no-default-features --features drm-backend -- -D warnings
```
