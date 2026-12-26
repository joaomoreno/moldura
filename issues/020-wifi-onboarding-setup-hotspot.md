# 020: Wi-Fi Onboarding (Setup Hotspot + Captive Setup Page)

- **ID:** 020
- **Wave:** 3
- **Area:** Buildroot / OS + Web
- **Depends on:** 008, 012
- **Blocks:** None
- **Owned paths:**
  - `buildroot/board/moldura-rpi4/rootfs_overlay/usr/libexec/moldura/ap-fallback`
  - `buildroot/board/moldura-rpi4/rootfs_overlay/etc/moldura/ap/` (`hostapd.conf.in`, `dnsmasq.conf`)
  - `buildroot/configs/moldura_rpi4_defconfig` (append only: `BR2_PACKAGE_HOSTAPD=y`, `BR2_PACKAGE_DNSMASQ=y`)
  - `crates/moldura-web/src/setup.rs`

---

## Goal

A non-technical user should be able to put a new frame on Wi-Fi **without removing the SD card**. When no network is configured, or the configured one fails, the frame opens its own setup hotspot and shows the hotspot's name and password (and a QR code) on screen. Joining the hotspot opens a captive setup page where the user picks their Wi-Fi.

---

## Context & Interface Contracts

- `network-up` (`008`) runs `ap-fallback` when the network stays `unconfigured`/`failed` for more than 2 minutes. Ethernet with a link counts as configured.
- `NetworkStatus` (`001`) state `setup_ap` with `ap: { ssid, password }`. `moldura-display` (`009`) shows the setup instructions, the SSID, the password, and a `WIFI:T:WPA;S:<ssid>;P:<pw>;;` **QR code** on the empty-state and status overlay.
- Wi-Fi credentials from the web flow are stored in **`/data/wifi.conf`** (ext4, written atomically by `moldura-web` as the single writer). `/boot/wifi.conf`, if present, **overrides** it.
- REST (`setup.rs`, served by `012`'s router):
  - `GET /api/wifi` → `{ source: "boot"|"data"|"none", ssid, country, state }`
  - `GET /api/wifi/scan` → `[{ ssid, signal, secure }]` (read from `/run/moldura/wifi-scan.json`)
  - `PUT /api/wifi` `{ ssid, psk, country }` → validate → `atomic_write(/data/wifi.conf)` → `204`
  - Captive-portal probes (`/generate_204`, `/hotspot-detect.html`, `/connecttest.txt`, `/ncsi.txt`) → redirect to `/` **only while in `setup_ap`** mode.

---

## Requirements

1. **`ap-fallback` (root):**
   - Before starting the AP, scan with `iw dev wlan0 scan` and write `/run/moldura/wifi-scan.json`, so the unprivileged `moldura-web` never needs `CAP_NET_ADMIN`.
   - Start `hostapd` with SSID `Moldura-<last4 of MAC>` and a **random 8-word-ish WPA2 passphrase generated each time** (shown on screen, never fixed or printed on a label). Start `dnsmasq` with DHCP on `192.168.4.0/24` and wildcard DNS to `192.168.4.1`.
   - Write `network.json` (`setup_ap`, `ap`).
   - Watch `/data/wifi.conf` (poll every 2 s). When it changes, tear down the AP and hand back to `network-up`. If the new network fails, return to the AP after the 2-minute timeout.
   - Rescan every 60 s while the AP is up, if the driver allows it.
2. **`setup.rs`:** the endpoints above. Validate the SSID (1–32 bytes), the PSK (8–63 chars or 64 hex), and the country (ISO 3166 alpha-2). If an `ADMIN_PIN` is set, the endpoints are protected by `021` like everything else.
3. **UI:** owned by `007`. It shows the Wi-Fi section first when `network.state == setup_ap`.

---

## Implementation Notes & Pitfalls

- The single-radio brcmfmac can't reliably scan while acting as an AP, so scan before starting the AP and cache the results.
- Never write `/boot/wifi.conf` from software, because FAT is not power-loss safe. Software only writes `/data/wifi.conf`.
- The AP must never start while Ethernet has a link, or while a working Wi-Fi connection exists.

---

## Acceptance Criteria

- [ ] A fresh frame with no `wifi.conf` and no Ethernet shows the hotspot SSID, password, and QR code within about 2 minutes.
- [ ] Joining the hotspot opens the captive setup page on iOS and Android. Choosing a network connects, and the screen then shows `http://<hostname>.local` + the IP.
- [ ] A wrong password returns to hotspot mode after the timeout, with the error surfaced in `GET /api/wifi`.
- [ ] `moldura-web` stays unprivileged throughout.

---

## Verification

```bash
sh -n buildroot/board/moldura-rpi4/rootfs_overlay/usr/libexec/moldura/ap-fallback
cargo test -p moldura-web setup
```
- Hardware checklist entry in `docs/hardware-verification.md` (`015`).
