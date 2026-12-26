# 014: Buildroot Moldura Package, Init Supervision, and Docs

- **ID:** 014
- **Wave:** 3
- **Area:** Buildroot / OS
- **Depends on:** 008, 012, 013
- **Blocks:** 017
- **Owned paths:**
  - `buildroot/package/moldura/Config.in`
  - `buildroot/package/moldura/moldura.mk`
  - `buildroot/Config.in` (source `package/moldura/Config.in`)
  - `buildroot/configs/moldura_rpi4_defconfig` (enable `BR2_PACKAGE_MOLDURA=y`)
  - `buildroot/board/moldura-rpi4/rootfs_overlay/etc/init.d/S20moldura-display`
  - `buildroot/board/moldura-rpi4/rootfs_overlay/etc/init.d/S40moldura-network-web`
  - `docs/flashing-and-setup.md`

---

## Goal

Package `moldura-display` and `moldura-web` into the Buildroot `BR2_EXTERNAL` image, configure BusyBox init scripts so the slideshow launches immediately after `/data` mounts while Wi-Fi/NTP/web start asynchronously, and document how to build, flash, and configure the SD card.

---

## Context & Interface Contracts

Builds on `008` (Buildroot base image), `012` (`moldura-web`), and `013` (`moldura-display` with `--features drm-backend`).

### Boot Sequence
1. Kernel boots (~1–1.5s) -> mounts RO SquashFS rootfs -> mounts `tmpfs` `/tmp`, `/run`, `/var`.
2. `S10data-mount` (`008`): `e2fsck -p` -> resize if needed -> mount `/data`.
3. `S20moldura-display` (this issue): immediately starts `/usr/bin/moldura-display` in background with supervision/respawn loop (non-blocking!).
4. `S40moldura-network-web` (this issue): runs asynchronously in background (`&`):
   - Brings up `wlan0` from `/boot/wifi.conf`, obtains DHCP lease.
   - Starts NTP sync and touches `/run/moldura/time-synced` when synced.
   - Launches `nice -n 10 /usr/bin/moldura-web` (listening on port `80`, advertising `moldura.local`) with lightweight respawn supervision.

---

## Requirements

1. **Buildroot package (`buildroot/package/moldura/`):**
   - `Config.in`: `BR2_PACKAGE_MOLDURA` depending on `mesa3d` / `libdrm` / `host-rustc`.
   - `moldura.mk`: builds `moldura-display` (`--no-default-features --features drm-backend --release`) and `moldura-web` (`--release`) for `aarch64-unknown-linux-gnu` (or Buildroot's Rust target triple) and installs both stripped binaries to `$(TARGET_DIR)/usr/bin/`.
2. **Init scripts:**
   - `S20moldura-display`: sets `MOLDURA_DATA_DIR=/data`, `MOLDURA_RUN_DIR=/run/moldura`, logs to `/tmp/moldura-display.log` (in `tmpfs`, bounded or rotated), restarts on unexpected exit.
   - `S40moldura-network-web`: starts Wi-Fi + NTP + `nice -n 10 moldura-web` (`MOLDURA_HTTP_PORT=80`), logs to `/tmp/moldura-web.log`, restarts `moldura-web` on unexpected exit.
3. **Documentation (`docs/flashing-and-setup.md`):**
   - Prerequisites & Buildroot build commands (out-of-tree `O=output`).
   - Flashing `sdcard.img` to microSD.
   - Creating/editing `wifi.conf` on the `boot` FAT32 partition.
   - Selecting DSI vs HDMI display overlays in `config.txt` and setting `MOLDURA_ROTATION` if portrait-mounted.
   - Accessing `http://moldura.local` and verifying boot time.

---

## Implementation Notes & Pitfalls

- `S20moldura-display` and `S40moldura-network-web` must return immediately to `/etc/init.d/rcS` (background the supervision subshell with `&`) so init finishes cleanly.
- Keep logs in `/tmp/` (`tmpfs`) — never write logs to `/data` SD card.

---

## Acceptance Criteria

- [ ] `buildroot/package/moldura/Config.in` and `moldura.mk` follow Buildroot conventions and are wired into `moldura_rpi4_defconfig`.
- [ ] Init scripts pass `sh -n` and `shellcheck` (if available) and never block `S20moldura-display` on networking.
- [ ] `docs/flashing-and-setup.md` covers end-to-end build, flash, Wi-Fi setup, and display configuration.

---

## Verification

```bash
sh -n buildroot/board/moldura-rpi4/rootfs_overlay/etc/init.d/S20moldura-display
sh -n buildroot/board/moldura-rpi4/rootfs_overlay/etc/init.d/S40moldura-network-web
```
