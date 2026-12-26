# 008: Buildroot Base RPi4 Image (RO SquashFS + `/data` + Fast Boot)

- **ID:** 008
- **Wave:** 0 (can start immediately in parallel with `001`)
- **Area:** Buildroot / OS
- **Depends on:** None
- **Blocks:** 014
- **Owned paths:**
  - `buildroot/external.desc`
  - `buildroot/external.mk`
  - `buildroot/Config.in`
  - `buildroot/configs/moldura_rpi4_defconfig`
  - `buildroot/board/moldura-rpi4/` (kernel fragment, `genimage.cfg`, `config.txt`, `cmdline.txt`, `post-build.sh`, `post-image.sh`, `rootfs_overlay/`)

---

## Goal

Create a `BR2_EXTERNAL` Buildroot configuration for Raspberry Pi 4 (`aarch64`) that produces a bootable SD card image with a read-only SquashFS root filesystem, a separate writable ext4 `/data` partition, hardware-accelerated VC4/V3D DRM + Mesa EGL/GLES, Wi-Fi (`brcmfmac`), touch input drivers, and ~2–4s fast boot.

---

## Context & Interface Contracts

- Root filesystem is **read-only SquashFS** (immune to power-cut corruption).
- `/tmp`, `/run`, `/var` are mounted as **`tmpfs`**.
- Partition 1 (`boot`, FAT32, ~64 MB): RPi4 firmware, `kernel8.img`, DTBs, `config.txt`, `cmdline.txt`, and user-editable `wifi.conf` (`SSID=...`, `PSK=...`, `COUNTRY=US`).
- Partition 2 (`rootfs`, SquashFS): immutable OS + `moldura-display` + `moldura-web`.
- Partition 3 (`data`, ext4): writable `/data` partition (`photos/`, `thumbs/`, `.tmp/`, `config.json`, `display.json`).
- On first boot, `/data` expands to fill the remaining SD card space (if unexpanded) and runs `e2fsck -p` before mounting.
- NTP init script must touch `/run/moldura/time-synced` once wall-clock time is synchronized.

---

## Requirements

1. **`BR2_EXTERNAL` structure:** `external.desc` (`name: MOLDURA`), `external.mk`, `Config.in`.
2. **`moldura_rpi4_defconfig`:**
   - Target: `aarch64` Cortex-A72 (`BR2_aarch64`, `BR2_cortex_a72`).
   - Init: BusyBox init (fastest boot; no systemd overhead).
   - Graphics/Input: `mesa3d` with `vc4` + `v3d` Gallium drivers, EGL, OpenGL ES; `libdrm`, `eudev` (or `mdev` for minimal `/dev/dri` + `/dev/input`), `evdev`.
   - Networking: `wpa_supplicant`, `iw`, `chrony` (or BusyBox `ntpd`), `dhcpcd` or BusyBox `udhcpc`, `brcmfmac` firmware (`rpi-wifi-firmware`).
   - Filesystems: `squashfs` rootfs, `e2fsprogs` (`e2fsck`, `resize2fs`), `genimage`.
3. **Fast-boot RPi4 config (`config.txt` & `cmdline.txt`):**
   - `disable_splash=1`, `boot_delay=0`, `dtoverlay=vc4-kms-v3d`, `arm_64bit=1`.
   - `quiet loglevel=3 rootwait ro root=/dev/mmcblk0p2 rootfstype=squashfs`.
   - Document commented-out DSI display/touch overlays (e.g. `vc4-kms-dsi-7inch`) in `config.txt` for easy user selection.
4. **Rootfs overlay (`buildroot/board/moldura-rpi4/rootfs_overlay/`):**
   - `/etc/fstab` mounting `/data` (`noatime,errors=remount-ro`) and `tmpfs` for `/tmp`, `/run`, `/var`.
   - Early init script (`S10data-mount`) resolving the `/data` partition by label (`LABEL=MOLDURA_DATA`, falling back to `/dev/mmcblk0p3` or `/dev/vda3` so the same overlay also boots QEMU in `017`), running `e2fsck -p`, expanding filesystem on first boot, mounting `/data`, and ensuring `/run/moldura` exists.
   - Async Wi-Fi script reading `/boot/wifi.conf` (mounted read-only) and bringing up `wlan0` + DHCP + NTP (touching `/run/moldura/time-synced` on sync).

---

## Implementation Notes & Pitfalls

- Do not wait for `wlan0` DHCP or NTP during early boot — `S10data-mount` must finish in milliseconds so `014`'s `S20moldura-display` can launch immediately.
- Keep kernel config lean (strip unused filesystems, sound, Bluetooth if unused, etc.) to minimize kernel decompression and module probe time.
- Remember `/boot/wifi.conf` may have CRLF (`\r\n`) line endings if edited on Windows — strip `\r` when parsing in `/bin/sh`.
- Label the ext4 data partition `MOLDURA_DATA` in `genimage.cfg` so `S10data-mount` is hardware-agnostic (works on both RPi4 `mmcblk0p3` and QEMU `vda3` in `017`).

---

## Acceptance Criteria

- [ ] Complete `BR2_EXTERNAL` tree exists with `moldura_rpi4_defconfig`, `genimage.cfg`, kernel fragment, and rootfs overlay.
- [ ] `S10data-mount` handles `e2fsck -p`, first-boot resize, and `/data` mount cleanly.
- [ ] Wi-Fi bring-up script handles missing `/boot/wifi.conf` gracefully without blocking boot.
- [ ] Buildroot `make O=... BR2_EXTERNAL=... moldura_rpi4_defconfig` configuration validates (if Buildroot is available in environment, or documented clearly for CI/build).

---

## Verification

- Validate shell scripts with `shellcheck` (if installed) and `sh -n`.
- Verify `genimage.cfg` partition layout and `fstab` device paths match (`mmcblk0p1` boot, `mmcblk0p2` rootfs, `mmcblk0p3` data).
