# 011: DRM/KMS and `evdev` Touch Backend (Raspberry Pi 4)

- **ID:** 011
- **Wave:** 2
- **Area:** Display (`moldura-display`)
- **Depends on:** 001, 004, 009
- **Blocks:** 013
- **Owned paths:**
  - `crates/moldura-display/src/backend/drm.rs`
  - (`drm`, `gbm`, `khronos-egl`, `evdev` are pre-declared behind `drm-backend` by `001`)

---

## Goal

Implement the production Raspberry Pi 4 display and touch backend (`--features drm-backend`) using direct Linux DRM/KMS + GBM + EGL (no X11, no Wayland compositor) and non-blocking `evdev` touch input, auto-detecting the connected display's native resolution.

---

## Context & Interface Contracts

Implements `DisplayBackend` from `009` and emits `TouchEvent`s from `004`.

### Auto-Detected `DisplayInfo`
- Reads the preferred or first mode from the connected DRM connector (`mode.size()` -> `width`, `height`).
- Rotation comes from `MOLDURA_ROTATION` (`0`, `90`, `180`, `270`, default `0`). The init script exports it from the user-editable `/boot/moldura.conf` (`ROTATION=`, see `008`/`014`), because the rootfs is read-only. For `90`/`270`, swap `DisplayInfo.width`/`height` and transform touch coordinates to match.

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
   - Save the original CRTC state at startup and restore it on `Drop` (useful for SSH/console debugging).
5. **No display at boot and hotplug:**
   - If no card has a `Connected` connector (for example, the HDMI monitor is off or unplugged), **do not exit**. Log the condition, then retry discovery every 2 s, so the supervisor doesn't crash-loop. `013` shows nothing until a display appears.
   - At runtime, if `page_flip`/`set_crtc` fails with a disconnect-type error, emit `BackendEvent::DisplayLost`, tear down GBM/EGL, and re-run discovery. The renderer re-creates its GL resources.
6. **Screen power:** implement `set_display_power(on)` through the connector's `DPMS` property (or by disabling the CRTC). Skip page flips while the screen is off.

---

## Implementation Notes & Pitfalls

- **RPi4 dual-DRM trap:** Raspberry Pi 4 exposes `/dev/dri/card0` (`v3d`, render-only, 0 connectors) and `/dev/dri/card1` (`vc4`, KMS display, HDMI/DSI connectors) — or vice versa depending on probe order. Always iterate `/dev/dri/card*` and pick the first card that has a `Connected` connector!
- `evdev` touch devices may appear slightly after boot if USB/I2C probes late; if no touch device is found initially, log a warning and optionally re-scan periodically rather than crashing the slideshow.
- Gate everything behind `#[cfg(all(target_os = "linux", feature = "drm-backend"))]`.
- `moldura-display` may run as a non-root user in the `video` and `input` groups (`014`). The first opener of a card becomes DRM master without `CAP_SYS_ADMIN`, so open the card once and keep the fd. If master acquisition fails as non-root, report it clearly. `014` may fall back to running the display as root, but `moldura-web` never runs as root.

---

## Acceptance Criteria

- [ ] `cargo check -p moldura-display --no-default-features --features drm-backend` compiles cleanly on Linux.
- [ ] Card discovery selects the KMS card with a connected display rather than assuming `card0`.
- [ ] Touch coordinate scaling & 0/90/180/270° rotation math is unit-tested.
- [ ] Cleanly handles a missing touch device (shows the slideshow without panicking).
- [ ] Survives having no connected display at startup (keeps retrying) and recovers after a reconnect.
- [ ] `set_display_power(false/true)` toggles DPMS.

---

## Verification

```bash
cargo check -p moldura-display --no-default-features --features drm-backend
cargo test -p moldura-display --no-default-features --features drm-backend
cargo clippy -p moldura-display --no-default-features --features drm-backend -- -D warnings
```
