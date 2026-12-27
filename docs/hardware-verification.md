# Raspberry Pi 4 Hardware Verification Checklist

Use this checklist to validate a Moldura image on real Raspberry Pi 4 (`aarch64`) hardware with a connected touch display (booted from either a microSD card or a USB stick).

## 1. Cold-Boot Timing

- [ ] Flash the image to an SD card or USB stick and connect UART/console or observe the display.
- [ ] Measure **firmware stage** (power-on to kernel start, target ~1.5–2 s).
- [ ] Measure **kernel-to-first-photo** (kernel start to first photo rendered by `moldura-display`, target `<= 2 s` once `/data` has photos).
- [ ] Verify `moldura-display` starts immediately after `/data` mounts, without blocking on network/NTP or `moldura-web`.

## 2. First-Boot `/data` Grow & Power-Cut Recovery

- [ ] On a fresh SD card or USB stick, cut power mid-way through the first-boot online `/data` partition/filesystem grow (`MOLDURA_DATA`).
- [ ] Power back on and verify `S10data-mount` re-runs/completes the grow cleanly without `e2fsck` auto-formatting or data loss, and `/run/moldura/data-status` reports `ok`.

## 3. 10x Sudden Power-Cut Stress Test

- [ ] Start a batch photo upload from a phone while the slideshow is actively crossfading.
- [ ] Unplug the power cable abruptly (repeat **10 times**, alternating between mid-upload and mid-slideshow).
- [ ] On each subsequent boot:
  - [ ] Slideshow resumes without manual intervention.
  - [ ] No corrupt/half-written photos appear in the slideshow or gallery.
  - [ ] `/data/.tmp/` is cleaned on startup and no orphan thumbnails remain.
  - [ ] Previously committed photos and `config.json` remain intact.

## 4. Touch Swipe, Tap & Gallery Responsiveness

- [ ] Swipe left/right to advance/rewind photos; verify smooth drag tracking and snap animation.
- [ ] Tap the screen to open the thumbnail gallery; verify fast scrolling with momentum and rubber-band bounce.
- [ ] Tap a thumbnail to jump directly to that photo in slideshow mode.
- [ ] Leave `moldura-display` running and confirm no dropped frames or touch stalls.

## 5. Phone Upload via `moldura.local` and On-Screen IP

- [ ] On a phone on the same LAN, open `http://moldura.local` (or configured `<hostname>.local`).
- [ ] Upload a batch of JPEG/PNG/WebP photos (including landscape, portrait EXIF, and an unsupported file like MP4/HEIC).
- [ ] Verify valid photos appear on the frame within seconds and unsupported files report clear errors.
- [ ] Repeat an upload using the **IP address shown on screen** (`http://<ip>/`).
- [ ] Test **Ethernet-only boot** (no `wifi.conf`): confirm frame obtains DHCP IP, shows it on screen, and serves the web UI.

## 6. Night Dimming, DPMS Screen-Off & Tap-to-Wake

- [ ] Configure timezone (e.g., `America/New_York`) and a night-dimming schedule (`night_dim.enabled = true`, `brightness_pct = 0`) via the web UI.
- [ ] Wait for NTP sync (`/run/moldura/time-synced` present).
- [ ] Confirm dimming activates at `start_hhmm` in the **configured timezone** and `0%` triggers DPMS screen-off.
- [ ] Tap the darkened screen and verify **tap-to-wake** illuminates the display for ~60 s before returning to night mode.
- [ ] Confirm brightness restores automatically at `end_hhmm`.

## 7. Hung-Display Watchdog Respawn

- [ ] SSH/console into the Pi and freeze the display process:
  ```sh
  kill -STOP "$(pidof moldura-display)"
  ```
- [ ] Verify `/run/moldura/display.heartbeat` stops updating and the supervisor respawns `moldura-display` within **30 s**.

## 8. OTA Update over Wi-Fi (`tryboot` A/B)

- [ ] Connect over Wi-Fi and trigger an update check (`POST /api/update/check` or Web UI).
- [ ] Start downloading an update bundle; **toggle the Wi-Fi router off mid-download**, then turn it back on and verify the download **resumes** from `.tmp/update-<version>.mup.part`.
- [ ] Install the verified bundle (`POST /api/update/install`), reboot into `tryboot` trial slot, and confirm it commits cleanly (`S90moldura-commit`).
- [ ] Flash/stage a **deliberately broken bundle** (bad image or failing health check) in the trial slot and verify the Pi automatically **rolls back** to the previous working A/B slot with all `/data` photos preserved.
