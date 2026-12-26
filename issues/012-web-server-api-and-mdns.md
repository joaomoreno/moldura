# 012: Web Server API and mDNS Responder (`moldura-web`)

- **ID:** 012
- **Wave:** 2
- **Area:** Web (`moldura-web`)
- **Depends on:** 002, 003, 007
- **Blocks:** 014, 015, 016, 019, 020, 021
- **Owned paths:**
  - `crates/moldura-web/src/server.rs`
  - `crates/moldura-web/src/routes.rs`
  - `crates/moldura-web/src/mdns.rs`
  - `crates/moldura-web/src/main.rs` (thin wrapper: parse env, call `moldura_web::run()`)

---

## Goal

Implement the `moldura-web` daemon. It is an Axum HTTP server that serves the embedded web UI (`web/`) and the REST endpoints for upload, listing, deletion, config, and status. Uploads stream to disk with bounded processing concurrency. The daemon also runs a pure-Rust mDNS responder that advertises `http://<hostname>.local`.

---

## Context & Interface Contracts

Uses `PhotoStorage`, `WriterLock`, and `PhotoIndex` (`002`), `process_upload` (`003`), and `web/` (`007`). It also merges the router fragments and middleware from `auth.rs`/`export.rs` (`021`), `update.rs` (`019`), and `setup.rs` (`020`). `001` creates these as stubs that return an empty `Router` or a no-op layer, so this issue wires them in once and the owning issues never touch `server.rs`.

### Library API (`crates/moldura-web/src/lib.rs` re-exports)
- `pub struct WebState { storage, paths, upload_semaphore, started_at, hostname, ... }`
- `pub fn build_router(state: WebState) -> Router`: reusable from `crates/moldura-e2e` (`015`) and `016`.
- `pub async fn run(cfg: WebConfig) -> anyhow::Result<()>`

### REST Endpoints (`routes.rs`), which must match `issues/README.md`
- `GET /` and `GET /*`: static assets from `web/` via `rust-embed`, with correct MIME types.
- `GET /api/photos?order=desc|asc`
- `POST /api/photos`: multipart (`files[]`, optional `last_modified[]`, optional `client_now`). Each file returns either `uploaded[]` entries (`{ ..., duplicate: bool }`) or `errors[]` entries (`{ filename, reason }`).
- `DELETE /api/photos/:id` returns `204` or `404`.
- `GET /photos/:id` and `GET /thumbs/:id`: `image/jpeg`, `Cache-Control: public, max-age=31536000, immutable`. IDs are content hashes, so the content behind a URL never changes.
- `GET /api/config` and `PUT /api/config`: numeric values are clamped; malformed `HH:MM`, unknown `timezone`, or bad types return `400 { error }`.
- `GET /api/status` returns `{ display, display_known, photo_count, storage_total_bytes, storage_free_bytes, uptime_secs, hostname, network, data_status, time_synced, version }`.

---

## Requirements

1. **Single writer:** at startup, run `storage.ensure_dirs()` then `acquire_writer_lock()`. If the lock is held, exit with an error and let the supervisor retry. Then run `recover_and_cleanup(&lock)`. Keep the lock for the whole process lifetime and pass it to `commit_photo`, `delete_photo`, and `save_config`.
2. **Streaming, memory-bounded uploads:**
   - Stream each multipart field to `<data>/.tmp/upload-<uuid>.part` instead of buffering it in RAM. Enforce a **per-file limit (`50 MiB`)** and a per-request limit (`DefaultBodyLimit`, e.g. `512 MiB`).
   - Before streaming each file, check `storage.has_space_for(content_length or per-file limit)`. If there isn't room, add an `errors[]` entry with the reason `"storage full"` and skip the file.
   - Compute `PhotoId::from_content` while streaming. **Dedup:** if `find_by_id` hits, skip processing and return the existing photo with `duplicate: true`.
   - Run `process_upload` in `spawn_blocking`, guarded by a `Semaphore` (max `1` on RPi4 models with ≤ 2 GB RAM, `2` otherwise, read from `/proc/meminfo`). Delete the staging file afterwards.
3. **Target resolution:** read `DisplayInfo` from `read_display_info()`. If it is missing, fall back to `MOLDURA_DEFAULT_SIZE` or `1920×1080`. `display_known` in `/api/status` tells the UI whether the fallback was used.
4. **Time fallback inputs for `003`:** pass `last_modified`, `client_now`, `time_synced` (from the marker file), and the configured `timezone`.
5. **mDNS (`mdns.rs`):** use pure-Rust `mdns-sd`. Advertise `_http._tcp.local.` on `MOLDURA_HTTP_PORT` (default `80` in production, `8080` in dev) as `<MOLDURA_HOSTNAME>.local.` (default `moldura`, configurable through `/boot/moldura.conf`; see `008`). Make it non-fatal: if multicast isn't available yet, log a warning, retry on `network.json` changes, and keep serving HTTP. Set `MOLDURA_DISABLE_MDNS=1` in tests.
6. **Clean shutdown:** on `SIGTERM`/`SIGINT`, unregister mDNS and drain connections.

---

## Implementation Notes & Pitfalls

- Validate `:id` with `PhotoId::parse` before touching the filesystem.
- `moldura-web` runs as an **unprivileged user** (`014`), never as root, because it decodes untrusted images. Binding port 80 works through `net.ipv4.ip_unprivileged_port_start=80` (`008`).
- Keep handlers thin. Move testable logic into plain functions that take `&PhotoStorage`.

---

## Acceptance Criteria

- [ ] Embedded `web/` assets are served with `text/html`, `text/css`, and `application/javascript`.
- [ ] `POST /api/photos` accepts JPEG/PNG/WebP. In the same batch, it rejects videos and HEIC in `errors[]`, reports duplicates with `duplicate: true`, and returns `"storage full"` when below headroom.
- [ ] Peak RSS while uploading a 40 MB JPEG stays bounded, because the body is streamed to disk rather than buffered.
- [ ] A second `moldura-web` instance against the same data dir refuses to start (writer lock).
- [ ] `DELETE /api/photos/:id` removes the photo and thumb, and later calls return `404`.
- [ ] `PUT /api/config` clamps out-of-range numbers and returns `400` for malformed `HH:MM` or an unknown timezone.
- [ ] HTTP integration tests pass via `tower::ServiceExt::oneshot` or an ephemeral TCP listener.

---

## Verification

```bash
cargo test -p moldura-web
cargo clippy -p moldura-web --all-targets -- -D warnings
```
