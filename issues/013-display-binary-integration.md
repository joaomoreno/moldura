# 013: Display Binary Integration (`moldura-display`)

- **ID:** 013
- **Wave:** 3
- **Area:** Display (`moldura-display`)
- **Depends on:** 002, 005, 006, 009, 010, 011
- **Blocks:** 014, 015, 016
- **Owned paths:**
  - `crates/moldura-display/src/main.rs`
  - `crates/moldura-display/src/app.rs`

---

## Goal

Wire together the `moldura-display` binary: backend selection (`drm-backend` vs `desktop-backend`), startup storage recovery, `display.json` publishing, live `inotify` photo/config reloading, `BrightnessController`, and an energy-efficient render/event loop.

---

## Context & Interface Contracts

Connects:
- `PhotoStorage` & `StorageWatcher` (`002`)
- `GestureRecognizer` (`004`)
- `AppState` (`005`)
- `BrightnessController` (`006`)
- `Renderer` (`009`)
- `DesktopBackend` (`010`) / `DrmBackend` (`011`)

---

## Requirements

1. **Startup sequence (optimized for fast time-to-first-frame):**
   - Initialize `MolduraPaths::from_env()` and `PhotoStorage`.
   - Run `ensure_dirs()` + `recover_and_cleanup()`.
   - Initialize the active `DisplayBackend` (`drm-backend` by default on Linux/RPi4, or `desktop-backend` when built with `desktop-backend`).
   - Write `DisplayInfo` via `storage.write_display_info(&display_info)` so `moldura-web` knows the exact screen dimensions.
   - Load `AppConfig` and initial `list_photos(config.sort_order)`.
   - Create `Renderer` and immediately render frame 1 (even before network/web server is up!).
   - Start `StorageWatcher` in the background.
2. **Main loop (`app.rs`):**
   - Poll `backend.poll_events()` -> feed `TouchEvent`s to `GestureRecognizer` -> dispatch `GestureEvent`s to `AppState` (keeping `GestureRecognizer` mode synced with `AppState` `UiMode`).
   - Poll `StorageWatcher` channel non-blockingly:
     - On `PhotosChanged`: reload `list_photos(config.sort_order)`, update `AppState::set_photos(...)`.
     - On `ConfigChanged`: reload `AppConfig`, update `AppState::set_config(...)` and re-sort photos if `sort_order` changed.
   - Evaluate `BrightnessController::update(...)` periodically (e.g. every 1s or on config change), checking `paths.time_synced_marker().exists()`.
   - **Smart frame pacing:**
     - When `state.is_animating()` or `renderer.has_pending_texture_uploads()` is `true`: run at full vsync / 60fps.
     - When idle (static photo displayed): sleep in short intervals (e.g. 50–100 ms, or until next slideshow advance / touch / watcher event) without spinning CPU at 100%, keeping RPi4 cool.
3. **Graceful shutdown:**
   - Handle `SIGTERM` / `SIGINT` cleanly so `DrmBackend::drop` restores CRTC state.

---

## Implementation Notes & Pitfalls

- If both `drm-backend` and `desktop-backend` features are enabled in a workspace check, allow selecting via `--desktop` CLI flag or `MOLDURA_BACKEND=desktop|drm` (defaulting to `desktop` if `drm-backend` is disabled, or `drm` if `desktop-backend` is disabled).
- Ensure `moldura-display` never blocks on `moldura-web` or Wi-Fi; it must work 100% standalone.

---

## Acceptance Criteria

- [ ] Compiles and runs cleanly with `--features desktop-backend`.
- [ ] Compiles cleanly with `--no-default-features --features drm-backend`.
- [ ] Publishes `/run/moldura/display.json` on startup.
- [ ] Live photo additions/deletions and config updates from disk appear on screen without restarting `moldura-display`.
- [ ] Idle CPU usage is low when no animation is active.

---

## Verification

```bash
cargo test -p moldura-display --features desktop-backend
cargo check -p moldura-display --no-default-features --features drm-backend
cargo clippy -p moldura-display --features desktop-backend -- -D warnings
```
