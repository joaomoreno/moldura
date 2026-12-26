# 019: Safe OTA Updates over Wi-Fi (RPi `tryboot` A/B)

- **ID:** 019
- **Wave:** 4
- **Area:** Buildroot / OS + Web
- **Depends on:** 008, 012, 014, 018
- **Blocks:** None
- **Owned paths:**
  - `crates/moldura-web/src/update.rs`
  - `crates/moldura-web/src/update_client.rs` (online check + resumable download)
  - `buildroot/board/moldura-rpi4/rootfs_overlay/usr/sbin/moldura-update`
  - `buildroot/board/moldura-rpi4/rootfs_overlay/etc/init.d/S30moldura-updater` (privileged spool watcher)
  - `buildroot/board/moldura-rpi4/rootfs_overlay/etc/init.d/S90moldura-commit` (post-boot health check + commit)
  - `buildroot/board/moldura-rpi4/rootfs_overlay/etc/moldura/update.pub`
  - `scripts/make-update-bundle.sh`
  - `docs/updating.md`

---

## Goal

Let users update the OS and apps **over the frame's normal network connection (Wi-Fi or Ethernet)**, with no SD card removal, no reflash (which erases photos), and no computer needed. The frame:
1. checks an update feed over HTTPS
2. downloads the signed bundle in the background, resuming after Wi-Fi drops
3. writes it to the inactive A/B slot
4. trial-boots it with RPi `tryboot`
5. commits only after a successful health check, and otherwise rolls back automatically

Uploading a bundle manually from the web UI stays available as an offline fallback.

---

## Context & Interface Contracts

- Partition layout from `008`: `MOLDURA_CFG` (holds `autoboot.txt`), `BOOT_A`/`BOOT_B` (FAT), `ROOTFS_A`/`ROOTFS_B` (SquashFS), `MOLDURA_DATA`.
- **Bundle** (`moldura-<version>-<board>.mup`, a tar):
  - `manifest.json` (`version`, `board`, `min_version`, sha256 + size of each image)
  - `manifest.sig` (**ed25519** over the manifest; the public key is baked into `/etc/moldura/update.pub`, the private key lives only in a CI secret, `018`)
  - `boot.vfat`
  - `rootfs.squashfs`
- **Update feed** (published by `018`'s image workflow, e.g. as GitHub Release assets): `GET <UPDATE_URL>/<board>/latest.json` returns `{ version, url, size, sha256, notes, min_version, released_at }`, with `latest.json.sig` (ed25519) next to it.
  - `UPDATE_URL` defaults to a value baked in at build time (the project's release feed). It can be overridden with `UPDATE_URL=` in `/boot/moldura.conf` (`008`), e.g. for a self-hosted mirror or a beta channel.
  - **The signature is the trust anchor, not TLS.** A compromised mirror can't push code: it can only withhold updates.
- **Settings** (`AppConfig.updates`, `001`):
  - `auto_check: bool` (default `true`): check daily and download in the background.
  - `auto_install: bool` (default `false`): install automatically during the night window.
- **REST** (`update.rs`, served by `012`'s router):
  - `GET /api/update` → `{ current_version, slot, available: Option<{ version, notes, size }>, state, progress_pct, message, last_check_at, last_error }`
    - `state` is one of `"idle"|"checking"|"downloading"|"downloaded"|"verifying"|"installing"|"rebooting"|"trial"|"committed"|"rolled_back"|"failed"`.
  - `POST /api/update/check` → triggers a check now (`202`).
  - `POST /api/update/install` → installs the downloaded bundle, downloading it first if needed (`202`).
  - `POST /api/update` → **manual/offline** upload of a `.mup`. It streams to `/data/.tmp/` and then takes the same verify path.

---

## Requirements

1. **Online check (`update_client.rs`, inside unprivileged `moldura-web`):**
   - HTTP client: `reqwest` with **rustls + embedded `webpki-roots`**, so the rootfs needs no OpenSSL or `ca-certificates`.
   - **Only check once `/run/moldura/time-synced` exists.** TLS certificate validation fails with the RPi4's unsynced epoch clock.
   - Wait for `network.json` state `connected` (Wi-Fi or Ethernet). Never check in `setup_ap` mode.
   - Schedule: 2–10 min after the network connects, then every 24 h ± random jitter (so a fleet doesn't hit the server at once). Back off exponentially on errors.
   - Verify `latest.json.sig`. Ignore versions ≤ the current one, or below `min_version`, or for another `board`.
   - Send only the `User-Agent: moldura/<version> (<board>)`. No identifiers or telemetry.
2. **Resumable background download (built for flaky Wi-Fi):**
   - Before starting, check `storage.has_space_for(size)` (`002`). If there isn't room, set `failed` with the message "not enough free space for update".
   - Stream to `/data/.tmp/update-<version>.mup.part` using **HTTP `Range` resume**. Persist the progress so a Wi-Fi drop, a `moldura-web` restart, or a power cut continues where it stopped.
   - Throttle the download so it doesn't starve uploads or the display: `nice` already applies; also cap concurrency and avoid running during an active photo upload.
   - When complete: check the sha256 against `latest.json`, verify the bundle signature, rename to `/data/update/downloaded/`, and set state `downloaded`.
3. **Install trigger:** `POST /api/update/install` from the UI, or `auto_install` during the night-dim window (when the screen is likely off or dimmed). The bundle then moves into `/data/update/pending/`.
4. **Privilege separation:** `moldura-web` is unprivileged and only checks, downloads, and verifies. `S30moldura-updater` is a root shell loop that watches `/data/update/pending/` and runs `moldura-update`. That helper **re-verifies** the signature before writing anything.
5. **Install (`moldura-update`):**
   - Write `boot.vfat` and `rootfs.squashfs` to the **inactive** slot partitions, then `fsync` and verify by read-back hash.
   - Write status to `/data/update/status.json` (`moldura-web` relays it).
   - Then `reboot "0 tryboot"`. A power cut during this phase is harmless, because the active slot is untouched.
6. **Trial boot and commit (`S90moldura-commit`):**
   - During a `tryboot` boot, wait up to 90 s for these health checks: display heartbeat fresh, `GET http://127.0.0.1/api/status` OK, `data-status == ok`.
   - **Also check that the network still comes up:** if the frame was `connected` before the update, the trial build must reach `connected` within 120 s. A build that breaks Wi-Fi must never commit, because it would then be unable to fetch the fix.
   - **On success:** commit by updating `autoboot.txt` `boot_partition` on `MOLDURA_CFG`:
     - Remount `rw`, write a temp file, `fsync`, rename, `fsync` the dir, remount `ro`.
     - Keep this window tiny, and test power cuts during it.
   - **On failure, a crash, or a hang:** the watchdog or a power cut reboots the board, and the firmware falls back to the old committed slot. That is the automatic rollback. Record `rolled_back` and do not auto-retry the same version.
7. **Config compatibility:** `AppConfig` and the status JSON stay readable by both old and new versions (`001`: `serde(default)`, unknown fields ignored). No `/data` migrations without a versioned, idempotent step and a rollback plan.
8. **`scripts/make-update-bundle.sh`:** builds the bundle **and** the signed `latest.json` from Buildroot output. CI (`018`) runs it and publishes both.
9. **`docs/updating.md`:**
   - The user flow (automatic, one-tap, or manual upload) and the rollback behavior.
   - How to set `UPDATE_URL` for a mirror.
   - How maintainers create keys and publish releases.

---

## Implementation Notes & Pitfalls

- RPi `tryboot` + `autoboot.txt` `tryboot_a_b=1` needs a recent RPi4 EEPROM. Document the minimum version. An EEPROM update can't go through this path, so if one is ever needed, ship it as a separate, explicitly confirmed step.
- Each slot is about 300 MB (64 MB boot + 256 MB rootfs). Over typical home Wi-Fi this takes minutes. The UI must show progress and must not block anything else.
- QEMU (`017`) can't test the firmware's `tryboot`. Unit-test `moldura-update` against loop devices and test the commit logic with a mocked tryboot flag. The check, download, and resume logic is tested against a local HTTP server in `cargo test`.

---

## Acceptance Criteria

- [ ] With Wi-Fi connected and the time synced, the frame finds a newer signed release on the feed, downloads it in the background, and shows "update available / ready to install" in the web UI.
- [ ] Killing Wi-Fi (or `moldura-web`, or power) mid-download resumes from the last byte via `Range` and ends with a verified bundle.
- [ ] No check runs before `time-synced` or in `setup_ap` mode.
- [ ] Unsigned, tampered, wrong-board, or too-old feeds and bundles are rejected by `moldura-web` **and** by `moldura-update`.
- [ ] A good bundle installs to the inactive slot, trial-boots, passes the health and network checks, and commits.
- [ ] A bundle that breaks the display heartbeat **or Wi-Fi** rolls back automatically, and the failed version isn't retried automatically.
- [ ] A power cut at any point (download, write, trial, commit) leaves a bootable system with all photos intact (hardware checklist in `015`).
- [ ] Manual `.mup` upload still works offline.

---

## Verification

```bash
sh -n buildroot/board/moldura-rpi4/rootfs_overlay/usr/sbin/moldura-update
cargo test -p moldura-web update
scripts/make-update-bundle.sh --help
```
