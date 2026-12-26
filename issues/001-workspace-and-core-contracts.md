# 001: Workspace and Core Contracts

- **ID:** 001
- **Wave:** 0
- **Area:** Workspace / Core
- **Depends on:** None
- **Blocks:** 002, 003, 004, 005, 006, 007, 009, 010, 011
- **Owned paths:**
  - `Cargo.toml`
  - `.gitignore` (add `target/`, `test-artifacts/`)
  - `rustfmt.toml` (optional)
  - `crates/moldura-core/Cargo.toml`
  - `crates/moldura-core/src/{lib.rs,types.rs,config.rs,paths.rs,error.rs}`
  - `crates/moldura-web/Cargo.toml`
  - `crates/moldura-web/src/main.rs` (skeleton)
  - `crates/moldura-display/Cargo.toml`
  - `crates/moldura-display/src/main.rs` (skeleton)

---

## Goal

Set up the Rust Cargo workspace and define all shared domain types, path conventions, configuration schemas, and error types in `moldura-core` so Wave 1 agents can build storage, image processing, state machines, and UIs in parallel against stable contracts.

---

## Context & Interface Contracts

### Workspace Layout
- `crates/moldura-core`: library crate shared by both binaries.
- `crates/moldura-web`: binary crate (`moldura-web`).
- `crates/moldura-display`: binary crate (`moldura-display`) with feature flags:
  - `desktop-backend` (for local windowed testing)
  - `drm-backend` (for Raspberry Pi 4 DRM/KMS + GBM/EGL + evdev)

### Core Types (`crates/moldura-core/src/types.rs`)
- `PhotoId(String)` — validated 12-char lowercase alphanumeric/hex identifier; filename stem is `<YYYYMMDDTHHMMSSZ>_<id>`.
- `PhotoMeta`:
  - `id: PhotoId`
  - `filename: String` (`<YYYYMMDDTHHMMSSZ>_<id>.jpg`)
  - `taken_at: DateTime<Utc>` (or ISO-8601 UTC string + sortable timestamp)
  - `width: u32`
  - `height: u32`
- `DisplayInfo`:
  - `width: u32`
  - `height: u32`
  - `rotation_deg: u16` (0, 90, 180, 270)
- `SortOrder` enum: `NewestFirst` (`desc`), `OldestFirst` (`asc`), `Shuffle`.
- `NightDimSchedule`:
  - `enabled: bool`
  - `start_hhmm: String` (e.g. `"22:00"`)
  - `end_hhmm: String` (e.g. `"07:00"`)
  - `brightness_pct: u8` (0..=100)
- `AppConfig`:
  - `slideshow_interval_secs: u64` (default `10`, clamped e.g. `3..=3600`)
  - `sort_order: SortOrder` (default `NewestFirst`)
  - `brightness_pct: u8` (default `100`, `5..=100`)
  - `night_dim: NightDimSchedule` (default disabled, `22:00`–`07:00`, `15%`)

### Paths (`crates/moldura-core/src/paths.rs`)
`MolduraPaths::from_env()` reading:
- `MOLDURA_DATA_DIR` (default `/data`)
- `MOLDURA_RUN_DIR` (default `/run/moldura`)
Providing helpers:
- `photos_dir()` -> `<data>/photos`
- `thumbs_dir()` -> `<data>/thumbs`
- `tmp_dir()` -> `<data>/.tmp`
- `config_file()` -> `<data>/config.json`
- `display_run_file()` -> `<run>/display.json`
- `display_data_file()` -> `<data>/display.json`
- `time_synced_marker()` -> `<run>/time-synced`
- `photo_path(filename)` / `thumb_path(filename)`

---

## Requirements

1. Create root `Cargo.toml` with `resolver = "2"` and workspace members `crates/moldura-core`, `crates/moldura-web`, `crates/moldura-display`.
2. Define `[workspace.dependencies]` for shared crates (`serde`, `serde_json`, `chrono`, `thiserror`, `tracing`, `tokio`, etc.).
3. Implement `types.rs`, `config.rs` (with `Default`, `Serialize`, `Deserialize`, validation/clamping), `paths.rs`, and `error.rs` in `moldura-core`.
4. Add helper functions for formatting and parsing `<YYYYMMDDTHHMMSSZ>_<id>.jpg` filenames so `002`, `003`, and `012` share one canonical implementation.
5. Provide minimal compiling `main.rs` skeletons for `moldura-web` and `moldura-display` (with `desktop-backend` and `drm-backend` features declared in `crates/moldura-display/Cargo.toml`).
6. Update `.gitignore` to ignore `target/` and `test-artifacts/` (so screenshots, recordings, and temporary VM images are never committed).

---

## Implementation Notes & Pitfalls

- Keep `moldura-core` free of GUI/EGL/Axum dependencies so both binaries compile quickly and `moldura-core` stays lean.
- Validate `PhotoId` strictly (no `/`, `..`, or whitespace) to prevent path traversal when `moldura-web` serves `/photos/:id` or deletes `:id`.
- Ensure `AppConfig::validate()` clamps out-of-range values gracefully and validates `HH:MM` strings.

---

## Acceptance Criteria

- [ ] `cargo check --workspace` succeeds cleanly.
- [ ] `cargo test -p moldura-core` passes unit tests for config defaults/validation, path resolution, and photo filename parsing/formatting.
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` passes with zero warnings.
- [ ] `cargo fmt --check` passes.

---

## Verification

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p moldura-core
```
