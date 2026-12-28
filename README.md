# Moldura

**Moldura** is a fast-booting, power-loss-safe, Rust-powered digital photo frame for the Raspberry Pi 4 (`aarch64`) with a connected touch display.

- **Fast boot & read-only OS:** Custom Buildroot Linux image with a SquashFS rootfs, `tmpfs` runtime state, and a separate writable `/data` ext4 partition.
- **Power-loss safe:** Filesystem-only photo storage (no database), atomic writes (`tmp` → `fsync` → `rename` → `fsync` parent), and two-phase thumbnail-then-photo commits.
- **Touch display (`moldura-display`):** Hardware-accelerated DRM/KMS + GLES + `evdev` slideshow with crossfade, swipe gestures, tap-to-open thumbnail gallery, and night dimming, plus a desktop `winit`/`glutin` dev mode.
- **Web companion (`moldura-web`):** Mobile-first upload and configuration UI served over LAN (`http://moldura.local` via mDNS), with optional PIN protection, Wi-Fi setup hotspot, and signed A/B OTA updates.

---

## Demo & Screenshots

### End-to-End Walkthrough

![Moldura end-to-end demo](docs/media/moldura-e2e-demo.gif)

End-to-end walkthrough rendered with `--show-touches` touch indicators (blue finger contact dot, expanding tap ripple, and swipe/scroll trail): first-boot empty state → live web upload → automatic crossfade → touch swipe left/right → tap to open thumbnail gallery → touch scroll → tap photo to view.

[Watch full-resolution MP4](docs/media/moldura-e2e-demo.mp4) · Regenerate all media with `./scripts/capture-readme-media.sh`.

### Touch Display (`moldura-display`)

| Empty State | Slideshow | Touch Gallery |
| :---: | :---: | :---: |
| ![Empty state](docs/media/display-empty.png) | ![Slideshow](docs/media/display-slideshow.png) | ![Touch gallery](docs/media/display-gallery.png) |

### Web Companion (`moldura-web`)

![Moldura web companion demo](docs/media/moldura-web-demo.gif)

Web companion walkthrough: batch photo upload with live progress bars → gallery sort order toggle → lightbox preview & delete → multi-select batch delete → slideshow & night dimming settings → export & live frame status.

[Watch full-resolution MP4](docs/media/moldura-web-demo.mp4) · Regenerate with `./scripts/record-web-demo.sh`.

| Mobile Photos | Mobile Settings | Desktop Photos |
| :---: | :---: | :---: |
| ![Mobile photos](docs/media/web-mobile-gallery.png) | ![Mobile settings](docs/media/web-mobile-settings.png) | ![Desktop photos](docs/media/web-desktop-gallery.png) |

---

## Hardware

- **Raspberry Pi 4 Model B** (`aarch64`)
- **Touch display** (HDMI or DSI touch panel supported by Linux DRM/KMS and `evdev`)
- **microSD card or USB flash drive** (≥ 8 GB recommended; RPi4 USB boot supported; `/data` expands to fill remaining space on first boot)
- **Power supply** (5V / 3A USB-C)
- **Network:** Ethernet or onboard Wi-Fi

---

## Quick Start (Desktop Development)

Run the web server and desktop display window together against a temporary data directory:

```bash
./scripts/dev.sh
```

`scripts/dev.sh` creates temporary `MOLDURA_DATA_DIR` and `MOLDURA_RUN_DIR` directories, writes a synthetic `network.json`, starts `moldura-web` on port `8080` (`MOLDURA_DISABLE_MDNS=1`), and launches `moldura-display --desktop --size 800x480`. Press `Ctrl-C` to stop both processes and clean up.

### System Packages

Default workspace builds use the `desktop-backend` feature of `moldura-display`. To build or clippy-check the production `drm-backend` on Debian/Ubuntu:

```bash
sudo apt-get install -y libgbm-dev libdrm-dev libegl-dev
```

To cross-compile for `aarch64-unknown-linux-gnu`:

```bash
rustup target add aarch64-unknown-linux-gnu
sudo apt-get install -y gcc-aarch64-linux-gnu
```

---

## Building OS Images & Flashing

Fetch the pinned Buildroot LTS release (`scripts/buildroot.version`, currently `2026.02.3`) and build an image in one command:

```bash
./scripts/build-image.sh rpi4   # or: ./scripts/build-image.sh qemu
```

- **Disk & runtime:** A clean Buildroot build requires roughly **25–30 GB** of free disk space and **30–60 minutes** on a modern multi-core machine (faster with `BR2_DL_DIR` and `BR2_CCACHE_DIR` populated).
- **Outputs:** Written under `output/<board>/images/` (e.g. `output/rpi4/images/sdcard.img`).
- **CI & Releases:** Pushing to `main` or a PR runs `.github/workflows/ci.yml` (fmt, clippy, tests, aarch64 cross-check, shell lint, and visual tests). Pushing a `v*` tag triggers `.github/workflows/image.yml` to build the full `rpi4` and `qemu` images, upload artifacts, and publish a GitHub Release with `sdcard.img.xz`, `SHA256SUMS`, and signed OTA bundles.
- **One-command macOS deploy:** Flash a USB stick or SD card directly from GitHub Releases or Actions artifacts with `./scripts/deploy-macos.sh` (see [`docs/flashing-and-setup.md`](docs/flashing-and-setup.md)).
- **Flashing & setup:** See [`docs/flashing-and-setup.md`](docs/flashing-and-setup.md) for SD card / USB stick flashing, `wifi.conf`, and `moldura.conf` configuration.

---

## Quality Gates

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p moldura-display --no-default-features --all-targets -- -D warnings
cargo clippy -p moldura-display --no-default-features --features drm-backend -- -D warnings
cargo test --workspace
./scripts/test-web.sh
./scripts/lint-shell.sh
```

---

## Repository Layout

```text
crates/
  moldura-core/       Shared config, atomic storage, photo index, watcher, status types
  moldura-display/    Slideshow & gallery binary (DRM/KMS + GLES + evdev, desktop backend)
  moldura-web/        Axum HTTP server, image processor, mDNS, auth, OTA client
  moldura-e2e/        Cross-crate E2E and power-loss recovery tests
web/                  Embedded mobile-first web frontend
buildroot/            BR2_EXTERNAL tree (defconfigs, board overlays, init scripts, packages)
scripts/              Buildroot fetch, image build, local dev, and shell lint scripts
tests/                Web UI unit, integration, and Playwright visual/E2E tests
docs/                 Setup, Wi-Fi, OTA updating, security, and hardware guides
```

---

## Documentation

- [Flashing & Setup](docs/flashing-and-setup.md) — flashing the image, Wi-Fi, and boot configuration
- [OTA Updates](docs/updating.md) — `tryboot` A/B updates, signing keys, and mirrors
- [Security](docs/security.md) — PIN authentication, sessions, and LAN protections
- [Agent & Contributor Guidelines](AGENTS.md) — git workflow, testing pyramid, and CI quality gates

---

## License

Moldura's source code is licensed under the [MIT License](LICENSE).

Pre-built OS images (`sdcard.img.xz` and `.mup` OTA bundles) are built with Buildroot and include third-party open-source components (such as the Linux kernel, BusyBox, and Mesa) under their respective licenses, including GPLv2, GPLv3, and LGPL. Each GitHub Release attaches the Buildroot license manifest, configuration, and license notices (`moldura-<version>-rpi4-legal-info.tar.gz`).

**Written Offer for GPL/LGPL Source Code:** For any pre-built Moldura OS image you receive, we offer to provide the complete corresponding machine-readable source code for all GPL/LGPL-licensed components included in that release, valid for at least three (3) years from the date of distribution, at no charge beyond the cost of physically performing source distribution (if applicable). To request the corresponding source code for a specific release tag, please [open an issue on this repository](https://github.com/joaomoreno/moldura/issues).
