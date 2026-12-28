# Building, Flashing, and Setting Up Moldura

This guide covers building the Raspberry Pi 4 image, flashing it to a **USB stick** (with RPi4 USB boot enabled) or **microSD card**, configuring Wi-Fi and display options, and recovering the data partition.

---

## 1. Prerequisites

On a Linux build host (x86_64 or aarch64), install the standard Buildroot build dependencies:

- `bash`, `bc`, `binutils`, `build-essential`, `bzip2`, `cpio`, `curl`, `file`, `g++`, `gcc`, `git`, `gzip`, `make`, `patch`, `perl`, `python3`, `rsync`, `sed`, `tar`, `unzip`, `wget`, `xz-utils`
- `ncurses-dev` (only if using `make menuconfig`)
- `shellcheck` (for linting init and helper scripts)

---

## 2. Building the Image

### Quick build (recommended)

```sh
./scripts/build-image.sh rpi4
```

This fetches the pinned Buildroot release into `buildroot-src/`, configures `moldura_rpi4_defconfig`, and writes the output image to `output/rpi4/images/sdcard.img`.

Optional environment variables:

- `BR2_DL_DIR=/path/to/dl` — reuse Buildroot source/cargo download cache across builds
- `BR2_CCACHE_DIR=/path/to/ccache` — enable `ccache`
- `JOBS=$(nproc)` — parallel `make` jobs

### Manual Buildroot invocation

```sh
./scripts/fetch-buildroot.sh
make -C buildroot-src O=output/rpi4 BR2_EXTERNAL="$PWD/buildroot" moldura_rpi4_defconfig
make -C buildroot-src O=output/rpi4 BR2_EXTERNAL="$PWD/buildroot"
```

---

## 3. Flashing `sdcard.img`

> **Warning: Reflashing erases all photos.**
> Flashing `sdcard.img` overwrites the entire USB stick or SD card, including the `MOLDURA_DATA` partition where your uploaded photos and thumbnails live.
>
> - To back up or migrate photos before reflashing, download a ZIP archive from the web UI (**Export**).
> - To upgrade Moldura on an already-running frame without losing photos, use the built-in **OTA update** feature instead of reflashing.

Flash `output/rpi4/images/sdcard.img` to your USB stick or microSD card (replace `/dev/sdX` with your actual target block device):

```sh
sudo dd if=output/rpi4/images/sdcard.img of=/dev/sdX bs=4M conv=fsync status=progress
sync
```

You can also use Raspberry Pi Imager ("Use custom" image) or `bmaptool`.

### Automated Deploy on macOS (USB stick or SD card)

Use the single-command macOS deploy script to download the latest GitHub Release (or GitHub Actions build artifact), verify its SHA-256 checksum, flash an external USB drive or SD card, and optionally pre-configure Wi-Fi and hostname:

```sh
# Download latest release and interactively pick an external USB drive or SD card
./scripts/deploy-macos.sh

# Download a specific tag and pre-configure Wi-Fi + hostname (repeat --wifi-ssid/--wifi-psk for multiple networks)
./scripts/deploy-macos.sh --tag v0.1.0 --hostname livingroom --wifi-ssid MyWiFi --wifi-psk MyPassword --wifi-country US

# Download directly from the latest successful GitHub Actions build (requires `gh`)
./scripts/deploy-macos.sh --from-actions

# Flash a local .img or .img.xz file
./scripts/deploy-macos.sh path/to/sdcard.img.xz
# (or equivalently: ./scripts/deploy-macos.sh --image path/to/sdcard.img.xz)
```

> **Note:** Do not leave two Moldura-flashed drives (for example, both an SD card and a USB stick) attached to the Pi at the same time—they share the same partition labels and `PARTUUID`s.

---

## 4. Configuration (`MOLDURA_CFG` Partition)

After flashing, re-insert the USB stick or SD card into your computer. The first FAT16 partition is labeled **`MOLDURA_CFG`** (mounted read-only at `/boot` at runtime) and contains `moldura.conf`, `wifi.conf`, `autoboot.txt` (A/B slot selector, do not edit), and `README.txt`. Display/boot settings (`config.txt`, `usercfg.txt`) live on the **`BOOT_A`** partition instead; see [Display Configuration](#5-display-configuration-usercfgtxt).

### `moldura.conf`

Edit `moldura.conf` (`KEY=VALUE` format; UTF-8 BOM and CRLF line endings are tolerated):

```ini
# Hostname for mDNS (<hostname>.local); must be unique per frame on a LAN
HOSTNAME=moldura

# Display rotation in degrees: 0, 90, 180, or 270
ROTATION=0

# Optional PIN to protect the web UI
#ADMIN_PIN=1234

# Optional override for the OTA update feed URL
#UPDATE_URL=

# Cap for the automatically chosen display mode (WIDTHxHEIGHT or native)
#MAX_RESOLUTION=1920x1200
```

- **`HOSTNAME`**: Sets the system hostname and mDNS address (`http://<hostname>.local`). Use unique hostnames if you run multiple frames on the same network.
- **`ROTATION`**: Rotates the slideshow output (`0`, `90`, `180`, `270`) for portrait or inverted mounting.
- **`ADMIN_PIN`**: When set, protects administrative and upload endpoints in the web UI.
- **`MAX_RESOLUTION`**: The frame uses the screen's preferred mode unless it has more pixels than this cap (default `1920x1200`, compared by pixel count so portrait panels are unaffected). 4K TVs are therefore driven at 1080p, which keeps the Pi 4 GPU smooth. Set `native` to always use the preferred mode.

### `wifi.conf`

- **Ethernet** works automatically via DHCP with no configuration.
- For **Wi-Fi**, uncomment and fill in one or more networks in `wifi.conf` (listed in priority order; leave `PSK` empty or omit it for an open network):

```ini
COUNTRY=US

SSID=MyWiFiNetwork
PSK=MyWiFiPassword

SSID=BackupOrParentsWiFi
PSK=SecondWiFiPassword
```

Moldura connects automatically to the highest-priority configured network in range. Additional networks can also be added, reordered, or removed from the **System → Wi-Fi** section of the web UI (stored in `/data/wifi.conf`). Networks listed in `/boot/wifi.conf` are merged ahead of `/data/wifi.conf` and take precedence for matching SSIDs or `COUNTRY`.

If no Wi-Fi networks are configured (or none are in range) and Ethernet is not connected, Moldura starts a temporary **Wi-Fi setup hotspot** after a short timeout and displays a QR code and instructions on screen so you can configure Wi-Fi from your phone.

---

## 5. Display Configuration (`usercfg.txt`)

The Raspberry Pi firmware reads `config.txt` from the active boot slot (**`BOOT_A`**, or `BOOT_B` after an update), not from `MOLDURA_CFG`. `config.txt` is replaced by every OTA update, so put your own settings in **`usercfg.txt`** on the same partition: it is included at the end of `config.txt`, and OTA updates copy it from the running slot to the new slot.

- **HDMI (default):** Works out of the box with `dtoverlay=vc4-kms-v3d,cma-256`. If the frame boots before your TV/monitor powers on, the display is picked up automatically when it appears; for panels that never report hotplug, uncomment `hdmi_force_hotplug=1` in `usercfg.txt`.
- **Original Raspberry Pi 7" DSI touch display:** detected automatically (`display_auto_detect=1`). If not, uncomment `dtoverlay=vc4-kms-dsi-7inch` in `usercfg.txt`.
- **Raspberry Pi Touch Display 2:** uncomment `dtoverlay=vc4-kms-dsi-ili9881-7inch` (or `-5inch`) in `usercfg.txt`.
- **USB-touch HDMI panels:** need no overlay; touch is handled by the HID multitouch driver.
- **Portrait mounting:** Set `ROTATION=90` or `ROTATION=270` in `moldura.conf` (touch input is rotated to match).
- **Brightness:** DSI panels with a backlight are dimmed in hardware; HDMI screens use a software overlay and DPMS screen-off at 0%.

---

## 6. Reaching the Frame

Once booted and connected to your network, open the web UI from any phone or computer on the same LAN:

- By mDNS hostname: `http://<hostname>.local` (default: `http://moldura.local`)
- Or by IP address: check the **IP address shown on the frame screen** (or in your router's DHCP leases) and open `http://<ip>/`.

If Wi-Fi is not configured or cannot connect, connect to the fallback hotspot shown on screen and follow the captive setup page.

---

## 7. Boot Time & Recommended RPi4 EEPROM Settings

For fastest boot on Raspberry Pi 4, configure the bootloader EEPROM to skip unnecessary network/PXE probes and try only the storage device(s) you use. (`BOOT_ORDER` is read right-to-left: `1` = SD card, `4` = USB mass storage, `f` = restart.)

1. Check or update EEPROM config on a Pi OS environment with `sudo rpi-eeprom-config --edit`:
   ```ini
   BOOT_UART=0
   WAKE_ON_GPIO=1
   POWER_OFF_ON_HALT=0
   BOOT_ORDER=0xf14
   ```
   - `BOOT_ORDER=0xf14` tries USB stick (`4`) first, then SD card (`1`), then restarts (`f`).
   - `BOOT_ORDER=0xf4` boots directly from USB stick only (fastest USB boot, skips SD/PXE).
   - `BOOT_ORDER=0xf1` boots directly from SD card only (fastest SD boot, skips USB/PXE).
2. **Update the EEPROM if it is older than 2021-12-02.** OTA updates need `tryboot_a_b` support and are refused with a clear error on older bootloaders. Check with `vcgencmd bootloader_version` and update with `sudo rpi-eeprom-update -a` from Raspberry Pi OS (or the Raspberry Pi Imager "Bootloader" image).
3. To measure userspace boot timing after boot, inspect `/tmp/moldura-display.log`, `/tmp/network-up.log`, and `dmesg` timestamps.

---

## 7a. Hardware Checklist

- **Power supply:** use the official 5.1 V / 3 A USB-C supply. Under-voltage causes throttling and SD card corruption; the frame watches the firmware's under-voltage flag and shows a warning banner in the web UI (`undervoltage_detected` in `GET /api/status`).
- **Storage:** a high-endurance microSD card or a USB SSD/stick (USB boot needs `BOOT_ORDER` above). For USB boot, prefer one of the black **USB 2.0** ports—the Pi 4's USB 3.0 controller can be finicky on cold boot with some sticks and adapters (causing intermittent `FAT read failed` bootloader errors or mid-boot black screens), and USB 2.0 has no practical downside for Moldura.
- **Cooling:** a heatsink or ventilated case; the Pi throttles at 80 °C inside closed frames.
- **Clock:** the Pi has no RTC. The frame restores its last known time from `/data/.clock` at boot and syncs via NTP when online; night dimming waits for a real NTP sync.
- **Serial console (bring-up):** a 3.3 V USB-UART adapter on GPIO14/15 (pins 8/10) gives a login shell at 115200 baud.

## 7b. Developer Images (SSH)

Release images have no SSH server. For bring-up and debugging, build a developer image:

```sh
MOLDURA_DEV=1 ./scripts/build-image.sh rpi4   # output/rpi4-dev/images/sdcard.img
```

It adds Dropbear SSH, `strace`, `evtest`, and the libdrm test tools (`modetest`). Put your public key(s) in a file named **`authorized_keys`** in the root of `MOLDURA_CFG`, then `ssh root@moldura.local`. Host keys are regenerated on every boot (read-only rootfs), so use `-o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null`. **Never ship developer images.**

---

## 8. Recovering from `data-status = failed` (`FORMAT_DATA`)

On every boot, `S10data-mount` runs `e2fsck` on the `MOLDURA_DATA` ext4 partition and records the result in `/run/moldura/data-status` (`ok`, `readonly`, or `failed`).

If the data partition is unrecoverable (`data-status = failed`), Moldura **never** formats it automatically so your photos are never wiped without consent. To explicitly authorize reformatting `MOLDURA_DATA`:

1. Power off the frame and insert the USB stick or SD card into a computer.
2. Create an empty file named `FORMAT_DATA` in the root of the **`MOLDURA_CFG`** partition (which mounts at `/boot`).
3. Re-insert the drive and power on the frame.

On boot, `S10data-mount` sees `status=failed` and `/boot/FORMAT_DATA`, formats `MOLDURA_DATA` as a fresh ext4 filesystem, mounts it read-write, and removes `FORMAT_DATA` so subsequent boots are normal.
