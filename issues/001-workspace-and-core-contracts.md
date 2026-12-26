# 001: Workspace and Core Contracts

- **ID:** 001
- **Wave:** 0
- **Area:** Workspace / Core
- **Depends on:** None
- **Blocks:** 002, 003, 004, 005, 006, 007, 009, 010, 011, 018
- **Owned paths:**
  - `Cargo.toml`, `Cargo.lock` (committed)
  - `rust-toolchain.toml`
  - `.gitignore` (add `target/`, `test-artifacts/`)
  - `rustfmt.toml` (optional)
  - `crates/moldura-core/Cargo.toml`
  - `crates/moldura-core/src/{lib.rs,types.rs,config.rs,paths.rs,error.rs,status.rs}`
  - `crates/moldura-web/Cargo.toml`
  - `crates/moldura-web/src/{lib.rs,main.rs}`
  - `crates/moldura-display/Cargo.toml`
  - `crates/moldura-display/src/{lib.rs,main.rs}`
  - **Stub files** for every module owned by later issues (see "Module Skeleton" below). The owning issue replaces the stub body.

---

## Goal

Set up the Rust Cargo workspace and define all shared domain types, path conventions, configuration schemas, status types, and error types in `moldura-core`. Also pre-create **every module file** (as a compiling stub) so Wave 1+ agents only touch their own files, with no `mod` lines or other shared edits needed.

---

## Context & Interface Contracts

### Workspace Layout
- `crates/moldura-core`: library crate shared by both binaries.
- `crates/moldura-web`: **library + binary** crate. `src/lib.rs` holds all logic (including `build_router`). `src/main.rs` is a thin wrapper, so integration tests (`015`) can `use moldura_web::...`.
- `crates/moldura-display`: **library + binary** crate. `src/lib.rs` exposes `AppState`, `GestureRecognizer`, the brightness and layout logic, etc. `src/main.rs` is a thin wrapper. Feature flags:
  - `desktop-backend` (`winit` + `glutin`, for local windowed testing). **Default feature.**
  - `drm-backend` (Raspberry Pi 4 DRM/KMS + GBM/EGL + evdev). Production builds use `--no-default-features --features drm-backend`.
  - With `--no-default-features` (no backend), the lib still compiles and all pure-logic tests run on any OS. The binary prints a clear error at startup if no backend is compiled in.
- `crates/moldura-e2e`: test-only crate (`publish = false`, empty `src/lib.rs`). Its `tests/` dir is owned by `015`. Root-level `tests/` is **not** used, because a virtual workspace manifest never compiles it.

### Module Skeleton (created by 001 as stubs)
Each stub holds the public type and function signatures from the owning issue's contract, with `todo!()` bodies, so contracts are compiler-checked from day one.

| Crate | Module files (owner issue) |
| --- | --- |
| `moldura-core` | `storage.rs` (002), `watcher.rs` (002), `index.rs` (002) |
| `moldura-web` | `processor.rs` (003), `server.rs`/`routes.rs`/`mdns.rs` (012), `auth.rs`/`export.rs` (021), `update.rs`/`update_client.rs` (019), `setup.rs` (020) |
| `moldura-display` | `input.rs`/`gesture.rs` (004), `state.rs`/`layout.rs`/`shuffle.rs` (005), `brightness.rs` (006), `backend/mod.rs` (009), `backend/desktop.rs` (010), `backend/drm.rs` (011), `renderer/{mod,shaders,textures,empty_state,font,status_overlay}.rs` (009), `app.rs` (013) |

`lib.rs` files declare **all** modules (`pub mod ...;`, backend modules behind `#[cfg(feature = ...)]`). No later issue edits `lib.rs`.

### Core Types (`crates/moldura-core/src/types.rs`)
- `PhotoId(String)`: validated 12-char lowercase hex identifier. It is **derived from content**: the first 12 hex chars of the SHA-256 of the *original uploaded bytes*. Re-uploading the same file gives the same ID, which enables dedup.
- `PhotoMeta`:
  - `id: PhotoId`
  - `filename: String` (`<YYYYMMDDTHHMMSSZ>_<id>.jpg`)
  - `taken_at: DateTime<Utc>`
  - `width: u32`, `height: u32` (read from the stored JPEG's SOF header, not the filename. See `002`.)
- `DisplayInfo`: `width: u32`, `height: u32`, `rotation_deg: u16` (0, 90, 180, 270).
- `SortOrder` enum: `NewestFirst` (`desc`), `OldestFirst` (`asc`), `Shuffle`. **Storage only sorts asc/desc.** `Shuffle` is implemented purely in `moldura-display` (`005`). The REST API only accepts `order=asc|desc`.
- `NightDimSchedule`: `enabled: bool`, `start_hhmm: String` (`"22:00"`), `end_hhmm: String` (`"07:00"`), `brightness_pct: u8` (`0..=100`; `0` = screen off via DPMS, see `006`/`011`).
- `AppConfig`:
  - `slideshow_interval_secs: u64` (default `10`, clamped `3..=3600`)
  - `sort_order: SortOrder` (default `NewestFirst`)
  - `brightness_pct: u8` (default `100`, clamped `5..=100`)
  - `night_dim: NightDimSchedule` (default disabled, `22:00`–`07:00`, `15%`)
  - `timezone: String`: IANA zone name (default `"UTC"`). The web UI pre-fills it from the browser. Night dimming and EXIF time interpretation depend on it.
  - `updates: UpdateSettings { auto_check: bool /* default true */, auto_install: bool /* default false */ }`: over-the-air updates over Wi-Fi/Ethernet (`019`).

### Status Types (`crates/moldura-core/src/status.rs`)
Written by OS scripts into `MOLDURA_RUN_DIR` and read by `moldura-display` (status overlay) and `moldura-web` (`/api/status`):
- `NetworkStatus` (`<run>/network.json`): `{ state: "unconfigured" | "connecting" | "connected" | "failed" | "setup_ap", interface: Option<String>, ssid: Option<String>, ip: Option<String>, hostname: String, ap: Option<{ ssid: String, password: String }> }` (`ap` is set only in `setup_ap`, see `020`)
- `DataStatus` (`<run>/data-status`, one word): `ok` | `readonly` | `failed`.
- Both have tolerant parsers: a missing or corrupt file reads as `unknown` (and is never a panic).

### Config Semantics (`crates/moldura-core/src/config.rs`)
- **Forward and backward compatible:** every field is `#[serde(default)]` and unknown fields are ignored (no `deny_unknown_fields`). Older and newer versions can then read each other's `config.json`, which A/B update rollback needs (`019`). Status JSON types follow the same rule.
- `AppConfig::validate(self) -> Result<AppConfig, ConfigError>`:
  - **Clamps** out-of-range numeric values silently.
  - **Rejects** (`ConfigError`, which maps to HTTP `400`) malformed `HH:MM` strings, unknown `timezone` names, and wrong JSON types.
- `AppConfig::local_now(&self, now_utc: DateTime<Utc>) -> NaiveDateTime`: resolves `timezone` via `chrono-tz` (embedded tz database, so no tzdata is needed in the rootfs).

### Paths (`crates/moldura-core/src/paths.rs`)
`MolduraPaths::from_env()` reads `MOLDURA_DATA_DIR` (default `/data`) and `MOLDURA_RUN_DIR` (default `/run/moldura`). It provides:
- `photos_dir()`, `thumbs_dir()`, `tmp_dir()` (`<data>/.tmp`), `config_file()`
- `display_run_file()` (`<run>/display.json`), `display_data_file()` (`<data>/display.json`)
- `time_synced_marker()` (`<run>/time-synced`), `network_status_file()` (`<run>/network.json`), `data_status_file()` (`<run>/data-status`), `display_heartbeat_file()` (`<run>/display.heartbeat`)
- `writer_lock_file()` (`<data>/.writer.lock`, see `002`)
- `photo_path(filename)` / `thumb_path(filename)`

---

## Requirements

1. Root `Cargo.toml`: `resolver = "2"`; members `crates/moldura-core`, `crates/moldura-web`, `crates/moldura-display`, `crates/moldura-e2e`; `[workspace.package] rust-version = "<MSRV>"`.
2. **Declare all anticipated dependencies up front** in `[workspace.dependencies]` and in each crate's `Cargo.toml` (feature-gated where relevant). This avoids parallel edits to `Cargo.toml`. Anticipated dependencies:
   - Core: `serde`, `serde_json`, `chrono`, `chrono-tz`, `thiserror`, `anyhow`, `tracing`, `tracing-subscriber`, `notify`, `sha2`, `rustix` (statvfs/flock).
   - Web: `tokio`, `axum`, `tower`, `tower-http`, `rust-embed`, `mdns-sd`, `image`, `fast_image_resize`, `kamadak-exif`, `jpeg-decoder`/`zune-jpeg`, `moxcms` or `qcms`, `async_zip` or `zip`, `hmac`, `ed25519-dalek`, `tar`, `reqwest` (`rustls-tls`, no default features), `webpki-roots`.
   - Display: `glow`, `lru`, `zune-jpeg`, `rand`, `qrcodegen`; `winit`/`glutin`/`glutin-winit`/`raw-window-handle` (desktop); `drm`/`gbm`/`khronos-egl`/`evdev` (drm).
   - Dev: `tempfile`.
3. **`rust-toolchain.toml` pins a channel no newer than the `host-rust` version shipped by the pinned Buildroot release (`018`).** Set `rust-version` (MSRV) to match, so dependency upgrades that need a newer compiler fail in CI instead of in the Buildroot build.
4. Implement `types.rs`, `config.rs`, `status.rs`, `paths.rs`, and `error.rs` with `Default`, `Serialize`, and `Deserialize`, plus validation.
5. Add the canonical helpers for formatting and parsing `<YYYYMMDDTHHMMSSZ>_<id>.jpg`, and `PhotoId::from_content(&[u8])`.
6. Create all module stubs (see table) and thin `main.rs` wrappers.
7. Update `.gitignore` to include `target/` and `test-artifacts/`.

---

## Implementation Notes & Pitfalls

- Keep `moldura-core` free of GUI, EGL, and Axum dependencies.
- Validate `PhotoId` strictly (exactly 12 `[0-9a-f]`) to prevent path traversal.
- The `drm-backend` dependencies (`gbm`) link against `libgbm`/`libdrm`. `cargo check`/`clippy` work without them, but building or testing `drm-backend` needs the dev packages. Document this in the crate README section of `018`.

---

## Acceptance Criteria

- [ ] `cargo check --workspace` succeeds; `cargo check -p moldura-display --no-default-features` and `--no-default-features --features drm-backend` succeed.
- [ ] `cargo test -p moldura-core` passes unit tests for config defaults, clamping vs rejection, timezone resolution, path resolution, `PhotoId::from_content`, and filename parsing/formatting.
- [ ] Every module listed above exists as a compiling stub declared in its crate's `lib.rs`.
- [ ] `rust-toolchain.toml` and `Cargo.lock` are committed.
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --check` pass.

---

## Verification

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p moldura-display --no-default-features --all-targets -- -D warnings
cargo clippy -p moldura-display --no-default-features --features drm-backend -- -D warnings
cargo test -p moldura-core
```
