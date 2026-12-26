# 017: QEMU `aarch64` Full-OS Virtualization Test Scaffold

- **ID:** 017
- **Wave:** 4
- **Area:** Buildroot / QEMU Full-OS Virtualization
- **Depends on:** 014
- **Blocks:** None
- **Owned paths:**
  - `buildroot/configs/moldura_qemu_aarch64_defconfig`
  - `buildroot/board/moldura-qemu-aarch64/` (`genimage.cfg`, kernel fragment, `post-image.sh`)
  - `scripts/test-qemu.sh`

---

## Goal

Boot the actual Buildroot `aarch64` OS image (read-only SquashFS rootfs + `tmpfs` + writable ext4 `/data` + `moldura-display` + `moldura-web`) inside `qemu-system-aarch64` to test real Linux DRM/KMS + `evdev` touch, capture framebuffer screenshots & screen recordings, and run **hard power-cut fault-injection** tests.

---

## Context & Interface Contracts

Reuses the exact `moldura` Buildroot package, SquashFS + ext4 `/data` architecture, and init scripts from `008` and `014`.

QEMU virtual hardware mapping:
- Machine: `qemu-system-aarch64 -M virt -cpu cortex-a53 -m 1024`
- Display (real DRM/KMS + Mesa `virgl`/`virtio-gpu`): `-device virtio-gpu-pci`
- Touch input (real `evdev` `ABS_X`/`ABS_Y`): `-device virtio-tablet-pci`
- Networking: `-netdev user,id=net0,hostfwd=tcp::8080-:80 -device virtio-net-pci,netdev=net0`
- Control & Screenshots: `-qmp unix:/tmp/moldura-qmp.sock,server,nowait` and `-vnc :1` (or QMP `screendump`)

---

## Requirements

1. **QEMU Buildroot defconfig (`moldura_qemu_aarch64_defconfig`):**
   - Mirrors `moldura_rpi4_defconfig` (`008`/`014`): BusyBox init, SquashFS RO rootfs, `tmpfs` `/tmp`/`/run`/`/var`, ext4 `/data`, `mesa3d` (`virgl`/`swrast` + EGL/GLES), `libdrm`, `moldura` package (`--features drm-backend`).
   - Uses a `virtio-blk` / `vda` `genimage.cfg` with the same 3-partition layout (`boot`, `rootfs` SquashFS, `data` ext4 labeled `MOLDURA_DATA` so `S10data-mount` works identically on both RPi4 and QEMU!).
2. **Automated QEMU Test Harness (`scripts/test-qemu.sh`):**
   - Boots the built `sdcard.img` / `disk.img` in `qemu-system-aarch64` headlessly.
   - Measures and asserts boot-to-ready time (serial console marker / HTTP `/api/status` readiness).
   - Verifies `/` is mounted `ro` (`squashfs`) and `/data` is `rw` (`ext4`).
   - Uploads test photos to `http://127.0.0.1:8080/api/photos`, verifies `GET /api/photos` and `moldura-display` live reload.
   - **Screenshots & Recordings:**
     - Captures QEMU framebuffer screenshots via QMP `screendump` (converted from PPM to PNG) at empty state, photo display, and after input injection (`test-artifacts/qemu/screenshots/`).
     - Records VNC stream via `ffmpeg` (or QMP frame capture) into `test-artifacts/qemu/boot-and-slideshow.mp4`.
3. **Hard Power-Cut Fault Injection:**
   - Start a photo upload or file write, then abruptly terminate QEMU via QMP `quit` (equivalent to flipping the physical power switch — zero clean shutdown!).
   - Re-launch QEMU on the same disk image.
   - Verify `S10data-mount` (`e2fsck -p`) + `recover_and_cleanup()` boots cleanly, `/data` mounts `rw`, `.tmp/` is clean, and previously committed photos remain intact.

---

## Implementation Notes & Pitfalls

- Ensure `S10data-mount` (`008`) resolves the `/data` partition by filesystem label (`LABEL=MOLDURA_DATA`) or auto-detects `mmcblk0p3` vs `vda3`, so the exact same rootfs overlay boots both RPi4 and QEMU without hacks.
- Use `qemu-img create -f qcow2 -b ...` or a copy of the disk image per test run so the golden Buildroot output image isn't mutated between runs.

---

## Acceptance Criteria

- [ ] `moldura_qemu_aarch64_defconfig` builds a bootable QEMU `aarch64` image reusing the `moldura` package and init scripts.
- [ ] `scripts/test-qemu.sh` boots QEMU, verifies RO SquashFS + RW `/data`, uploads photos over forwarded port `8080`, and captures PNG screenshots + screen recording.
- [ ] Hard power-cut (`QMP quit`) + reboot test passes with `e2fsck -p` and zero lost committed photos.

---

## Verification

```bash
sh -n scripts/test-qemu.sh
./scripts/test-qemu.sh
ls -lh test-artifacts/qemu/screenshots/ test-artifacts/qemu/
```
