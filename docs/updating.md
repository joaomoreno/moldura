# OTA Updates (`tryboot` A/B)

Moldura updates the OS and applications over Wi-Fi or Ethernet using Raspberry Pi `tryboot` A/B slots, Ed25519-signed bundles, and automatic rollback. Photos on `/data` (`MOLDURA_DATA`) are never touched during an update.

## User Flow

1. **Automatic check & background download:**
   - Once the frame is connected to Wi-Fi/Ethernet and NTP has synced (`/run/moldura/time-synced`), `moldura-web` checks `<UPDATE_URL>/latest-<board>.json` (default `auto_check: true`).
   - Downloads stream to `/data/.tmp/update-<version>.mup.part` using HTTP `Range` requests, resuming automatically across Wi-Fi drops, restarts, or power cuts.
   - After verifying the SHA-256 and Ed25519 signature against `/etc/moldura/update.pub`, the bundle moves to `/data/update/downloaded/`.
2. **One-tap or automatic install:**
   - Tap **Install Update** in the web UI (`POST /api/update/install`), or enable `updates.auto_install` to install automatically during the configured night-dim window.
   - `S30moldura-updater` (root) picks up the bundle from `/data/update/pending/`, re-verifies the Ed25519 signature and image hashes, writes `boot.vfat` and `rootfs.squashfs` to the inactive slot (`B` or `A`) with read-back verification, then:
     - rewrites the new slot's `cmdline.txt` so `root=PARTUUID=…0004/0005` points at **that slot's** rootfs (bundles are built from `boot-a.vfat`),
     - copies `usercfg.txt` (display overlays) from the running slot,
     - arms `autoboot.txt` on `MOLDURA_CFG` with `[all] boot_partition=<current>` and `[tryboot] boot_partition=<new>` (remounting `/boot` read-write in place), and
     - restarts with `moldura-reboot "0 tryboot"`, which calls `reboot(2)` with `LINUX_REBOOT_CMD_RESTART2`. (BusyBox `reboot` drops its arguments, so it cannot set the tryboot flag.)
   - A power cut at any point before the reboot simply boots the current slot again.
3. **Trial boot & automatic rollback:**
   - On a `tryboot` boot, `S90moldura-commit` waits up to 90 s for `/run/moldura/data-status == ok`, a fresh `display.heartbeat`, and `GET http://127.0.0.1/api/status`.
   - If the frame was connected before the update, it also waits up to 120 s for `network.json` to reach `connected`.
   - If all checks pass, `S90moldura-commit` updates `autoboot.txt` on `MOLDURA_CFG` (`[all] boot_partition=` the new slot, `[tryboot]` the other one) and marks the update `committed`.
   - If any check fails or the device crashes/hangs, the hardware watchdog or reboot returns the Raspberry Pi to the previous committed slot (`rolled_back`), and that version is not auto-retried.
4. **Manual offline upload:**
   - Upload a `.mup` bundle from the web UI (`POST /api/update`). It streams to `/data/.tmp/`, undergoes the same Ed25519 and checksum verification, and becomes ready to install.

## Customizing `UPDATE_URL` (Self-Hosted Mirrors / Beta Channels)

Add `UPDATE_URL=` to `moldura.conf` on the `MOLDURA_CFG` partition:

```ini
UPDATE_URL=https://mirror.example.com/moldura
```

The signature in `latest-<board>.json.sig` and `manifest.sig` is the trust anchor; mirrors cannot forge updates without the Ed25519 private key.

## RPi4 EEPROM Requirement

`tryboot_a_b=1` in `autoboot.txt` requires a Raspberry Pi 4 bootloader EEPROM from **2021-12-02 or newer** (2022+ recommended). `moldura-update` reads the bootloader build time from `/proc/device-tree/chosen/bootloader/build-timestamp` and refuses to install (status `failed`, "Bootloader EEPROM too old for A/B updates") on older bootloaders instead of silently never switching slots. EEPROM updates cannot go through the OTA A/B path: run `sudo rpi-eeprom-update -a` from Raspberry Pi OS or flash the Raspberry Pi Imager bootloader image.

## Maintainer Release & Key Management

1. Generate an Ed25519 signing keypair:
   ```sh
   ./scripts/make-update-bundle.sh --keygen moldura-release
   ```
   Store `moldura-release.key` in your CI secret store and copy `moldura-release.pub` to `buildroot/board/moldura-rpi4/rootfs_overlay/etc/moldura/update.pub`.
2. Build and sign a `.mup` bundle and `latest-<board>.json` from Buildroot outputs:
   ```sh
   ./scripts/make-update-bundle.sh \
     --version 0.2.0 \
     --board rpi4 \
     --min-version 0.1.0 \
     --boot output/images/boot-a.vfat \
     --rootfs output/images/rootfs.squashfs \
     --key moldura-release.key \
     --out-dir output/ota
   ```
3. Publish `moldura-0.2.0-rpi4.mup`, `latest-rpi4.json`, and `latest-rpi4.json.sig` under `<UPDATE_URL>/`.
