# 015: E2E and Power-Loss Test Scaffold

- **ID:** 015
- **Wave:** 3
- **Area:** QA / Integration
- **Depends on:** 012, 013
- **Blocks:** None
- **Owned paths:**
  - `crates/moldura-e2e/tests/e2e_workflow.rs`
  - `crates/moldura-e2e/tests/power_loss_recovery.rs`
  - `crates/moldura-e2e/Cargo.toml` (dev-deps on `moldura-core`, `moldura-web`, `moldura-display` with `default-features = false`)
  - `scripts/check-cross-compile.sh`
  - `docs/hardware-verification.md`

---

## Goal

Verify the complete Moldura software stack end-to-end with automated integration tests, simulated power-loss fault-injection tests, `aarch64` cross-compilation checks, and a concise on-hardware verification checklist for the Raspberry Pi 4.

---

## Context & Interface Contracts

Tests how `moldura-core`, `moldura-web` (`012`), and `moldura-display` (`013`) work together, using isolated temporary `MOLDURA_DATA_DIR` and `MOLDURA_RUN_DIR` directories.

> [!IMPORTANT]
> Tests live in the `crates/moldura-e2e` crate, **not** in a root `tests/` dir. The root `Cargo.toml` is a virtual manifest, so a root `tests/` would never be compiled. Tests import `moldura_web::build_router` and `moldura_display::state::AppState` through the lib targets created in `001`.

---

## Requirements

1. **E2E workflow tests (`tests/e2e_workflow.rs`):**
   - Write `display.json` (`800×480`) to temp `MOLDURA_RUN_DIR`.
   - Start `moldura-web` router/server on an ephemeral port (`127.0.0.1:0`, `MOLDURA_DISABLE_MDNS=1`).
   - Upload a batch containing:
     - Large landscape JPEG (e.g. `2400×1600`) -> verify stored photo is shrunk to fit `800×480` (`720×480`) and thumb is `320×320`.
     - Portrait JPEG with EXIF Orientation `6` -> verify output pixel dimensions are portrait and EXIF orientation is baked in.
     - Small PNG (`200×150`) -> verify NOT upscaled (`200×150`).
     - Fake MP4 video (`ftyp`) and fake HEIC (`ftypheic`): verify both are rejected in `errors[]` while the valid photos in the same batch succeed.
     - Re-upload of the same landscape JPEG: verify `duplicate: true` and no second file.
     - PNG with alpha and a JPEG with a Display P3 ICC profile: verify the alpha is flattened and the output is converted to sRGB (`003`).
   - Verify `GET /api/photos`, `GET /photos/:id`, `GET /thumbs/:id`, `PUT /api/config`, `GET /api/status`.
   - Verify `StorageWatcher` + `AppState` observe the new photos and config update, and `DELETE /api/photos/:id` removes them cleanly.
2. **Power-loss fault-injection tests (`tests/power_loss_recovery.rs`):**
   - Simulate mid-upload crash: leftover `.tmp/*.part` files + orphan file in `thumbs/` with no matching `photos/` file.
   - Simulate a corrupt `config.json` (truncated JSON).
   - Simulate a display crash during an upload: while `moldura-web` holds the writer lock and has an in-flight `.part`, start a second storage instance as the display would. Verify it cannot run `recover_and_cleanup` and the in-flight upload completes.
   - Simulate a full disk (injected `StorageStats`): verify the upload is rejected with `"storage full"` and `save_config` still succeeds.
   - Run `PhotoStorage::recover_and_cleanup()` and `load_config()`: verify `.tmp/` is empty, orphan thumb is removed, valid photos remain untouched, and `load_config()` returns valid defaults.
3. **Cross-compile check (`scripts/check-cross-compile.sh`):**
   - Script verifying `cargo check --target aarch64-unknown-linux-gnu -p moldura-web` and `cargo check --target aarch64-unknown-linux-gnu -p moldura-display --no-default-features --features drm-backend` (when target/toolchain is installed, or printing clear instructions).
4. **Hardware verification checklist (`docs/hardware-verification.md`):**
   - Practical checklist for real RPi4 testing: cold-boot timing (firmware stage and kernel-to-first-photo measured separately), a 10x sudden power-cut stress test during active upload and slideshow, a power cut during the **first-boot `/data` grow**, touch swipe and gallery responsiveness, upload from a phone via both `http://moldura.local` **and the IP shown on screen**, night dimming and DPMS screen-off after NTP sync (in the configured timezone), tap-to-wake, a hung-display watchdog test (`kill -STOP` the display, then expect a respawn within 30 s), an Ethernet-only boot, and an **OTA update over Wi-Fi**: check → download (toggle the router off mid-download to verify resume) → install → trial boot → commit, plus a deliberately broken bundle that must roll back.

---

## Implementation Notes & Pitfalls

- Generate synthetic JPEG/PNG/EXIF test images programmatically in the test suite using the `image` crate so no large binary fixtures need to be committed to git.
- Use `tempfile::tempdir()` per test so tests run safely in parallel (`cargo test`).

---

## Acceptance Criteria

- [ ] `cargo test --workspace` (including `crates/moldura-e2e/tests/*.rs`) passes reliably.
- [ ] `cargo fmt --check` and `cargo clippy --workspace --all-targets -- -D warnings` pass.
- [ ] `scripts/check-cross-compile.sh` is executable (`chmod +x`) and passes syntax check (`sh -n`).
- [ ] `docs/hardware-verification.md` covers boot time, power-cut resilience, touch, web upload, and dimming.

---

## Verification

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
