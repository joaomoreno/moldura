# 007: Web Frontend UI

- **ID:** 007
- **Wave:** 1
- **Area:** Web UI (`web/`)
- **Depends on:** 001 (API contract only)
- **Blocks:** 012
- **Owned paths:**
  - `web/index.html`
  - `web/styles.css`
  - `web/app.js`

---

## Goal

Build a fast, zero-build, mobile-first web interface (embedded into `moldura-web` in `012`) for uploading photos from a phone or computer, browsing/deleting hosted photos, and configuring slideshow & brightness settings.

---

## Context & Interface Contracts

Must talk exclusively to the REST API defined in `issues/README.md`:
- `GET /api/photos?order=desc|asc` -> `[{ id, taken_at, width, height, url, thumb_url }]`
- `POST /api/photos` -> multipart form (`files` field, plus optional `last_modified` JSON/form field); returns `{ uploaded: [...], errors: [{ filename, reason }] }`
- `DELETE /api/photos/:id` -> `204 No Content`
- `GET /api/config` & `PUT /api/config` -> `{ slideshow_interval_secs, sort_order, brightness_pct, night_dim: { enabled, start_hhmm, end_hhmm, brightness_pct } }`
- `GET /api/status` -> `{ display: { width, height, rotation_deg }, photo_count, storage_total_bytes, storage_free_bytes, uptime_secs, hostname }`

---

## Requirements

1. **Zero build step:** Pure HTML5, CSS3, and modern vanilla ES modules (`web/index.html`, `web/styles.css`, `web/app.js`) so `rust-embed` can bundle `web/` directly with zero Node/npm toolchain.
2. **Batch photo upload:**
   - Mobile-friendly tap-to-select (`<input type="file" multiple accept="image/jpeg,image/png,image/webp">`) + desktop drag-and-drop dropzone.
   - Upload in small batches or sequential `XMLHttpRequest` / `fetch` chunks so progress bar updates smoothly per file and doesn't overwhelm RPi4 RAM on 50-photo phone selections.
   - Display clear per-file upload status and any rejected-file error reasons returned by the server (e.g., if a user accidentally picks a video).
3. **Photo gallery & management:**
   - Responsive thumbnail grid (`loading="lazy"`) using `thumb_url`.
   - Tap/click a thumbnail to open a lightweight lightbox preview (`url`), with a Delete button (confirm before deleting) and photo metadata (`taken_at`, dimensions).
   - Optional multi-select mode for batch deleting multiple photos.
4. **Settings & status drawer/tab:**
   - Display status: detected screen resolution (`W×H`), photo count, free storage space.
   - Controls: slideshow interval (seconds), sort order (`NewestFirst`, `OldestFirst`, `Shuffle`), brightness slider (`5–100%`), night-time dimming toggle + start/end `HH:MM` + night brightness.
   - Save button / debounced `PUT /api/config` with clear saved/error toast feedback.

---

## Implementation Notes & Pitfalls

- No external CDN dependencies (fonts, icons, Tailwind, React, etc.)! The frame may run on an isolated home LAN without internet access, so everything must be 100% self-contained in `web/`.
- Use inline SVGs for icons (upload, trash, settings, close).
- Ensure touch targets are >= `44×44px` for comfortable phone usage.

---

## Acceptance Criteria

- [ ] Works offline/LAN-only with zero external network requests.
- [ ] Mobile viewport (`375px` wide) and desktop viewport (`1280px` wide) both render cleanly without horizontal overflow.
- [ ] Batch upload handles both accepted photos and server-reported rejected files gracefully.
- [ ] Gallery lazy-loads thumbnails, supports lightbox preview and delete, and updates immediately after upload/delete.
- [ ] Settings UI loads and saves `AppConfig` and displays `GET /api/status` info.

---

## Verification

- Serve `web/` locally or via a mock API server (or once `012` lands) and test upload, gallery, delete, and settings flows in desktop & mobile responsive viewports.
