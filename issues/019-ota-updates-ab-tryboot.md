# 019: Safe OTA Updates (RPi `tryboot` A/B)

- **ID:** 019
- **Wave:** 4
- **Area:** Buildroot / OS + Web
- **Depends on:** 008, 012, 014, 018
- **Blocks:** None
- **Owned paths:**
  - `crates/moldura-web/src/update.rs`
  - `buildroot/board/moldura-rpi4/rootfs_overlay/usr/sbin/moldura-update`
  - `buildroot/board/moldura-rpi4/rootfs_overlay/etc/init.d/S30moldura-updater` (privileged spool watcher)
  - `buildroot/board/moldura-rpi4/rootfs_overlay/etc/init.d/S90moldura-commit` (post-boot health check + commit)
  - `buildroot/board/moldura-rpi4/rootfs_overlay/etc/moldura/update.pub`
  - `scripts/make-update-bundle.sh`
  - `docs/updating.md`

---

## Goal

Let users update the OS and apps **without reflashing**, because reflashing erases every photo. The flow is: upload a signed bundle through the web UI → write it to the inactive A/B slot → trial boot with RPi `tryboot` → commit only after a successful health check. Otherwise the frame rolls back automatically.

---

## Context & Interface Contracts

- Partition layout from `008`: `MOLDURA_CFG` (holds `autoboot.txt`), `BOOT_A`/`BOOT_B` (FAT), `ROOTFS_A`/`ROOTFS_B` (SquashFS), `MOLDURA_DATA`.
- **Bundle** (`moldura-<version>.mup`, a tar):
  - `manifest.json` (`version`, `board`, sha256 of each image, minimum previous version)
  - `boot.vfat`
  - `rootfs.squashfs`
  - `manifest.sig`: an **ed25519** signature over the manifest. The public key is baked into `/etc/moldura/update.pub`. The private key is **never in the repo**; it lives in a CI secret (`018`).
- REST (`update.rs`, served by `012`'s router):
  - `GET /api/update` → `{ current_version, slot, state: "idle"|"uploading"|"verifying"|"installing"|"rebooting"|"trial"|"committed"|"rolled_back"|"failed", message }`
  - `POST /api/update`: streams the bundle to `/data/.tmp/` (checks `has_space_for` first), verifies the signature and hashes, then moves it into `/data/update/pending/`.

---

## Requirements

1. **Privilege separation:** `moldura-web` (unprivileged) only receives and verifies bundles. `S30moldura-updater` is a root shell loop that watches `/data/update/pending/` and runs `moldura-update`. That helper **re-verifies** the signature before writing anything.
2. **Install (`moldura-update`):**
   - Write `boot.vfat` and `rootfs.squashfs` to the **inactive** slot partitions, then `fsync` and verify by read-back hash.
   - Write status to `/data/update/status.json` (`moldura-web` relays it).
   - Then `reboot "0 tryboot"`. A power cut during this phase is harmless, because the active slot is untouched.
3. **Trial boot and commit (`S90moldura-commit`):**
   - During a `tryboot` boot (detect via `/proc/device-tree/chosen/bootloader/tryboot` or the firmware equivalent), wait up to 90 s for these health checks: display heartbeat fresh, `GET http://127.0.0.1/api/status` OK, `data-status == ok`.
   - **On success:** commit by updating `autoboot.txt` `boot_partition` on `MOLDURA_CFG` to the new slot:
     - Remount `rw`, write a temp file, `fsync`, rename, `fsync` the dir, remount `ro`.
     - Keep this window tiny, and test power cuts during it.
   - **On failure, a crash, or a hang:** the hardware watchdog or a power cut reboots the board, and the firmware falls back to the old committed slot. That is the automatic rollback. Record `rolled_back`.
4. **Config compatibility across versions:** `AppConfig` and the status JSON must stay readable by both the old and the new version (`001`: every field `#[serde(default)]`, unknown fields ignored), so rollback never corrupts settings. No `/data` layout migrations without a versioned, idempotent migration step and a rollback plan.
5. **`scripts/make-update-bundle.sh`:** builds the bundle from Buildroot output and signs it with a key passed via env or a file. CI (`018`) uses it.
6. **`docs/updating.md`:** the user flow, the rollback behavior, and how maintainers create keys and bundles.

---

## Implementation Notes & Pitfalls

- RPi `tryboot` + `autoboot.txt` `tryboot_a_b=1` needs a recent RPi4 EEPROM. Document the minimum version and how to update the EEPROM.
- Refuse downgrades below `manifest.min_version`, and refuse bundles for a different `board`.
- QEMU (`017`) can't test the firmware's `tryboot`. Unit-test `moldura-update` against loop devices, and test the commit logic with a mocked tryboot flag.

---

## Acceptance Criteria

- [ ] Unsigned, tampered, wrong-board, or too-old bundles are rejected by `moldura-web` **and** by `moldura-update`.
- [ ] A good bundle installs to the inactive slot, trial-boots, passes the health check, and commits.
- [ ] A bundle whose display never sends a heartbeat rolls back to the previous slot automatically.
- [ ] A power cut at any point (upload, write, trial, commit) leaves a bootable system with all photos intact (hardware checklist in `015`).

---

## Verification

```bash
sh -n buildroot/board/moldura-rpi4/rootfs_overlay/usr/sbin/moldura-update
cargo test -p moldura-web update
scripts/make-update-bundle.sh --help
```
