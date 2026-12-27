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

# Download a specific tag and pre-configure Wi-Fi + hostname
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

After flashing, re-insert the USB stick or SD card into your computer. The first FAT16 partition is labeled **`MOLDURA_CFG`** (mounted at `/boot` at runtime) and contains `moldura.conf`, `wifi.conf`, and `config.txt`.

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
```

- **`HOSTNAME`**: Sets the system hostname and mDNS address (`http://<hostname>.local`). Use unique hostnames if you run multiple frames on the same network.
- **`ROTATION`**: Rotates the slideshow output (`0`, `90`, `180`, `270`) for portrait or inverted mounting.
- **`ADMIN_PIN`**: When set, protects administrative and upload endpoints in the web UI.

### `wifi.conf`

- **Ethernet** works automatically via DHCP with no configuration.
- For **Wi-Fi**, uncomment and fill in `wifi.conf`:

```ini
SSID=MyWiFiNetwork
PSK=MyWiFiPassword
COUNTRY=US
```

If `wifi.conf` is left unconfigured and Ethernet is not connected, Moldura starts a temporary **Wi-Fi setup hotspot** after a short timeout and displays a QR code and instructions on screen so you can configure Wi-Fi from your phone.

---

## 5. Display Configuration (`config.txt`)

`config.txt` on `MOLDURA_CFG` configures the Raspberry Pi 4 VC4/V3D KMS driver:

- **HDMI (default):** Works out of the box with `dtoverlay=vc4-kms-v3d,cma-256`.
  If the frame boots faster than your TV/monitor powers on, uncomment:
  ```ini
  hdmi_force_hotplug=1
  hdmi_group=1
  hdmi_mode=16
  ```
- **Official Raspberry Pi 7-inch DSI touchscreen:** Uncomment:
  ```ini
  dtoverlay=vc4-kms-dsi-7inch
  ```
- **Portrait mounting:** Set `ROTATION=90` or `ROTATION=270` in `moldura.conf`.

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
2. To measure userspace boot timing after boot, inspect `/tmp/moldura-display.log`, `/tmp/network-up.log`, and `dmesg` timestamps.

---

## 8. Recovering from `data-status = failed` (`FORMAT_DATA`)

On every boot, `S10data-mount` runs `e2fsck` on the `MOLDURA_DATA` ext4 partition and records the result in `/run/moldura/data-status` (`ok`, `readonly`, or `failed`).

If the data partition is unrecoverable (`data-status = failed`), Moldura **never** formats it automatically so your photos are never wiped without consent. To explicitly authorize reformatting `MOLDURA_DATA`:

1. Power off the frame and insert the USB stick or SD card into a computer.
2. Create an empty file named `FORMAT_DATA` in the root of the **`MOLDURA_CFG`** partition (which mounts at `/boot`).
3. Re-insert the drive and power on the frame.

On boot, `S10data-mount` sees `status=failed` and `/boot/FORMAT_DATA`, formats `MOLDURA_DATA` as a fresh ext4 filesystem, mounts it read-write, and removes `FORMAT_DATA` so subsequent boots are normal.
