# Moldura — Implementation Issues & Architecture Plan

**Moldura** is a fast-booting, power-loss-safe, Rust-powered digital photo frame for the Raspberry Pi 4 (`aarch64`) with a connected touch display.

---

## Architecture Decisions

| Decision | Choice |
| --- | --- |
| **OS & Fast Boot (~2–4s)** | Custom Buildroot Linux (`BR2_EXTERNAL`), read-only SquashFS rootfs, read-only FAT32 `/boot`, `tmpfs` for `/tmp`, `/run`, `/var`, and a separate writable ext4 `/data` partition. `moldura-display` starts immediately after `/data` mounts; Wi-Fi, NTP, and `moldura-web` (`nice -n 10`) start asynchronously in parallel. |
| **Power-Loss Safety** | Safe to cut power at any instant (manual off switch). Read-only OS + filesystem-only photo storage (no database) + atomic writes (`tmp` → `fsync` → `rename` → `fsync` parent dir) + two-phase thumb-then-photo commit + `e2fsck -p` at boot + startup cleanup of `.tmp/` and orphan thumbnails. |
| **Process Split** | Two Rust binaries in a Cargo workspace: `moldura-display` (isolated DRM/KMS + OpenGL ES + `evdev` touch UI, plus desktop `winit`/`glutin` dev mode) and `moldura-web` (isolated Axum HTTP server + SIMD image processor + embedded web UI + pure-Rust mDNS responder), sharing `moldura-core`. |
| **Display & Framing** | Auto-detect resolution via DRM/KMS; fit photo inside screen preserving aspect ratio with black letterbox/pillarbox bars; smooth crossfade transitions; touch swipe physics; tap to open scrollable thumbnail gallery and tap any photo to jump back to slideshow; hardware backlight brightness (`/sys/class/backlight/*`) with software black-overlay fallback and night-time dimming schedule. |
| **Photos & Web UI** | Photos only (JPEG, PNG, WebP validated via magic bytes; videos strictly rejected); EXIF auto-rotation baked in; EXIF date-taken sorting; shrink-only resize to display resolution + `320×320` square center-cropped thumbnails; mobile-friendly web UI at `http://moldura.local` with batch upload, gallery, delete, and settings. |

---

## Shared Contracts (On-Disk & REST API)

All agents must adhere to these shared contracts so parallel work integrates cleanly.

### 1. Directory Layout
Configurable via environment variables:
- `MOLDURA_DATA_DIR` (default: `/data`)
- `MOLDURA_RUN_DIR` (default: `/run/moldura`)

Inside `MOLDURA_DATA_DIR`:
- `photos/<YYYYMMDDTHHMMSSZ>_<12-char-id>.jpg` — Source of truth. Baseline JPEG (quality 88), pre-rotated per EXIF, shrunk to fit display `W × H` (never upscaled).
- `thumbs/<YYYYMMDDTHHMMSSZ>_<12-char-id>.jpg` — Baseline JPEG (quality 80), square `320×320` center-cropped.
- `.tmp/` — Staging directory on the same filesystem as `photos/` and `thumbs/` so `rename()` is atomic.
- `config.json` — Persisted `AppConfig` JSON (`slideshow_interval_secs`, `sort_order`, `brightness_pct`, `night_dim: { enabled, start_hhmm, end_hhmm, brightness_pct }`).
- `display.json` — Persistent mirror of `/run/moldura/display.json` (updated only when resolution/rotation actually changes, to avoid unnecessary SD writes).

Inside `MOLDURA_RUN_DIR`:
- `display.json` — `{ "width": u32, "height": u32, "rotation_deg": u16 }` written on startup by `moldura-display`.
- `time-synced` — Empty marker file created by NTP/chrony init once wall-clock time is valid (since RPi4 has no battery-backed RTC).

### 2. Photo Filename & Sorting Convention
- Filename: `<YYYYMMDDTHHMMSSZ>_<12-char-id>.jpg` (e.g., `20250814T183045Z_a1b2c3d4e5f6.jpg`).
- Lexicographical filename order equals chronological order by `taken_at` UTC timestamp.
- `<12-char-id>` is a lowercase alphanumeric/hex identifier unique per photo (`PhotoId`).

### 3. REST API Contract (`moldura-web`)
- `GET /api/photos?order=desc|asc` → `200 OK` JSON array of `{ id, taken_at, width, height, url, thumb_url }`
- `POST /api/photos` → `200 OK` multipart upload (multiple files, optional `last_modified` hints); returns `{ uploaded: [...], errors: [{ filename, reason }] }`
- `DELETE /api/photos/:id` → `204 No Content` (or `404 Not Found`)
- `GET /photos/:id` and `GET /thumbs/:id` → `200 OK` `image/jpeg` with `Cache-Control: public, max-age=31536000, immutable`
- `GET /api/config` → `200 OK` `AppConfig` JSON
- `PUT /api/config` → `200 OK` updated `AppConfig` JSON (validated, atomically saved)
- `GET /api/status` → `200 OK` `{ display: DisplayInfo, photo_count, storage_total_bytes, storage_free_bytes, uptime_secs, hostname }`

---

## Dependency Graph

```mermaid
flowchart TD
    I001["001: Workspace & Core Contracts"]
    I008["008: Buildroot Base RPi4 Image"]

    I002["002: Atomic Storage & Watcher"]
    I003["003: Image Processing Pipeline"]
    I004["004: Touch Gesture Recognizer"]
    I005["005: Slideshow & Gallery State"]
    I006["006: Brightness & Dimming"]
    I007["007: Web Frontend UI"]

    I009["009: GLES Renderer & Texture Cache"]
    I010["010: Desktop Dev Backend"]
    I011["011: DRM/KMS & evdev Backend"]
    I012["012: Web Server API & mDNS"]

    I013["013: Display Binary Integration"]
    I014["014: Buildroot Moldura Package & Boot"]
    I015["015: E2E & Power-Loss Test Scaffold"]
    I016["016: Virtualized Visual, Screenshot & Recording Test Scaffold"]
    I017["017: QEMU aarch64 Full-OS Virtualization Test Scaffold"]

    I001 --> I002
    I001 --> I003
    I001 --> I004
    I001 --> I005
    I001 --> I006
    I001 --> I007
    I001 --> I009
    I001 --> I010
    I001 --> I011

    I005 --> I009
    I004 --> I010
    I009 --> I010
    I004 --> I011
    I009 --> I011

    I002 --> I012
    I003 --> I012
    I007 --> I012

    I002 --> I013
    I005 --> I013
    I006 --> I013
    I009 --> I013
    I010 --> I013
    I011 --> I013

    I008 --> I014
    I012 --> I014
    I013 --> I014

    I012 --> I015
    I013 --> I015

    I012 --> I016
    I013 --> I016

    I014 --> I017
```

---

## Issue Index

| ID | Issue | Wave | Area | Depends On | Blocks | Owned Paths |
| --- | --- | --- | --- | --- | --- | --- |
| 001 | [Workspace and Core Contracts](001-workspace-and-core-contracts.md) | 0 | Workspace / Core | — | 002–007, 009–011 | `Cargo.toml`, `crates/moldura-core/src/{lib,types,config,paths,error}.rs`, skeleton `crates/moldura-{web,display}/` |
| 008 | [Buildroot Base RPi4 Image](008-buildroot-base-rpi4-image.md) | 0 | Buildroot / OS | — | 014 | `buildroot/external.desc`, `buildroot/external.mk`, `buildroot/Config.in`, `buildroot/configs/`, `buildroot/board/` |
| 002 | [Atomic Storage and Watcher](002-atomic-storage-and-watcher.md) | 1 | Core | 001 | 012, 013 | `crates/moldura-core/src/{storage,watcher}.rs` |
| 003 | [Image Processing Pipeline](003-image-processing-pipeline.md) | 1 | Web | 001 | 012 | `crates/moldura-web/src/processor.rs` |
| 004 | [Touch Gesture Recognizer](004-touch-gesture-recognizer.md) | 1 | Display | 001 | 010, 011 | `crates/moldura-display/src/{input,gesture}.rs` |
| 005 | [Slideshow and Gallery State](005-slideshow-and-gallery-state.md) | 1 | Display | 001 | 009, 013 | `crates/moldura-display/src/{state,layout}.rs` |
| 006 | [Brightness and Dimming](006-brightness-and-dimming.md) | 1 | Display | 001 | 013 | `crates/moldura-display/src/brightness.rs` |
| 007 | [Web Frontend UI](007-web-frontend-ui.md) | 1 | Web UI | 001 | 012 | `web/{index.html,styles.css,app.js}` |
| 009 | [GLES Renderer and Texture Cache](009-gles-renderer-and-texture-cache.md) | 2 | Display | 001, 005 | 010, 011, 013 | `crates/moldura-display/src/renderer/`, `crates/moldura-display/src/backend/mod.rs` |
| 010 | [Desktop Dev Backend](010-desktop-dev-backend.md) | 2 | Display | 001, 004, 009 | 013 | `crates/moldura-display/src/backend/desktop.rs` |
| 011 | [DRM/KMS and evdev Backend](011-drm-kms-evdev-backend.md) | 2 | Display | 001, 004, 009 | 013 | `crates/moldura-display/src/backend/drm.rs` |
| 012 | [Web Server API and mDNS](012-web-server-api-and-mdns.md) | 2 | Web | 002, 003, 007 | 014, 015, 016 | `crates/moldura-web/src/{main,server,routes,mdns}.rs` |
| 013 | [Display Binary Integration](013-display-binary-integration.md) | 3 | Display | 002, 005, 006, 009, 010, 011 | 014, 015, 016 | `crates/moldura-display/src/{main,app}.rs` |
| 014 | [Buildroot Moldura Package and Boot](014-buildroot-moldura-package-and-boot.md) | 3 | Buildroot / OS | 008, 012, 013 | 017 | `buildroot/package/moldura/`, init scripts in `buildroot/board/`, `docs/flashing-and-setup.md` |
| 015 | [E2E & Power-Loss Test Scaffold](015-e2e-integration-and-powerloss-tests.md) | 3 | QA / Integration | 012, 013 | — | `tests/`, `scripts/check-cross-compile.sh`, `docs/hardware-verification.md` |
| 016 | [Virtualized Visual, Screenshot & Recording Test Scaffold](016-visual-testing-screenshots-and-recordings.md) | 3 | QA / Visual & Virtualized UI | 012, 013 | — | `tests/visual/`, `scripts/test-visual.sh`, `scripts/record-demo.sh` |
| 017 | [QEMU aarch64 Full-OS Virtualization Test Scaffold](017-qemu-aarch64-os-virtualization-tests.md) | 4 | Buildroot / QEMU Virtualization | 014 | — | `buildroot/configs/moldura_qemu_aarch64_defconfig`, `buildroot/board/moldura-qemu-aarch64/`, `scripts/test-qemu.sh` |

---

> [!NOTE]
> All agents must follow [../AGENTS.md](../AGENTS.md) for Git branching/commit hygiene, testing requirements (unit, integration, E2E, virtualized screenshots/recordings, QEMU), and code quality gates (`cargo fmt`, `cargo clippy`, `cargo test`).

---

## Parallel Execution Guide for Agents

1. **Wave 0 (Start immediately in parallel):**
   - Agent A takes `001` (Rust workspace + core types).
   - Agent B takes `008` (Buildroot RPi4 base OS image — completely independent of Rust code).
2. **Wave 1 (Up to 6 agents in parallel once `001` merges):**
   - `002` (Atomic storage & watcher), `003` (Image processor), `004` (Gesture recognizer), `005` (Slideshow & gallery state), `006` (Brightness & dimming), `007` (Web frontend UI).
   - Each issue owns disjoint files so there are no merge conflicts.
3. **Wave 2 (Parallel once Wave 1 dependencies complete):**
   - `009` starts as soon as `005` is done; `010` and `011` start in parallel as soon as `004` and `009` are done.
   - `012` starts as soon as `002`, `003`, and `007` are done.
4. **Wave 3 (Integration, packaging, E2E & visual validation):**
   - `013` integrates `moldura-display`.
   - `014` packages both binaries into Buildroot and wires boot scripts.
   - `015` runs full E2E, fault-injection, and cross-compile verification.
   - `016` runs virtualized `Xvfb` + Playwright visual tests, screenshots, and screen recordings.
5. **Wave 4 (Full-OS virtualization):**
   - `017` boots the Buildroot `aarch64` image in QEMU, captures framebuffer screenshots/recordings, and tests hard power-cuts.
