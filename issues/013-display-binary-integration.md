# 013: Display Binary Integration (`moldura-display`)

- **ID:** 013
- **Wave:** 3
- **Area:** Display (`moldura-display`)
- **Depends on:** 002, 005, 006, 009, 010, 011
- **Blocks:** 014, 015, 016
- **Owned paths:**
  - `crates/moldura-display/src/main.rs` (thin wrapper)
  - `crates/moldura-display/src/app.rs`

---

## Goal

Wire together the `moldura-display` binary. This covers:
- backend selection
- `display.json` publishing
- live reloading of photos, config, and status via `inotify`
- the shuffle deck and the timezone-aware `BrightnessController`
- screen power (DPMS) control and the status overlay
- a liveness heartbeat for the supervisor
- an energy-efficient render/event loop

---

## Context & Interface Contracts

Connects:
- `PhotoStorage` and `StorageWatcher` (`002`)
- `GestureRecognizer` (`004`)
- `AppState` (`005`)
- `BrightnessController` (`006`)
- `Renderer` (`009`)
- `DesktopBackend` (`010`) / `DrmBackend` (`011`)

---

## Requirements

1. **Startup sequence (optimized for a fast first frame):**
   - `MolduraPaths::from_env()`, `PhotoStorage::new`, `ensure_dirs()`.
   - **Do not call `recover_and_cleanup()`.** `moldura-web` is the only writer (`002`). The display tolerates `.tmp/` leftovers and missing thumbs: the gallery shows a placeholder tile.
   - If `read_data_status()` is `failed`, still start and show the storage-error overlay. Never crash-loop.
   - Initialize the `DisplayBackend`. `011` waits for a connected display, so a monitor that is off at boot is not fatal.
   - `storage.write_display_info(&display_info)`.
   - `load_config()` + `list_photos(...)` → `AppState::new` (Shuffle is handled inside `AppState`).
   - Create the `Renderer` and render frame 1 immediately, before the network or web server is up.
   - Start `StorageWatcher`.
2. **Main loop (`app.rs`):**
   - `backend.poll_events()` → `GestureRecognizer` (mode synced with `UiMode`) → `AppState`.
   - Handle `StorageWatcher` events without blocking:
     - `PhotosChanged`: reload `list_photos` → `set_photos` (the shuffle deck is preserved) → `renderer.invalidate_photo` for removed IDs.
     - `ConfigChanged`: `set_config`.
     - `StatusChanged`: read `network.json`, `data-status`, and `time-synced` → `AppState::set_status(...)`.
   - About once a second: `brightness.update(&config, config.local_now(Utc::now()).time(), time_synced, state.wake_override_active())`.
     - `BrightnessOutput.screen_on == false` → `backend.set_display_power(false)` and stop rendering until a touch arrives (`005` handles tap-to-wake).
   - **Heartbeat:** touch `<run>/display.heartbeat` at least every 5 s from the main loop. The supervisor (`014`) kills and respawns the process if the heartbeat is older than 30 s, which catches GPU or driver hangs that never exit.
   - **Smart frame pacing:**
     - While `state.is_animating()` or `renderer.has_pending_texture_uploads()` is true, run at vsync.
     - When idle, sleep until the earliest of: the next slideshow advance, the next touch or watcher event, the next brightness or heartbeat tick. Cap the sleep at ≤ 1 s and never spin.
3. **Graceful shutdown:** `SIGTERM`/`SIGINT` → `DrmBackend::drop` restores the CRTC.
4. **Backend selection:** `--desktop` / `MOLDURA_BACKEND=desktop|drm` when both are compiled in. If no backend feature is compiled in, print a clear error and exit with a non-zero code.

---

## Implementation Notes & Pitfalls

- `moldura-display` must never block on `moldura-web`, Wi-Fi, or NTP. It works 100% standalone.
- Set `oom_score_adj` low (the supervisor does this in `014`) so that under memory pressure the kernel kills `moldura-web` first.

---

## Acceptance Criteria

- [ ] Compiles and runs with default features (`desktop-backend`).
- [ ] Compiles with `--no-default-features --features drm-backend`.
- [ ] Publishes `/run/moldura/display.json` on startup and never touches `.tmp/`, `photos/`, or `thumbs/`.
- [ ] Live photo, config, and status changes on disk show up on screen without a restart.
- [ ] Heartbeat file mtime advances while idle.
- [ ] Idle CPU usage is low when nothing is animating, and rendering stops while the screen is DPMS-off.

---

## Verification

```bash
cargo test -p moldura-display
cargo check -p moldura-display --no-default-features --features drm-backend
cargo clippy -p moldura-display --all-targets -- -D warnings
```
