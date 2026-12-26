# 016: Virtualized Visual, Screenshot, and Recording Test Scaffold

- **ID:** 016
- **Wave:** 3
- **Area:** QA / Visual & Virtualized UI Testing
- **Depends on:** 012, 013
- **Blocks:** None
- **Owned paths:**
  - `tests/visual/` (visual & browser E2E test suite)
  - `scripts/test-visual.sh`
  - `scripts/record-demo.sh`

---

## Goal

Build an automated, virtualized visual testing harness that runs `moldura-display` (`desktop-backend` under `Xvfb` + Mesa `llvmpipe` software OpenGL) and `moldura-web` (with headless Chromium/Playwright) to capture **screenshots** and **screen recordings**, validate rendered pixels and UI flows, and verify every visual change without Raspberry Pi hardware.

---

## Context & Interface Contracts

Builds on:
- `moldura-web` (`012`) serving `web/` (`007`) and REST API.
- `moldura-display` (`013`) with `desktop-backend` (`010`) supporting `Xvfb` + `LIBGL_ALWAYS_SOFTWARE=1`, `--size`, and optional `--screenshot <path>` / keyboard/mouse automation.

All generated media outputs go into `test-artifacts/` (gitignored):
- `test-artifacts/screenshots/display/*.png`
- `test-artifacts/screenshots/web/*.png`
- `test-artifacts/recordings/*.mp4` (or `.webm`)

---

## Requirements

1. **Virtualized Display Harness (`scripts/test-visual.sh`):**
   - Launch `Xvfb :99 -screen 0 800x480x24` (and test a portrait/HD size like `1280x720` or `480x800`).
   - Run `moldura-display --desktop --size 800x480` with `DISPLAY=:99` and `LIBGL_ALWAYS_SOFTWARE=1` against an isolated temp `MOLDURA_DATA_DIR` / `MOLDURA_RUN_DIR`.
   - Start `moldura-web` pointing at the same temp dirs (`MOLDURA_DISABLE_MDNS=1`).
2. **Automated Display Screenshots & Pixel Validation:**
   - Capture PNG screenshots (via `import`/`xwd`+`ffmpeg` or `moldura-display --screenshot`) and validate via Python/Rust image assertions (e.g. non-black center pixels, pure-black letterbox bars, expected luminance drop during dimming):
     - `01-empty-state.png`: 0 photos, with the centered upload message showing **both** `HTTP://<HOSTNAME>.LOCAL` and the IP from a fake `network.json`.
     - `02-letterbox-landscape.png` & `03-letterbox-portrait.png`: photo centered with pure black letterbox/pillarbox bars.
     - `04-crossfade-mid.png` / `05-swipe-mid.png`: capture mid-transition to verify smooth blending/translation.
     - `06-gallery-grid.png`: tap/press `G` to open thumbnail gallery -> verify grid tiles render.
     - `07-night-dimmed.png`: update `config.json` with low brightness and verify the rendered luminance drops.
     - `08-status-overlay.png`: write `network.json` = `unconfigured` and `data-status` = `readonly`, then verify the error banner region is non-black.
     - `09-screen-off.png`: night brightness `0%` inside the window gives a fully black frame. A synthetic tap wakes it (non-black again).
     - `10-shuffle.png` (optional): `sort_order = Shuffle` with 5 photos, then verify uploads mid-cycle don't restart the cycle (via logs or screenshots).
3. **Automated Screen Recordings (`scripts/record-demo.sh`):**
   - Use `ffmpeg -f x11grab -video_size 800x480 -i :99` to record a full scripted walkthrough: empty state -> web upload -> live reload -> slideshow crossfade -> touch/mouse swipe -> tap into gallery -> scroll -> tap photo back to slideshow.
   - Save recording to `test-artifacts/recordings/moldura-display-walkthrough.mp4`.
4. **Headless Browser E2E & Visual Tests (`tests/visual/`):**
   - Use Playwright (or Puppeteer/Chromium) against `moldura-web` at **mobile (`375×812`)** and **desktop (`1280×800`)** viewports:
     - Batch upload valid JPEG/PNG plus an invalid MP4 and a fake HEIC, then assert the thumbnails appear and the per-file errors (including the HEIC hint) are shown. Re-upload one JPEG and assert it is marked duplicate.
     - Open the lightbox preview, delete a photo, verify it is gone.
     - Open settings, change interval, brightness, night dimming, and **timezone**, save, reload, and assert the values persisted. Assert that a malformed `HH:MM` shows a field error.
     - With `MOLDURA_ADMIN_PIN` set: assert the PIN screen blocks the UI, a wrong PIN fails, and the right PIN unlocks it (`021`; skip automatically until `021` lands).
     - Assert the export link downloads a valid ZIP containing all photos (`021`; skip until it lands).
     - Capture screenshots at each step and record browser test video into `test-artifacts/recordings/`.

---

## Implementation Notes & Pitfalls

- `LIBGL_ALWAYS_SOFTWARE=1` (Mesa `llvmpipe`) enables full OpenGL 3.3 / GLES rendering inside headless CI containers with zero GPU hardware.
- Always clean up `Xvfb`, `ffmpeg`, `moldura-display`, and `moldura-web` PIDs in a bash `trap cleanup EXIT` so failed runs don't leave orphan processes.

---

## Acceptance Criteria

- [ ] `scripts/test-visual.sh` runs headlessly under `Xvfb`, captures all required display screenshots, and passes automated pixel/region assertions.
- [ ] `scripts/record-demo.sh` produces a playable MP4/WebM screen recording of the slideshow & gallery interactions.
- [ ] Headless browser E2E suite captures mobile & desktop screenshots + video and passes upload, rejection, delete, and settings assertions.
- [ ] All artifacts are written to `test-artifacts/` (never committed to git).

---

## Verification

```bash
./scripts/test-visual.sh
./scripts/record-demo.sh
ls -lh test-artifacts/screenshots/display/ test-artifacts/screenshots/web/ test-artifacts/recordings/
```
