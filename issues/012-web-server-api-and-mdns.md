# 012: Web Server API and mDNS Responder (`moldura-web`)

- **ID:** 012
- **Wave:** 2
- **Area:** Web (`moldura-web`)
- **Depends on:** 002, 003, 007
- **Blocks:** 014, 015, 016
- **Owned paths:**
  - `crates/moldura-web/src/main.rs`
  - `crates/moldura-web/src/server.rs`
  - `crates/moldura-web/src/routes.rs`
  - `crates/moldura-web/src/mdns.rs`
  - `crates/moldura-web/Cargo.toml` (add `axum`, `tokio`, `rust-embed`, `mdns-sd`, `tower-http`)

---

## Goal

Implement the `moldura-web` daemon: an Axum HTTP server serving the embedded mobile-friendly web UI (`web/`), REST API endpoints for batch photo upload/listing/deletion and config/status, bounded upload & processing concurrency, and a pure-Rust mDNS responder advertising `http://moldura.local`.

---

## Context & Interface Contracts

Uses `PhotoStorage` (`002`), `process_upload` (`003`), and `web/` (`007`).

### REST Endpoints (`crates/moldura-web/src/routes.rs`)
- `GET /` and `GET /*` (static assets from `web/` via `rust-embed`, with proper `Content-Type` MIME types).
- `GET /api/photos?order=desc|asc` -> `200 OK` JSON array of `{ id, taken_at, width, height, url, thumb_url }`
- `POST /api/photos` -> multipart upload (`DefaultBodyLimit` raised e.g. to `64 MiB` per request); processes each file via `tokio::task::spawn_blocking` guarded by a `Semaphore` (max `2` concurrent resizes so RPi4 stays responsive and within RAM); commits atomically via `PhotoStorage::commit_photo`; returns `{ uploaded: [...], errors: [{ filename, reason }] }`.
- `DELETE /api/photos/:id` -> `204 No Content` (or `404` if missing).
- `GET /photos/:id` and `GET /thumbs/:id` -> streams `image/jpeg` with `Cache-Control: public, max-age=31536000, immutable`.
- `GET /api/config` -> `200 OK` `AppConfig` JSON.
- `PUT /api/config` -> validates & saves `AppConfig` atomically, returns `200 OK` updated `AppConfig`.
- `GET /api/status` -> `200 OK` `{ display, photo_count, storage_total_bytes, storage_free_bytes, uptime_secs, hostname }`.

---

## Requirements

1. **Target resolution lookup:** on each upload, resolve `DisplayInfo` from `PhotoStorage::read_display_info()` (`/run/moldura/display.json` -> `/data/display.json`), falling back to `MOLDURA_DEFAULT_SIZE` env var or `1920×1080`.
2. **mDNS responder (`mdns.rs`):**
   - Pure-Rust (`mdns-sd` crate, no Avahi/D-Bus needed).
   - Advertise `_http._tcp.local.` on the configured port (default `80` in production via `MOLDURA_HTTP_PORT`, `8080` in dev) with hostname `moldura.local.` (configurable via `MOLDURA_HOSTNAME`).
   - Gracefully handle network interface changes or disabled mDNS (`MOLDURA_DISABLE_MDNS=1` for tests).
3. **Startup recovery:** call `storage.ensure_dirs()` and `storage.recover_and_cleanup()` on startup (safe even if `moldura-display` also ran it).
4. **Clean shutdown:** handle `SIGTERM`/`SIGINT` to unregister mDNS and drain HTTP connections.

---

## Implementation Notes & Pitfalls

- `GET /photos/:id` and `GET /thumbs/:id` must validate `:id` using `PhotoId::parse` before touching the filesystem (no path traversal).
- Keep `mdns` non-fatal: if UDP multicast isn't available (e.g. inside a restricted container or before Wi-Fi gets an IP), log a warning and retry/continue serving HTTP.
- Make `build_router(state)` public/reusable from integration tests (`015`).

---

## Acceptance Criteria

- [ ] Embedded `web/` assets serve cleanly at `/` with `text/html`, `text/css`, `application/javascript`.
- [ ] `POST /api/photos` accepts valid JPEG/PNG/WebP, rejects videos in `errors[]` without failing valid files in the same batch, and persists to `/data/photos` + `/data/thumbs`.
- [ ] `DELETE /api/photos/:id` removes photo and thumb and returns `404` on subsequent delete/GET.
- [ ] `GET /api/config` and `PUT /api/config` persist and validate `AppConfig`.
- [ ] HTTP integration tests pass using `tower::ServiceExt::oneshot` or an ephemeral TCP listener.

---

## Verification

```bash
cargo test -p moldura-web
cargo clippy -p moldura-web --all-targets -- -D warnings
```
