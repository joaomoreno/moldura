# Moldura Security Model

Moldura is a LAN-only digital photo frame appliance. It is designed to be simple to set up on a home network while protecting against untrusted web pages (CSRF, DNS rebinding), brute-force PIN guessing, and malformed image uploads.

---

## 1. What the Frame Exposes

When connected to Ethernet, Wi-Fi, or the onboarding hotspot (`192.168.4.1`), `moldura-web` listens on HTTP (port 80 on device, or `MOLDURA_HTTP_PORT`) and advertises `<hostname>.local` via mDNS:

- **Public static UI:** `/`, `/index.html`, `/app.js`, `/styles.css`, and other embedded frontend assets.
- **Session endpoints:** `GET /api/session`, `POST /api/session`, `DELETE /api/session`.
- **Protected endpoints (when a PIN is configured):**
  - Photo management: `GET /api/photos`, `POST /api/photos`, `DELETE /api/photos/:id`
  - Photo & thumbnail assets: `GET /photos/:id`, `GET /thumbs/:id`
  - Full-library export: `GET /api/export.zip`
  - Configuration & status: `GET /api/config`, `PUT /api/config`, `GET /api/status`
  - Wi-Fi & OTA updates: `/api/wifi*`, `/api/update*`

---

## 2. Plain HTTP on the LAN (Documented Limitation)

All traffic between your browser and Moldura uses **plain HTTP**:

- Validating HTTPS certificates for `.local` mDNS hostnames or arbitrary LAN IP addresses is not feasible without requiring users to install a custom Certificate Authority (CA) on every phone and laptop.
- **Implication:** Anyone who can passively sniff traffic on the same Wi-Fi network (for example, an open or untrusted public/guest Wi-Fi network) can observe uploaded photos, session cookies, and the `ADMIN_PIN` during login.
- **Recommendation:** Use Moldura only on a trusted home network (WPA2/WPA3). Do not expose port 80 of the frame to the public internet via router port forwarding.

---

## 3. Optional Admin PIN (`ADMIN_PIN`)

By default, no PIN is set and the web UI is open to anyone on the LAN.

### Setting or Rotating the PIN

1. Power off the frame and insert the SD card into a computer (or edit the `MOLDURA_CFG` partition).
2. Open `moldura.conf` on the `MOLDURA_CFG` (`BOOT`) FAT partition and add or update:
   ```ini
   ADMIN_PIN=your-secret-pin
   ```
   (`moldura-web` reads this via the `MOLDURA_ADMIN_PIN` environment variable.)
3. Remove `ADMIN_PIN=` or leave it empty to return to open LAN access.

### Session Cookies & Invalidation

- Logging in via `POST /api/session` with `{ "pin": "..." }` sets:
  ```text
  Set-Cookie: moldura_session=<issued>.<expiry>.<hmac>; HttpOnly; SameSite=Strict; Path=/; Max-Age=2592000
  ```
- The HMAC-SHA256 signing key is a random 32-byte secret stored in `/data/.session-key` (mode `0600`), generated atomically on first boot so sessions survive reboots.
- The HMAC input includes a SHA-256 hash of `MOLDURA_ADMIN_PIN`. **Rotating `ADMIN_PIN` in `moldura.conf` immediately invalidates all previously issued session cookies.**
- PIN comparison is constant-time over SHA-256 digests so timing attacks cannot reveal PIN length or characters.

### Brute-Force Throttling

- Failed `POST /api/session` attempts are tracked per client IP address.
- After **5 failed attempts**, exponential backoff is enforced (`15s`, `30s`, `60s`, ..., up to **15 minutes**), returning `429 Too Many Requests` with a `Retry-After` header.
- A successful login clears the failure counter for that IP.

---

## 4. Always-On Browser Protections (Even Without a PIN)

Even when no `ADMIN_PIN` is configured, `auth::layer` enforces:

1. **DNS Rebinding Protection (`Host` allow-list → `421`):**
   Only requests whose `Host` header matches `<hostname>.local`, `<hostname>`, `localhost`, or an IP literal (including `192.168.4.1` in AP mode) are accepted. Any other `Host` returns `421 Misdirected Request`.
2. **CSRF Protection (`Origin` / `Referer` check → `403`):**
   For state-changing methods (`POST`, `PUT`, `DELETE`, `PATCH`), if an `Origin` header (or `Referer` header when `Origin` is absent) is present and its host does not match the request `Host`, the server returns `403 Forbidden`. This blocks cross-site multipart form uploads and API mutations from malicious websites.
3. **Security Headers on Every Response:**
   - `Content-Security-Policy: default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; worker-src 'self'; img-src 'self' blob: data:; frame-ancestors 'none'`
   - `X-Content-Type-Options: nosniff`
   - `Referrer-Policy: no-referrer`

---

## 5. Photo Export (`GET /api/export.zip`)

`GET /api/export.zip` streams a **store-only (uncompressed) ZIP64** archive of `/data/photos/` directly to the client with bounded memory and no temporary file on disk. Each entry preserves its `taken_at` timestamp as its DOS mtime, and files deleted mid-stream are skipped cleanly.

---

## 6. Fuzzing the Image & Filename Parsers

Untrusted image uploads are decoded in `moldura_web::processor::process_upload`. Fuzz targets live in `fuzz/` (excluded from the main Cargo workspace):

```bash
cargo install cargo-fuzz
cargo +nightly fuzz run process_upload -- -max_total_time=60
cargo +nightly fuzz run filename_parse -- -max_total_time=60
```
