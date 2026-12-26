# 007: Web Frontend UI

- **ID:** 007
- **Wave:** 1
- **Area:** Web UI (`web/`)
- **Depends on:** 001 (API contract only)
- **Blocks:** 012
- **Owned paths:**
  - `web/index.html`
  - `web/styles.css`
  - `web/app.js` (may be split into further ES modules under `web/`, e.g. `web/settings.js`)

---

## Goal

Build a fast, zero-build, mobile-first web interface (embedded into `moldura-web` in `012`). It covers:
- uploading photos from a phone or computer
- browsing and deleting hosted photos
- configuring slideshow, brightness, night dimming, and timezone
- exporting photos, unlocking with an optional PIN, configuring Wi-Fi, and installing updates

**This issue owns all web UI**, including the screens for endpoints implemented later (`019`, `020`, `021`), so those issues never touch `web/` in parallel.

---

## Context & Interface Contracts

Talks exclusively to the REST API in `issues/README.md`:
- `GET /api/photos?order=desc|asc`, `POST /api/photos`, `DELETE /api/photos/:id`
- `GET`/`PUT /api/config`, `GET /api/status`
- `GET`/`POST /api/session`: optional PIN (`021`)
- `GET /api/export.zip` (`021`)
- `GET /api/wifi`, `GET /api/wifi/scan`, `PUT /api/wifi` (`020`)
- `GET /api/update`, `POST /api/update/check`, `POST /api/update/install`, `POST /api/update` (manual upload) (`019`)

Endpoints from later issues may return `404` until those issues land. **Feature-detect** them and hide the matching UI sections instead of showing errors.

---

## Requirements

1. **Zero build step:** pure HTML5, CSS3, and vanilla ES modules, embedded as-is by `rust-embed`. No Node or npm.
2. **Batch photo upload:**
   - Tap-to-select (`<input type="file" multiple accept="image/jpeg,image/png,image/webp">`) plus a desktop drag-and-drop zone. The restricted `accept` list makes iOS Safari transcode HEIC to JPEG automatically.
   - Upload **one file per request, sequentially** (or 2 in parallel on desktop) with a per-file progress bar. For each file, send `last_modified` (from `File.lastModified`) and `client_now` (`new Date().toISOString()`). These matter when the frame's clock isn't synced yet (`003`).
   - Show a clear status per file: uploaded, **duplicate (already on frame)**, or rejected with the server's reason (video, HEIC hint, too large, **storage full**). Stop the batch early on `"storage full"`.
3. **Photo gallery and management:** responsive thumbnail grid (`loading="lazy"`, `thumb_url`). A lightbox shows `url`, `taken_at` in the frame's timezone, the dimensions, and a delete button with confirmation. Optional multi-select batch delete.
4. **Settings and status:**
   - **Status:** screen resolution (with a warning banner when `display_known == false`: *"Display not detected yet; photos uploaded now are sized for 1920×1080"*), photo count, free storage, hostname, IP, network state, data status (show `readonly`/`failed` prominently), time-synced, and version.
   - **Controls:** slideshow interval, sort order (`NewestFirst`, `OldestFirst`, `Shuffle`), brightness (`5–100%`), and night dimming (toggle, start/end `HH:MM`, night brightness `0–100%`, where **0 = screen off**).
   - **Timezone:** a selector pre-filled from `Intl.DateTimeFormat().resolvedOptions().timeZone`. If the saved config still has the default `UTC` and the browser's zone differs, offer to set it.
   - Save with a debounced `PUT /api/config` and show a toast. Display `400` errors next to the field.
5. **PIN unlock (`021`):** if `GET /api/session` reports `pin_required && !authenticated`, show a PIN screen before anything else. Retry after any `401`.
6. **Export (`021`):** a "Download all photos (.zip)" link, with a note that the frame stores display-sized copies, not the originals, and is **not a backup**.
7. **Wi-Fi (`020`):** show the current network. Scan and pick an SSID, enter a password and country, then save. Explain that a `wifi.conf` on the SD card's boot partition overrides this setting.
8. **Update (`019`), over Wi-Fi by default:**
   - Show the current version and the last check time.
   - **"Check for updates"** button. When an update is available, show its version, release notes, and size.
   - Background download progress. **"Install now"** button with a warning that the frame will reboot (about 1 min).
   - Show the status: checking → downloading → verifying → installing → rebooting → done, or rolled back with a reason.
   - Toggles for `updates.auto_check` and `updates.auto_install` (installs at night).
   - A collapsed "Manual update" option to upload a `.mup` file offline.

---

## Implementation Notes & Pitfalls

- No external CDN dependencies (fonts, icons, frameworks). The frame may run on a LAN without internet.
- Inline SVG icons. Touch targets ≥ `44×44px`.
- All requests are same-origin and rely on the session cookie (`SameSite=Strict`). Never put the PIN in URLs or `localStorage`.
- The UI must work under `021`'s CSP (`default-src 'self'`): **no inline `<script>`, no inline `style="..."` attributes, and no `on*=` handler attributes.** Put all JS in modules and all CSS in `styles.css`. Use classes or `element.style` from JS.

---

## Acceptance Criteria

- [ ] Works offline / LAN-only with zero external network requests.
- [ ] Mobile (`375px`) and desktop (`1280px`) viewports render without horizontal overflow.
- [ ] Batch upload shows uploaded, duplicate, and rejected (including HEIC and storage-full) states per file and sends `last_modified` and `client_now`.
- [ ] Gallery lazy-loads, previews, deletes, and refreshes after upload or delete.
- [ ] Settings load and save `AppConfig` including `timezone`, show field-level `400` errors, and display all `/api/status` fields.
- [ ] PIN, export, Wi-Fi, and update sections feature-detect and hide cleanly when their endpoints return `404`.

---

## Verification

- Serve `web/` against a mock API (or `012` once it lands) and test upload, gallery, delete, settings, PIN, export, Wi-Fi, and update flows in desktop and mobile viewports. `016` automates this.
