# 010: Desktop Dev Backend (`winit` + `glutin`)

- **ID:** 010
- **Wave:** 2
- **Area:** Display (`moldura-display`)
- **Depends on:** 001, 004, 009
- **Blocks:** 013
- **Owned paths:**
  - `crates/moldura-display/src/backend/desktop.rs`
  - (`winit`, `glutin`, `glutin-winit`, `raw-window-handle` are pre-declared behind `desktop-backend` by `001`)

---

## Goal

Implement a windowed desktop development backend (`--features desktop-backend`) so developers and agents can run, test, and visually verify `moldura-display` on a standard Linux/macOS/WSL desktop without Raspberry Pi 4 hardware.

---

## Context & Interface Contracts

Implements `DisplayBackend` from `009` and emits `TouchEvent`s from `004`.

### Configuration
- Accepts initial window dimensions (e.g. from CLI `--size 800x480` or env `MOLDURA_DEV_SIZE=1280x720`, default `800x480`).
- Emits `BackendEvent::Touch(TouchEvent)` and `BackendEvent::Resize(DisplayInfo)` and `BackendEvent::Quit`.

---

## Requirements

1. **Window & GL context:**
   - Create a `winit` window + `glutin` OpenGL 3.3 Core (or GLES) context with vsync enabled.
2. **Mouse-to-Touch simulation:**
   - Left mouse button `Pressed` -> `TouchPhase::Down`.
   - Cursor `Moved` while left button held -> `TouchPhase::Move`.
   - Left mouse button `Released` -> `TouchPhase::Up`.
   - Mouse wheel scroll -> optional synthetic vertical scroll or `GestureEvent` helper for convenient desktop gallery testing.
3. **Keyboard shortcuts for rapid testing:**
   - `Right` / `Left` arrows -> trigger next/prev photo swipe or synthetic swipe.
   - `G` -> toggle Gallery / Slideshow (or synthetic tap).
   - `Esc` / `Q` -> `BackendEvent::Quit`.
   - `set_display_power(false)` clears to black and logs it, so screen-off can be checked in screenshots.
4. **Headless Virtualization & Screenshot Support (`016`):**
   - Ensure `glutin` + `winit` initializes cleanly under `Xvfb` with Mesa `llvmpipe` (`LIBGL_ALWAYS_SOFTWARE=1`), with no hard requirement for hardware GPU extensions.
   - Support optional `--screenshot <path>` (or `MOLDURA_SCREENSHOT_PATH`) to capture the rendered framebuffer via `gl.read_pixels` and save a PNG for automated visual tests (`016`).
5. **Feature gating:**
   - Entire module gated behind `#[cfg(feature = "desktop-backend")]` so cross-compiling `moldura-display` for RPi4 with `--no-default-features --features drm-backend` pulls in zero X11/Wayland/winit dependencies.

---

## Implementation Notes & Pitfalls

- `winit` 0.29/0.30 uses an `ApplicationHandler` or `EventLoop::pump_events` (from `winit::platform::pump_events::EventLoopExtPumpEvents`) — `pump_events` fits cleanly into the unified `DisplayBackend::poll_events(&mut self)` loop shared with DRM/KMS!
- Scale cursor coordinates by `window.scale_factor()` if needed so physical pixel coordinates match `display_info()`.

---

## Acceptance Criteria

- [ ] `cargo check -p moldura-display --no-default-features --features desktop-backend` compiles cleanly.
- [ ] `cargo check -p moldura-display --no-default-features --features drm-backend` is unaffected (no winit/X11 leaked).
- [ ] Mouse drag/click maps accurately to `TouchEvent` `Down`/`Move`/`Up`.

---

## Verification

```bash
cargo check -p moldura-display --no-default-features --features desktop-backend
cargo clippy -p moldura-display --no-default-features --features desktop-backend -- -D warnings
```
