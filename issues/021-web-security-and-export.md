# 021: Web Security Hardening and Photo Export

- **ID:** 021
- **Wave:** 3
- **Area:** Web (`moldura-web`)
- **Depends on:** 012
- **Blocks:** None
- **Owned paths:**
  - `crates/moldura-web/src/auth.rs`
  - `crates/moldura-web/src/export.rs`
  - `fuzz/` (`cargo-fuzz` targets, excluded from the workspace)
  - `docs/security.md`

---

## Goal

Make the LAN-exposed web server safe enough for a home appliance:
- an optional PIN
- protection against CSRF and DNS rebinding
- security headers
- brute-force throttling
- fuzzing of the untrusted image decoder

Also add a "download all photos" export, because the frame keeps only display-sized copies and reflashing erases them.

---

## Context & Interface Contracts

`012` merges `auth::layer(...)` (middleware) and `auth::router()`/`export::router()` (routes). `001` creates both as no-op stubs.

- **PIN** comes from `MOLDURA_ADMIN_PIN` (set via `ADMIN_PIN=` in `/boot/moldura.conf`, `008`/`014`). **If no PIN is set, the UI is open to the LAN.** This is the documented default; setup must stay frictionless.
- REST:
  - `GET /api/session` → `{ pin_required, authenticated }` (always reachable).
  - `POST /api/session` `{ pin }` → `204` + `Set-Cookie: moldura_session=...; HttpOnly; SameSite=Strict; Path=/; Max-Age=2592000`, or `401`, or `429` (throttled).
  - `DELETE /api/session` → logout.
  - `GET /api/export.zip`: a streamed ZIP of all photos.

---

## Requirements

1. **Session auth (when a PIN is set):**
   - Protects `/api/*` (except `GET`/`POST /api/session`), `/photos/*`, and `/thumbs/*`. Static UI assets stay public.
   - Cookie = HMAC-SHA256-signed `{issued_at, expiry}`. The key is a random 32-byte `/data/.session-key` (mode `0600`, created on first start), so sessions survive restarts. Rotating the PIN (changing `moldura.conf`) invalidates sessions: include a hash of the PIN in the HMAC input.
   - Compare the PIN in constant time. **Throttle per client IP:** 5 failures → exponential backoff (up to 15 min) → `429`.
2. **CSRF and DNS rebinding (always on, even with no PIN):**
   - **Host allow-list:** `<hostname>.local`, `<hostname>`, IP literals, `localhost`, and `192.168.4.1` (AP mode). Any other `Host` → `421`. This blocks DNS-rebinding attacks from malicious websites.
   - For state-changing methods (`POST`/`PUT`/`DELETE`): if `Origin` (or `Referer`, if `Origin` is absent) is present and its host isn't the request `Host` → `403`. Multipart `POST` is a CORS "simple request", so without this any website could upload to the frame.
3. **Security headers on every response:** `Content-Security-Policy: default-src 'self'; img-src 'self' blob: data:; frame-ancestors 'none'`, `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`.
4. **Export (`export.rs`):**
   - Stream a **store-only (no compression)** ZIP64 of `photos/` (the filenames, with the ZIP entry mtime = `taken_at`). It must not use a temp file and must stay memory-bounded. Skip files deleted mid-stream.
   - `Content-Disposition: attachment; filename="moldura-photos-<date>.zip"`.
5. **Fuzzing (`fuzz/`):** a `cargo-fuzz` target for `processor::process_upload` (from `003`) and for the multipart/filename parsing. Document how to run it, and add a nightly CI job (`018`).
6. **Documentation (`docs/security.md`):** cover these points:
   - The traffic is plain HTTP on the LAN; HTTPS isn't feasible for `.local` without a CA. A PIN can be sniffed on untrusted Wi-Fi.
   - How to set or rotate the PIN.
   - What the frame exposes.

---

## Acceptance Criteria

- [ ] With a PIN: unauthenticated `GET /api/photos`, `/thumbs/:id`, and `DELETE` return `401`. After `POST /api/session`, they succeed. Brute force returns `429`.
- [ ] Without a PIN: everything works, but a cross-origin `POST /api/photos` (with a foreign `Origin`) returns `403`, and a foreign `Host` returns `421`.
- [ ] CSP and security headers are present. The web UI (`007`) works under the CSP: no inline scripts or styles.
- [ ] `GET /api/export.zip` streams a valid ZIP of 1,000 photos with bounded memory. Unzipped, it matches `photos/`.
- [ ] Fuzz targets build and run for 60 s without crashes.

---

## Verification

```bash
cargo test -p moldura-web auth export
cargo +nightly fuzz run process_upload -- -max_total_time=60
```
