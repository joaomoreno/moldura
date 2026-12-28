# Moldura — Implementation Issues & Architecture Plan

**Moldura** is a fast-booting, power-loss-safe, Rust-powered digital photo frame for the Raspberry Pi 4 (`aarch64`) with a connected touch display.

---

## Architecture Decisions

| Decision | Choice |
| --- | --- |
| **OS & Fast Boot** | Custom Buildroot Linux (`BR2_EXTERNAL`, pinned LTS release), read-only SquashFS rootfs, `tmpfs` for `/tmp`, `/run`, `/var`, and a separate writable ext4 `/data`. Target: firmware stage (~1.5–2 s) **+ ≤ 2 s kernel-to-first-photo**. `moldura-display` starts as soon as `/data` is mounted. Network (Ethernet + Wi-Fi), NTP, and `moldura-web` (`nice -n 10`) start asynchronously. |
| **Partition Layout (frozen at first release)** | 6-partition GPT: `MOLDURA_CFG` (user-editable FAT: `autoboot.txt`, `wifi.conf`, `moldura.conf`), `BOOT_A`/`BOOT_B` (firmware, kernel, DTBs, `config.txt`, `cmdline.txt` with the slot's own `root=PARTUUID`, user overrides in `usercfg.txt` carried over by OTA), `ROOTFS_A`/`ROOTFS_B`, `MOLDURA_DATA`. The A/B slots enable safe **OTA updates over Wi-Fi/Ethernet** through RPi `tryboot` (signed bundles, resumable download, automatic rollback) without reflashing, which would erase photos. See [008](008-buildroot-base-rpi4-image.md) and [019](019-ota-updates-ab-tryboot.md). |
| **Power-Loss Safety** | Safe to cut power at any instant. Read-only OS, filesystem-only photo storage (no database), and atomic writes (`tmp` → `fsync` → `rename` → `fsync` parent dir). Two-phase thumb-then-photo commit. **Single writer** (`moldura-web` holds a `flock`). An `e2fsck` policy that never auto-formats. Online, re-runnable first-boot grow. Startup cleanup of `.tmp/` and orphan thumbs. |
| **Reliability** | Hardware watchdog (`bcm2835_wdt`) and `panic=5`. Display liveness heartbeat with supervisor respawn. OOM priorities that protect the display. Disk-headroom checks. Waits for a display and handles hotplug instead of crash-looping. An on-screen status overlay for network and storage errors. |
| **Process Split & Privileges** | Two Rust binaries in one Cargo workspace (lib + bin crates), sharing `moldura-core`. `moldura-display`: DRM/KMS + GLES + `evdev`, plus a desktop `winit`/`glutin` dev mode. `moldura-web`: Axum + SIMD image processor + embedded web UI + `mdns-sd`. **Both run as unprivileged users**, and `moldura-web` binds port 80 via `ip_unprivileged_port_start`. |
| **Display & Framing** | Auto-detected resolution and optional rotation. Aspect-fit with black letterbox bars. Crossfade, swipe physics, and a tap-to-open thumbnail gallery. Hardware backlight with a software-overlay fallback. Night dimming **in the user's configured timezone**; 0% = DPMS screen off, and tap wakes it for 60 s. The shuffle deck is stable across reloads. |
| **Photos & Web UI** | JPEG/PNG/WebP only (magic bytes). Videos rejected; HEIC rejected with a helpful message. EXIF orientation baked in. EXIF capture time is timezone-correct, with clock-unsynced fallbacks. ICC → sRGB. Alpha flattened. Memory-bounded (≤ 50 MP, DCT-scaled decode, streamed uploads). Content-hash IDs dedup re-uploads. Shrink-only resize plus `320×320` thumbs. Mobile-first UI at `http://<hostname>.local` **or the IP shown on screen**. |
| **Security** | Optional PIN (`ADMIN_PIN` in `moldura.conf`), a Host allow-list (DNS rebinding), Origin checks (CSRF), CSP, brute-force throttling, and a fuzzed decoder. Plain HTTP on the LAN is a documented limitation. |
| **Onboarding** | Ethernet works out of the box. Wi-Fi comes from `wifi.conf` on the SD card, **or** from the setup hotspot (SSID/password/QR on screen) with a captive setup page. |

---

## Shared Contracts (On-Disk, Run-Dir, Boot Config & REST API)

All agents must follow these contracts so parallel work integrates cleanly.

### 1. Directory Layout
Configurable via `MOLDURA_DATA_DIR` (default `/data`) and `MOLDURA_RUN_DIR` (default `/run/moldura`).

Inside `MOLDURA_DATA_DIR`. **Single writer: `moldura-web`**, except `display.json`, which `moldura-display` writes:
- `photos/<YYYYMMDDTHHMMSSZ>_<id>.jpg`: the source of truth. Baseline JPEG (q88), sRGB, pre-rotated, shrunk to fit the display (never upscaled), no metadata.
- `thumbs/<YYYYMMDDTHHMMSSZ>_<id>.jpg`: baseline JPEG (q80), `320×320` center-crop.
- `.tmp/`: staging on the same filesystem (atomic `rename`). Only `moldura-web` writes here or cleans it.
- `.writer.lock`: `flock` held by `moldura-web` for its lifetime.
- `config.json`: `AppConfig` (`slideshow_interval_secs`, `sort_order`, `brightness_pct`, `night_dim { enabled, start_hhmm, end_hhmm, brightness_pct }`, `timezone`, `updates { auto_check, auto_install }`). Every field is `serde(default)` and unknown fields are ignored, so old and new versions stay compatible.
- `display.json`: persistent mirror of the run-dir file. Written only when it changes, staged as `.display.json.tmp` in the same dir.
- `wifi.conf`: Wi-Fi credentials from the web setup flow (`020`), supporting multiple `SSID=`/`PSK=` entries in priority order. Merged with `/boot/wifi.conf`, which takes precedence for matching SSIDs, priority, and `COUNTRY`.
- `.session-key`: HMAC key for PIN sessions (`021`).
- `update/`: OTA spool (`downloaded/`, `pending/`) and `status.json` (`019`). In-progress downloads resume from `.tmp/update-<version>.mup.part`.
- `.clock`: root-owned marker whose mtime is the last known wall-clock time (no RTC); restored at boot and refreshed on NTP sync (if stale by ≥ 24 h), at most daily by `S10data-mount`, and on clean shutdown (`022`).

Inside `MOLDURA_RUN_DIR` (tmpfs):
- `display.json`: `{ "width": u32, "height": u32, "rotation_deg": u16 }`, written by `moldura-display`.
- `display.heartbeat`: touched at least every 5 s by `moldura-display`. The supervisor respawns the display if it is older than 30 s.
- `time-synced`: empty marker touched once NTP has synced (the RPi4 has no RTC).
- `undervoltage`: empty marker created by `S16power-monitor` once the firmware reports under-voltage; sticky until reboot (`022`).
- `network.json`: `NetworkStatus` (`state`, `interface`, `ssid`, `ip`, `hostname`, `ap`), written by `network-up`/`ap-fallback`.
- `data-status`: `ok` | `readonly` | `failed`, written by `S10data-mount`.
- `wifi-scan.json`: cached scan results (`020`).

### 2. Boot Config (`/boot` = `MOLDURA_CFG` FAT partition, mounted read-only)
- `wifi.conf`: `COUNTRY=` plus one or more `SSID=`/`PSK=` entries in priority order (CRLF and BOM tolerated).
- `moldura.conf`: whitelisted `KEY=VALUE` lines, parsed and never sourced: `HOSTNAME` (default `moldura`), `ROTATION` (`0|90|180|270`), `ADMIN_PIN` (optional), `UPDATE_URL` (optional OTA feed override), `MAX_RESOLUTION` (`WIDTHxHEIGHT` | `native`, default `1920x1200` by pixel count; exported as `MOLDURA_MAX_RESOLUTION` to `moldura-display`, `022`).
- `autoboot.txt`: `[all] tryboot_a_b=1 boot_partition=<committed 2|3>` + `[tryboot] boot_partition=<trial 2|3>`. Written only by `moldura-update` (arm trial) and `S90moldura-commit` (commit), by remounting `/boot` rw in place (`019`, `022`).
- `authorized_keys`: root's SSH keys, developer images only (`MOLDURA_DEV=1`, `022`).
- `FORMAT_DATA`: opt-in marker that reformats `/data` **only** if it is unrecoverable (`data-status = failed`).

### 3. Photo Filename, ID & Sorting
- Filename: `<YYYYMMDDTHHMMSSZ>_<id>.jpg`. Lexicographic order = chronological order by UTC `taken_at`.
- `<id>` = `PhotoId` = the **first 12 hex chars of the SHA-256 of the original uploaded bytes**. Re-uploading the same file is a no-op (`duplicate: true`).
- Width and height come from the JPEG header, cached in `PhotoIndex` (`002`), and are not part of the filename.
- Storage sorts asc/desc only. **`Shuffle` is implemented in `moldura-display`** (`005`).

### 4. REST API Contract (`moldura-web`)
- `GET /api/photos?order=desc|asc` → `200` `[{ id, taken_at, width, height, url, thumb_url }]`
- `POST /api/photos`: multipart `files[]` with optional `last_modified[]` and `client_now`, one or more files per request. Returns `200 { uploaded: [{ id, taken_at, width, height, url, thumb_url, duplicate }], errors: [{ filename, reason }] }`. Possible reasons include unsupported format, HEIC hint, too large, and `storage full`.
- `DELETE /api/photos/:id` → `204` / `404`
- `GET /photos/:id`, `GET /thumbs/:id` → `200 image/jpeg`, `Cache-Control: public, max-age=31536000, immutable`
- `GET /api/config` → `200 AppConfig`. `PUT /api/config` → `200 AppConfig`. Numeric values are clamped; malformed `HH:MM`, an unknown timezone, or bad types return `400 { error }`.
- `GET /api/status` → `200 { display, display_known, photo_count, storage_total_bytes, storage_free_bytes, uptime_secs, hostname, network, data_status, time_synced, undervoltage_detected, version }`
- `GET /api/session` → `{ pin_required, authenticated }`. `POST /api/session { pin }` → `204` + cookie / `401` / `429`. `DELETE /api/session` (`021`).
- `GET /api/export.zip`: streamed store-only ZIP of all photos (`021`).
- `GET /api/wifi` (effective status, `connected_ssid`, `country`, and priority-ordered `networks[]`), `GET /api/wifi/scan`, `PUT /api/wifi` (single or multi-network replace), `POST /api/wifi/networks` (add/update), `DELETE /api/wifi/networks?ssid=…`, `PUT /api/wifi/networks/order { ssids }`, `PUT /api/wifi/country { country }` (`020`).
- `GET /api/update` (state, available version, progress), `POST /api/update/check`, `POST /api/update/install`, `POST /api/update` (manual signed-bundle upload) (`019`). The frame polls `<UPDATE_URL>/<board>/latest.json` (ed25519-signed) over HTTPS once time is synced.
- With `ADMIN_PIN` set, everything except static assets and `/api/session` requires a session (`401` otherwise). Always: a foreign `Host` → `421`; a cross-origin state-changing request → `403`.

---

## Dependency Graph

```mermaid
flowchart TD
    I001["001: Workspace & Core Contracts"]
    I008["008: Buildroot Base RPi4 Image"]

    I002["002: Atomic Storage, Index & Watcher"]
    I003["003: Image Processing Pipeline"]
    I004["004: Touch Gesture Recognizer"]
    I005["005: Slideshow & Gallery State"]
    I006["006: Brightness & Dimming"]
    I007["007: Web Frontend UI"]
    I018["018: CI, Toolchain & Build Tooling"]

    I009["009: GLES Renderer & Texture Cache"]
    I010["010: Desktop Dev Backend"]
    I011["011: DRM/KMS & evdev Backend"]
    I012["012: Web Server API & mDNS"]

    I013["013: Display Binary Integration"]
    I014["014: Buildroot Moldura Package & Boot"]
    I015["015: E2E & Power-Loss Tests"]
    I016["016: Visual, Screenshot & Recording Tests"]
    I020["020: Wi-Fi Onboarding Hotspot"]
    I021["021: Web Security & Export"]

    I017["017: QEMU aarch64 Full-OS Tests"]
    I019["019: OTA Updates over Wi-Fi (tryboot A/B)"]

    I022["022: Real-Hardware Bring-Up Fixes"]

    I001 --> I002
    I001 --> I003
    I001 --> I004
    I001 --> I005
    I001 --> I006
    I001 --> I007
    I001 --> I018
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
    I018 --> I014

    I012 --> I015
    I013 --> I015
    I012 --> I016
    I013 --> I016

    I008 --> I020
    I012 --> I020
    I012 --> I021

    I014 --> I017

    I008 --> I019
    I012 --> I019
    I014 --> I019
    I018 --> I019

    I019 --> I022
    I020 --> I022
    I013 --> I022
```

---

## Issue Index

| ID | Issue | Wave | Area | Depends on | Blocks | Owned paths (summary) |
| --- | --- | --- | --- | --- | --- | --- |
| 001 | [Workspace and Core Contracts](001-workspace-and-core-contracts.md) | 0 | Workspace / Core | — | 002–007, 009–011, 018 | `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, crate manifests, all `lib.rs`/`main.rs`, `moldura-core/src/{types,config,paths,error,status}.rs`, **all module stubs** |
| 008 | [Buildroot Base RPi4 Image](008-buildroot-base-rpi4-image.md) | 0 | Buildroot / OS | — | 014, 019, 020 | `buildroot/{external.desc,external.mk,Config.in}`, `buildroot/configs/moldura_rpi4_defconfig`, `buildroot/board/moldura-rpi4/` (except files owned by 014/020) |
| 002 | [Atomic Storage, Index and Watcher](002-atomic-storage-and-watcher.md) | 1 | Core | 001 | 012, 013 | `crates/moldura-core/src/{storage,index,watcher}.rs` |
| 003 | [Image Processing Pipeline](003-image-processing-pipeline.md) | 1 | Web | 001 | 012 | `crates/moldura-web/src/processor.rs` |
| 004 | [Touch Gesture Recognizer](004-touch-gesture-recognizer.md) | 1 | Display | 001 | 010, 011 | `crates/moldura-display/src/{input,gesture}.rs` |
| 005 | [Slideshow and Gallery State](005-slideshow-and-gallery-state.md) | 1 | Display | 001 | 009, 013 | `crates/moldura-display/src/{state,layout,shuffle}.rs` |
| 006 | [Brightness and Dimming](006-brightness-and-dimming.md) | 1 | Display | 001 | 013 | `crates/moldura-display/src/brightness.rs` |
| 007 | [Web Frontend UI](007-web-frontend-ui.md) | 1 | Web UI | 001 | 012 | `web/` (all UI, incl. PIN/export/Wi-Fi/update screens) |
| 018 | [CI, Toolchain and Build Tooling](018-ci-toolchain-and-build-tooling.md) | 1 | Infra / CI | 001 | 014, 019 | `.github/workflows/`, `scripts/{buildroot.version,fetch-buildroot.sh,build-image.sh,dev.sh,lint-shell.sh}`, `README.md` |
| 009 | [GLES Renderer and Texture Cache](009-gles-renderer-and-texture-cache.md) | 2 | Display | 001, 005 | 010, 011, 013 | `crates/moldura-display/src/renderer/`, `crates/moldura-display/src/backend/mod.rs` |
| 010 | [Desktop Dev Backend](010-desktop-dev-backend.md) | 2 | Display | 001, 004, 009 | 013 | `crates/moldura-display/src/backend/desktop.rs` |
| 011 | [DRM/KMS and evdev Backend](011-drm-kms-evdev-backend.md) | 2 | Display | 001, 004, 009 | 013 | `crates/moldura-display/src/backend/drm.rs` |
| 012 | [Web Server API and mDNS](012-web-server-api-and-mdns.md) | 2 | Web | 002, 003, 007 | 014, 015, 016, 019, 020, 021 | `crates/moldura-web/src/{main,server,routes,mdns}.rs` |
| 013 | [Display Binary Integration](013-display-binary-integration.md) | 3 | Display | 002, 005, 006, 009, 010, 011 | 014, 015, 016 | `crates/moldura-display/src/{main,app}.rs` |
| 014 | [Buildroot Moldura Package and Boot](014-buildroot-moldura-package-and-boot.md) | 3 | Buildroot / OS | 008, 012, 013, 018 | 017, 019 | `buildroot/package/moldura/`, `init.d/{S15watchdog,S20moldura-display,S40moldura-network-web}`, `docs/flashing-and-setup.md` |
| 015 | [E2E & Power-Loss Tests](015-e2e-integration-and-powerloss-tests.md) | 3 | QA / Integration | 012, 013 | — | `crates/moldura-e2e/`, `scripts/check-cross-compile.sh`, `docs/hardware-verification.md` |
| 016 | [Visual, Screenshot & Recording Tests](016-visual-testing-screenshots-and-recordings.md) | 3 | QA / Visual | 012, 013 (021 optional) | — | `tests/visual/`, `scripts/test-visual.sh`, `scripts/record-demo.sh` |
| 020 | [Wi-Fi Onboarding Hotspot](020-wifi-onboarding-setup-hotspot.md) | 3 | OS + Web | 008, 012 | — | `rootfs_overlay/usr/libexec/moldura/ap-fallback`, `rootfs_overlay/etc/moldura/ap/`, `crates/moldura-web/src/setup.rs` |
| 021 | [Web Security & Export](021-web-security-and-export.md) | 3 | Web | 012 | — | `crates/moldura-web/src/{auth,export}.rs`, `fuzz/`, `docs/security.md` |
| 017 | [QEMU aarch64 Full-OS Tests](017-qemu-aarch64-os-virtualization-tests.md) | 4 | Buildroot / QEMU | 014 | — | `buildroot/configs/moldura_qemu_aarch64_defconfig`, `buildroot/board/moldura-qemu-aarch64/`, `scripts/test-qemu.sh` |
| 019 | [OTA Updates over Wi-Fi (tryboot A/B)](019-ota-updates-ab-tryboot.md) | 4 | OS + Web | 008, 012, 014, 018 | — | `crates/moldura-web/src/{update,update_client}.rs`, `moldura-update`, `init.d/{S30moldura-updater,S90moldura-commit}`, `scripts/make-update-bundle.sh`, `docs/updating.md` |
| 022 | [Real-Hardware Bring-Up Fixes](022-real-hardware-bringup.md) | 5 | OS + Display + Web | 008, 011, 012, 013, 014, 019, 020 | — | cross-cutting (see issue) |

> [!NOTE]
> **Shared append-only files:** `Cargo.toml`/`Cargo.lock` (dependency lines) and `buildroot/configs/moldura_rpi4_defconfig` (`014` adds `BR2_PACKAGE_MOLDURA=y`; `020` adds `hostapd`/`dnsmasq`). Every other path has exactly one owner. All agents must follow [../AGENTS.md](../AGENTS.md) for branching, **commit-and-push-often**, testing, and the quality-gate matrix.

---

## Parallel Execution Guide for Agents

1. **Wave 0 (start immediately, in parallel):**
   - `001` (Rust workspace, core types, **all module stubs**). Pick the toolchain to match the latest Buildroot LTS `host-rust`; `018` confirms it.
   - `008` (Buildroot RPi4 base OS image, independent of the Rust code).
2. **Wave 1 (up to 7 agents in parallel once `001` merges):**
   - `002`, `003`, `004`, `005`, `006`, `007`, `018`. The stubs mean each one edits only its own files.
3. **Wave 2:**
   - `009` once `005` is done. `010` and `011` once `004` and `009` are done.
   - `012` once `002`, `003`, and `007` are done.
4. **Wave 3 (integration, packaging, hardening, tests):**
   - `013` integrates `moldura-display`. `014` packages and supervises both binaries.
   - `020` (Wi-Fi onboarding) and `021` (security + export) once `012` lands.
   - `015` (E2E + power loss) and `016` (visual) once `012` and `013` land.
5. **Wave 4 (full-OS):**
   - `017` boots the image in QEMU with power-cut, corruption, and hang injection.
   - `019` ships OTA updates on the A/B slots reserved by `008`.
6. **Wave 5 (real hardware):**
   - `022` fixes what QEMU cannot catch: kernel config (DRM_VC4), Wi-Fi firmware, tryboot reboot/slots, display/backlight, clock, power.
