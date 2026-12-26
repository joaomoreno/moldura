# 014: Buildroot Moldura Package, Init Supervision, and Docs

- **ID:** 014
- **Wave:** 3
- **Area:** Buildroot / OS
- **Depends on:** 008, 012, 013, 018 (pinned Buildroot / Rust toolchain)
- **Blocks:** 017, 019
- **Owned paths:**
  - `buildroot/package/moldura/Config.in`
  - `buildroot/package/moldura/moldura.mk`
  - `buildroot/Config.in` (one line: source `package/moldura/Config.in`)
  - `buildroot/configs/moldura_rpi4_defconfig` (one line: `BR2_PACKAGE_MOLDURA=y`)
  - `buildroot/board/moldura-rpi4/rootfs_overlay/etc/init.d/S15watchdog`
  - `buildroot/board/moldura-rpi4/rootfs_overlay/etc/init.d/S20moldura-display`
  - `buildroot/board/moldura-rpi4/rootfs_overlay/etc/init.d/S40moldura-network-web`
  - `docs/flashing-and-setup.md`

---

## Goal

Package `moldura-display` and `moldura-web` into the Buildroot image. Add BusyBox init scripts that:
- start the slideshow immediately after `/data` mounts
- run both daemons **as unprivileged users** with liveness supervision and OOM priorities
- bring up the network and web server asynchronously

Also document how to build, flash, and configure the SD card.

---

## Context & Interface Contracts

### Boot Sequence
1. Firmware (`autoboot.txt` → active `BOOT_x`) → kernel → RO SquashFS → `tmpfs` mounts.
2. `S05hostname`, `S10data-mount` (`008`).
3. **`S15watchdog`** (this issue): BusyBox `watchdog -T 15 -t 5 /dev/watchdog`. It reboots the board if userspace or the kernel freezes completely.
4. **`S20moldura-display`** (this issue) starts the display supervisor in the background and returns immediately.
5. **`S40moldura-network-web`** (this issue), in the background:
   - Runs `/usr/libexec/moldura/network-up &` (`008`).
   - Waits for `data-status == ok`, then supervises `nice -n 10 moldura-web`. It starts the web server even with no network, so it is ready when Wi-Fi comes up and the AP setup flow (`020`) works.

---

## Requirements

1. **Buildroot package (`buildroot/package/moldura/`):**
   - `Config.in`: `BR2_PACKAGE_MOLDURA`, depending on `BR2_PACKAGE_HOST_RUSTC_TARGET_ARCH_SUPPORTS`, `mesa3d` (EGL + GLES), and `libdrm`.
   - `moldura.mk` uses Buildroot's **`cargo-package` infrastructure** (`$(eval $(cargo-package))`) with `MOLDURA_SITE = $(BR2_EXTERNAL_MOLDURA_PATH)/..` and `MOLDURA_SITE_METHOD = local`. Dependencies are **vendored** (Buildroot's cargo download post-process), so the build works offline and is reproducible from `Cargo.lock`.
   - The workspace builds two binaries with different features. Override `MOLDURA_BUILD_CMDS` to run `cargo build --release --locked -p moldura-display --no-default-features --features drm-backend` and `-p moldura-web`, then install both stripped binaries into `$(TARGET_DIR)/usr/bin/`.
   - Embed the image version (`git describe`), the board name, and the default OTA feed URL (`MOLDURA_DEFAULT_UPDATE_URL`) via env vars at build time. `/api/status.version` and `019` use them.
   - Buildroot's `host-rust` version must satisfy the workspace MSRV (`001`/`018`). Add a `make` check that fails early with a clear message if it doesn't.
2. **Init scripts (POSIX `sh`, BusyBox):**
   - Common supervisor loop: restart on exit with exponential backoff capped at 10 s, and log to `/tmp/<name>.log` (tmpfs, truncated when > 1 MB).
   - **`S20moldura-display`:**
     - Exports `MOLDURA_DATA_DIR=/data`, `MOLDURA_RUN_DIR=/run/moldura`, and `MOLDURA_ROTATION` (from `moldura.conf` via `/usr/lib/moldura/conf.sh`).
     - Runs `chpst -u moldura-display:moldura:video:input`. Sets `oom_score_adj = -900` on the child.
     - Makes `/sys/class/backlight/*/brightness` group-writable by `video`.
     - **Liveness watchdog:** if `/run/moldura/display.heartbeat` (`013`) is older than 30 s, `kill -9` the display so the loop respawns it. This catches GPU or driver hangs that never exit.
     - If non-root DRM master fails on hardware (see `011`), run the display as root as a documented fallback. **Never** do this for `moldura-web`.
   - **`S40moldura-network-web`:**
     - Exports the dirs, `MOLDURA_HTTP_PORT=80`, `MOLDURA_HOSTNAME`, `MOLDURA_ADMIN_PIN`, and `MOLDURA_UPDATE_URL` (if set) from `moldura.conf`.
     - Runs `chpst -u moldura-web:moldura nice -n 10 moldura-web`. Sets `oom_score_adj = 500` so it is killed before the display.
3. **Documentation (`docs/flashing-and-setup.md`):**
   - Prerequisites, then `make -C buildroot-src O=output BR2_EXTERNAL=... moldura_rpi4_defconfig && make` (or `scripts/build-image.sh` from `018`).
   - Flashing `sdcard.img`. **Warn that reflashing erases all photos.** Point to export (`021`) and updates (`019`).
   - Editing `wifi.conf` and `moldura.conf` (`HOSTNAME`, `ROTATION`, `ADMIN_PIN`) on the `MOLDURA_CFG` partition. Ethernet works with no configuration.
   - DSI vs HDMI overlays, `hdmi_force_hotplug`, portrait mounting.
   - Reaching the frame at `http://<hostname>.local` **or at the IP shown on screen**. Wi-Fi setup through the fallback hotspot (`020`).
   - Measuring boot time and the recommended RPi4 EEPROM settings.
   - Recovering from `data-status = failed` (the `FORMAT_DATA` opt-in marker).

---

## Implementation Notes & Pitfalls

- Init scripts must return to `rcS` immediately: background the supervisor subshells with `&`.
- Logs go only to `/tmp` and never to `/data`.
- Check the heartbeat with `stat -c %Y` against `date +%s`. Both are monotonic enough for this, because NTP jumps only move time forward from an early epoch. Treat a backwards jump as "fresh".

---

## Acceptance Criteria

- [ ] `moldura.mk` uses `cargo-package` with vendored, `--locked` dependencies and builds both binaries with the right features.
- [ ] Both daemons run as their unprivileged users. `moldura-web` binds port 80 without root.
- [ ] `kill -STOP` on the display gets it killed and respawned within about 30 s. A total freeze reboots the board via `/dev/watchdog`.
- [ ] Under memory pressure, the OOM killer picks `moldura-web` before `moldura-display`.
- [ ] The init scripts pass `sh -n` and `shellcheck`, and never block `S20moldura-display` on networking.
- [ ] The docs cover build, flash (with the data-loss warning), config files, displays, access by IP, and recovery.

---

## Verification

```bash
sh -n buildroot/board/moldura-rpi4/rootfs_overlay/etc/init.d/S15watchdog
sh -n buildroot/board/moldura-rpi4/rootfs_overlay/etc/init.d/S20moldura-display
sh -n buildroot/board/moldura-rpi4/rootfs_overlay/etc/init.d/S40moldura-network-web
```
