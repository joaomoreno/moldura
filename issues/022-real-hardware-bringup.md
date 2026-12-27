# 022: Real-Hardware Bring-Up Fixes (Raspberry Pi 4)

- **ID:** 022
- **Wave:** 5 (post-integration hardening)
- **Area:** Buildroot / OS + Display + Web
- **Depends on:** 008, 011, 012, 013, 014, 019, 020
- **Blocks:** None
- **Owned paths:** cross-cutting fix (coordinated contract changes). Touches:
  - `buildroot/board/moldura-rpi4/` (kernel fragment, `config.txt`, `usercfg.txt`, `autoboot.txt`, `genimage.cfg`, `post-build.sh`, `post-image.sh`, `kernel-required.config`, `dev.fragment`, rootfs overlay scripts incl. `slots.sh`, `clock.sh`, `power.sh`, `S16power-monitor`, `e2fsck.conf`)
  - `buildroot/configs/moldura_rpi4_defconfig`, `buildroot/board/moldura-rpi4/dev.fragment`, `buildroot/package/moldura/moldura.mk`
  - `crates/moldura-web/src/bin/moldura-reboot.rs`, `crates/moldura-web/src/routes.rs`, `crates/moldura-core/src/paths.rs`
  - `crates/moldura-display/src/{brightness,backend/drm}.rs`
  - `scripts/{build-image.sh,check-kernel-config.sh,test-os-scripts.sh}`, `.github/workflows/ci.yml`
  - `web/settings.js`, `web/index.html`, `docs/`, `issues/README.md`

---

## Goal

Everything so far was validated under QEMU (`virtio-gpu`, no `tryboot`, separate kernel config). This issue fixes the gaps that only show up on a real Raspberry Pi 4 with a touch display.

## Problems & Fixes

| # | Problem | Fix |
| --- | --- | --- |
| 1 | `# CONFIG_SOUND/SND is not set` silently drops `CONFIG_DRM_VC4` (`depends on SND && SND_SOC`) → no KMS display. | Keep sound enabled in the kernel (audio stays off via `dtparam=audio=off`). `post-image.sh` now fails the build if any symbol in `kernel-required.config` is missing. |
| 2 | `LINUX_FIRMWARE_BRCM_BCM43XXX` only ships the 43455 NVRAM `.txt`, not the firmware blob / `clm_blob` → no `wlan0`. | Use `BR2_PACKAGE_BRCMFMAC_SDIO_FIRMWARE_RPI{,_WIFI}`. |
| 3 | BusyBox `reboot` ignores the `"0 tryboot"` argument. | New `moldura-reboot` helper issues `reboot(LINUX_REBOOT_CMD_RESTART2, "0 tryboot")`. |
| 4 | `autoboot.txt` had no `[tryboot]` section → trial boot re-boots the committed slot. | `moldura-update` writes `[tryboot] boot_partition=<target>` before rebooting; commit keeps both sections. |
| 5 | Both slots' `cmdline.txt` hard-code `root=PARTUUID=…0004`. | After writing a slot, `moldura-update` patches its `cmdline.txt` to the slot's rootfs PARTUUID. |
| 6 | `MOLDURA_CFG` is already mounted read-only at `/boot`; mounting it again `rw` returns `EBUSY` → every commit failed and rolled back. | Remount `/boot` rw/ro in place when it is the CFG partition. |
| 7 | `config.txt` lives on `BOOT_A`/`BOOT_B` (not `MOLDURA_CFG` as documented); display overlays were lost on OTA. | `display_auto_detect=1`; user overrides go in `usercfg.txt`, which OTA carries over to the new slot. |
| 8 | Backlight sysfs perms only fixed once at `S20`; backlight drivers load later via udev. | udev rule for `backlight` + periodic re-discovery in `BrightnessController`. |
| 9 | 4K TVs default to 2160p → GPU fill-rate / CMA pressure. | Auto mode selection capped at `1920x1200` (override `MAX_RESOLUTION=` in `moldura.conf`). |
| 10 | No RTC → `e2fsck` time-in-future fixups; clock always starts at 1970. | `/etc/e2fsck.conf broken_system_clock=1`; last-known time persisted in `/data/.clock` and restored at boot. |
| 11 | OTA silently fails on old bootloader EEPROMs. | `moldura-update` refuses with a clear error if the EEPROM is older than 2021-12-02. |
| 12 | Under-voltage invisible. | `rpi_volt` hwmon monitor → `/run/moldura/undervoltage` → `undervoltage_detected` in `GET /api/status` + web banner. |
| 13 | Only `bcm2711-rpi-4-b.dtb` shipped. | Also ship Pi 400 and CM4 DTBs. |
| 14 | No SSH for bring-up. | `MOLDURA_DEV=1 ./scripts/build-image.sh rpi4` adds Dropbear with keys from `MOLDURA_CFG/authorized_keys`. |

## Acceptance Criteria

- [ ] `./scripts/build-image.sh rpi4` succeeds and the kernel config check passes.
- [ ] `./scripts/test-os-scripts.sh` passes (autoboot rendering, cmdline patching, EEPROM gate, clock restore).
- [ ] All quality gates in `AGENTS.md` pass.
- [ ] On hardware: display, Wi-Fi, OTA trial + commit + rollback (see `docs/hardware-verification.md`).
