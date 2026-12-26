# 008: Buildroot Base RPi4 Image (A/B-Ready Layout, RO SquashFS, `/data`, Fast Boot)

- **ID:** 008
- **Wave:** 0 (can start immediately in parallel with `001`)
- **Area:** Buildroot / OS
- **Depends on:** None
- **Blocks:** 014, 019, 020
- **Owned paths:**
  - `buildroot/external.desc`, `buildroot/external.mk`, `buildroot/Config.in`
  - `buildroot/configs/moldura_rpi4_defconfig`
  - `buildroot/board/moldura-rpi4/` (kernel fragment, `genimage.cfg`, `config.txt`, `cmdline.txt`, `autoboot.txt`, `users.txt`, `post-build.sh`, `post-image.sh`, `rootfs_overlay/`), **except** the files owned by `014` and `020`:
    - `014`: `rootfs_overlay/etc/init.d/{S15watchdog,S20moldura-display,S40moldura-network-web}`
    - `020`: `rootfs_overlay/usr/libexec/moldura/ap-fallback`, `rootfs_overlay/etc/moldura/ap/`

---

## Goal

Create a `BR2_EXTERNAL` Buildroot configuration for Raspberry Pi 4 (`aarch64`) that produces a bootable SD card image with:
- an **A/B-update-ready partition layout**
- a read-only SquashFS rootfs
- a separate writable ext4 `/data` partition
- VC4/V3D DRM + Mesa EGL/GLES, Wi-Fi **and Ethernet**, and touch drivers
- unprivileged service users, a hardware watchdog, and about 2–4 s from power-on to the first photo

> [!IMPORTANT]
> **The partition layout is frozen at the first release.** After that, changing it would require reflashing, which destroys users' photos. That is why the A/B slots for `019` (OTA updates) are reserved now, even though the updater ships later.

---

## Context & Interface Contracts

### Partition Layout (GPT; the RPi4 EEPROM bootloader supports GPT and `tryboot` A/B)
| # | Label | FS | Size | Contents |
| --- | --- | --- | --- | --- |
| 1 | `MOLDURA_CFG` | FAT16 | 16 MB | `autoboot.txt` (`[all] tryboot_a_b=1`, `boot_partition=2`), **user-editable** `wifi.conf`, `moldura.conf`, `README.txt`. Mounted read-only at `/boot`. |
| 2 | `BOOT_A` | FAT32 | 64 MB | Firmware, `kernel8.img`, DTBs, `config.txt`, `cmdline.txt` (`root=PARTUUID=<rootfs_a>`) |
| 3 | `BOOT_B` | FAT32 | 64 MB | Same, pointing at `rootfs_b` (empty until the first update) |
| 4 | `ROOTFS_A` | SquashFS | 256 MB | Immutable OS + `moldura-display` + `moldura-web` |
| 5 | `ROOTFS_B` | SquashFS | 256 MB | Second slot for `019` |
| 6 | `MOLDURA_DATA` | ext4 | grows to fill the card | `/data`: `photos/`, `thumbs/`, `.tmp/`, `config.json`, `display.json`, `wifi.conf` (from web setup, `020`) |

- `/tmp`, `/run`, `/var` are `tmpfs`. Mount points `/boot` and `/data` must already exist in the SquashFS image, because the rootfs is read-only and they can't be created at runtime.

### User-Editable Config (`/boot/moldura.conf`)
`KEY=VALUE` lines. Keys are **whitelisted and parsed, never `source`d**. CRLF is tolerated, and unknown keys are ignored with a log line.
- `HOSTNAME=` (default `moldura`, used for the kernel hostname and mDNS `<hostname>.local`; must be unique per frame on a LAN)
- `ROTATION=` (`0|90|180|270`, exported as `MOLDURA_ROTATION`)
- `ADMIN_PIN=` (optional, exported to `moldura-web` as `MOLDURA_ADMIN_PIN`, see `021`)
- `UPDATE_URL=` (optional override of the OTA update feed, exported as `MOLDURA_UPDATE_URL`, see `019`)
- The parser lives in `/usr/lib/moldura/conf.sh` (owned here), which `014`/`020` use.

### Run-Dir Status Contract (written by OS scripts here, read by `002`)
- `/run/moldura/data-status`: `ok` | `readonly` | `failed`, written by `S10data-mount`.
- `/run/moldura/network.json`: `NetworkStatus` (`001`), written by `network-up`.
- `/run/moldura/time-synced`: touched once NTP has synced.

---

## Requirements

1. **`BR2_EXTERNAL`:** `external.desc` (`name: MOLDURA`), `external.mk`, `Config.in`. Use the Buildroot version pinned by `018`.
2. **`moldura_rpi4_defconfig`:**
   - Target: `BR2_aarch64` + `BR2_cortex_a72`. Init: BusyBox (enable the `chpst`/`setuidgid` and `watchdog` applets).
   - Graphics/input: `mesa3d` (`vc4`, `v3d`, EGL, GLES), `libdrm`, `eudev` or `mdev`, evdev.
   - Networking: `wpa_supplicant`, `iw`, `chrony` or BusyBox `ntpd`, BusyBox `udhcpc`, `rpi-wifi-firmware`, and **Ethernet** (`bcmgenet`, built in).
   - Filesystems/tools: SquashFS rootfs, `e2fsprogs` (`e2fsck`, `resize2fs`), **`util-linux` (`sfdisk`, `partx`, `resizepart`)**, `genimage`, `dosfstools` (host).
   - **Users** via `BR2_ROOTFS_USERS_TABLES` (`users.txt`): `moldura-web` (group `moldura`) and `moldura-display` (groups `moldura`, `video`, `input`).
3. **Kernel:** a lean fragment (no unused filesystems, sound, or Bluetooth). Enable `CONFIG_BCM2835_WDT` and `CONFIG_WATCHDOG`, built in.
4. **Fast-boot `config.txt`/`cmdline.txt`:**
   - `disable_splash=1`, `boot_delay=0`, `arm_64bit=1`, `dtoverlay=vc4-kms-v3d,cma-256` (tune `cma-` with `009`'s measured texture budget), `dtoverlay=disable-bt`.
   - `quiet loglevel=3 rootwait ro root=PARTUUID=<slot> rootfstype=squashfs panic=5`.
   - Commented-out DSI overlays (e.g. `vc4-kms-dsi-7inch`) and `hdmi_force_hotplug=1` for easy user selection.
   - **Boot-time budget:** the RPi4 firmware/EEPROM stage alone takes about 1.5–2 s. Measure it separately. Document recommended EEPROM settings (e.g. a `BOOT_ORDER` limited to SD, no network-install wait) in `docs/` (`014`), and set the target as *firmware + ≤ 2 s kernel-to-first-photo*.
5. **Rootfs overlay:**
   - `/etc/fstab`: `/boot` (`LABEL=MOLDURA_CFG`, `vfat`, `ro`), `tmpfs` for `/tmp`, `/run`, `/var`. `/data` is mounted by `S10data-mount`, not by fstab.
   - `/etc/sysctl.conf`: `net.ipv4.ip_unprivileged_port_start=80`, so the unprivileged `moldura-web` can bind port 80. Apply it early.
   - `S05hostname`: sets the hostname from `moldura.conf` and creates `/run/moldura`.
   - **`S10data-mount`:** resolves `LABEL=MOLDURA_DATA` (falling back to `mmcblk0p6`/`vda6`), then applies the **`e2fsck` failure policy**:
     - `e2fsck -p`. Exit codes `0`–`2` → mount `rw` (`noatime,errors=remount-ro`), status `ok`.
     - Exit code ≥ `4` → `e2fsck -y`. If that succeeds → mount `rw`, `ok` (log loudly). Otherwise try `mount -o ro` → `readonly`. If even that fails → leave it unmounted, status `failed`.
     - **Never auto-format** user data. Opt-in recovery: if `/boot/FORMAT_DATA` exists **and** the status is `failed`, run `mkfs.ext4 -L MOLDURA_DATA`, then remount `/boot` `rw` just long enough to delete the marker.
     - Then set up ownership: `/data` `moldura-web:moldura` `2775`, `photos/`, `thumbs/`, and `.tmp/` owned by `moldura-web`, with group read access.
     - Finish in milliseconds. Never wait on the network.
   - **First-boot grow, power-loss safe, in the background *after* mount:**
     - If partition 6 doesn't reach the end of the card: relocate the backup GPT header and grow p6 (`sfdisk`), inform the kernel (`resizepart`/`partx -u`), then grow the filesystem **online** with `resize2fs` on the mounted ext4. Kernel online resize is journaled.
     - Mark completion with `/data/.grown`. Every step must be safely re-runnable if power is cut midway.
   - **`/usr/libexec/moldura/network-up`** (the only network bring-up script; `014` only launches it in the background):
     - Ethernet: `udhcpc` on `eth0` if a link is detected.
     - Wi-Fi: read `/boot/wifi.conf` (overrides) or else `/data/wifi.conf` (`SSID=`, `PSK=`, `COUNTRY=`; strip `\r`). Set the regdomain, start `wpa_supplicant`, run `udhcpc` on `wlan0`.
     - Write `network.json` at each state change (`unconfigured`/`connecting`/`connected`/`failed`, plus `ip`).
     - Start NTP and touch `/run/moldura/time-synced` on the first sync.
     - If the network stays `unconfigured`/`failed` for more than 2 minutes and `/usr/libexec/moldura/ap-fallback` is executable, run it (`020`).
     - Must never block boot.
   - `/usr/lib/moldura/conf.sh`: the safe `moldura.conf` parser.

---

## Implementation Notes & Pitfalls

- `S10data-mount` must finish in milliseconds so `S20moldura-display` (`014`) launches immediately. The grow step and the network run in the background.
- `wifi.conf` and `moldura.conf` may have CRLF line endings (edited on Windows) and a UTF-8 BOM.
- Keep partition 1 read-only at runtime. The only writes are the `FORMAT_DATA` marker removal (here) and the `autoboot.txt` commit (`019`).

---

## Acceptance Criteria

- [ ] A complete `BR2_EXTERNAL` tree exists with the defconfig, a 6-partition GPT `genimage.cfg`, `autoboot.txt`, the kernel fragment, `users.txt`, and the rootfs overlay.
- [ ] `S10data-mount` implements the full `e2fsck` policy and writes `data-status` for every branch. It never formats unless the opt-in marker is present.
- [ ] Re-running the first-boot grow after an interruption at each step converges correctly. Verify on a loop device in a test script.
- [ ] `network-up` handles Ethernet-only, Wi-Fi-only, both, and neither without blocking boot, and writes `network.json` for each case.
- [ ] `moldura.conf` parsing ignores unknown or malicious lines (e.g. `$(reboot)`) and handles CRLF and BOM.
- [ ] `make O=... BR2_EXTERNAL=... moldura_rpi4_defconfig` validates against the pinned Buildroot.

---

## Verification

- `sh -n` and `shellcheck` on all scripts.
- A script-level test that runs `S10data-mount`/grow logic against loop-device images (clean, dirty, corrupt, half-grown).
- Check that the `genimage.cfg` partition labels and PARTUUIDs match `cmdline.txt` and `fstab`.
