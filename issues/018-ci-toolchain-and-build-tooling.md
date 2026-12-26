# 018: CI, Toolchain Pinning, and Build Tooling

- **ID:** 018
- **Wave:** 1
- **Area:** Infra / CI
- **Depends on:** 001
- **Blocks:** 014 (pinned Buildroot), 019 (signed bundles in CI)
- **Owned paths:**
  - `.github/workflows/ci.yml`
  - `.github/workflows/image.yml`
  - `scripts/buildroot.version` (the pinned Buildroot release tag)
  - `scripts/fetch-buildroot.sh`
  - `scripts/build-image.sh`
  - `scripts/dev.sh`
  - `scripts/lint-shell.sh`
  - `README.md`

---

## Goal

Make "keep `main` green" (AGENTS.md) enforceable and builds reproducible. The pieces:
- CI that runs the exact quality-gate matrix
- a pinned Buildroot release whose `host-rust` matches the workspace toolchain
- one-command image builds
- a one-command local dev loop
- a real project README

---

## Requirements

1. **Toolchain/Buildroot pin (coordinate with `001`):**
   - Pick the latest Buildroot **LTS** release (`YYYY.02.x`) and record its tag in `scripts/buildroot.version`.
   - Read its `package/rust/rust.mk` (or `rust-bin`) version. `001`'s `rust-toolchain.toml` channel and `rust-version` MSRV must be **≤ that version**. If `001` merged first, open a fix PR so they match.
   - `scripts/fetch-buildroot.sh` downloads and verifies (sha256) that release into `buildroot-src/` (gitignored), with no submodule.
2. **`scripts/build-image.sh [rpi4|qemu]`:** fetch Buildroot → `make O=output/<board> BR2_EXTERNAL=$PWD/buildroot moldura_<board>_defconfig` → `make`. Print the output image paths. Support `BR2_DL_DIR`/ccache env vars for caching.
3. **`scripts/dev.sh`:** create a temp `MOLDURA_DATA_DIR`/`MOLDURA_RUN_DIR`, write a fake `network.json`, and run `moldura-web` (port 8080, `MOLDURA_DISABLE_MDNS=1`) and `moldura-display --desktop --size 800x480` together. Ctrl-C cleans up both (`trap`).
4. **`scripts/lint-shell.sh`:** `sh -n` + `shellcheck` on every `*.sh`, every init script under `buildroot/**/init.d/`, and `buildroot/**/libexec/**`.
5. **`.github/workflows/ci.yml`** (on push and PR):
   - `fmt`: `cargo fmt --check`.
   - `clippy`, a matrix of: workspace default features; `moldura-display --no-default-features`; `moldura-display --no-default-features --features drm-backend` (install `libgbm-dev libdrm-dev libegl-dev`).
   - `test`: `cargo test --workspace --locked`, plus `cargo test -p moldura-display --no-default-features`.
   - `cross`: `rustup target add aarch64-unknown-linux-gnu` → `scripts/check-cross-compile.sh` (`015`).
   - `shell`: `scripts/lint-shell.sh`.
   - `visual` (once `016` lands): `xvfb`, Mesa `llvmpipe`, Playwright → `scripts/test-visual.sh`. Upload `test-artifacts/` as a workflow artifact (never commit it).
   - Cache `~/.cargo` and `target/` (e.g. `Swatinem/rust-cache`).
6. **`.github/workflows/image.yml`** (nightly + manual `workflow_dispatch`): build the `rpi4` and `qemu` images with cached `dl/`, run `scripts/test-qemu.sh` (`017`), and upload `sdcard.img.xz` and the update bundle (`019`, signed with a CI secret). Too slow for every PR.
   - **On a version tag (`v*`)**, publish a GitHub Release with `sdcard.img.xz`, `moldura-<version>-rpi4.mup`, and the signed `rpi4/latest.json` + `latest.json.sig`. The release download URLs are the default OTA feed that frames poll over Wi-Fi (`019`). Use a stable URL, e.g. `https://github.com/<org>/moldura/releases/latest/download/`.
7. **`README.md`:** what Moldura is, hardware list, a quick start (`scripts/dev.sh`), build/flash pointers (`docs/flashing-and-setup.md`), repo layout, links to `issues/README.md` and `AGENTS.md`, and the dev system packages (`libgbm-dev`, etc.) needed for `drm-backend`.

---

## Implementation Notes & Pitfalls

- After CI is green, recommend branch protection on `main` that requires `fmt`, `clippy`, `test`, `cross`, and `shell`. The maintainer enables this in the GitHub settings.
- **License:** the maintainer must choose one before the first release (e.g. MIT/Apache-2.0 dual). Do not pick one in this issue. Leave a `TODO` in `README.md`.

---

## Acceptance Criteria

- [ ] CI runs on PRs and fails on fmt, clippy (all three feature sets), test, cross-check, or shell-lint errors.
- [ ] `scripts/buildroot.version` is pinned, and the Buildroot `host-rust` version is ≥ the workspace MSRV.
- [ ] `scripts/build-image.sh qemu` builds an image from a clean checkout (documented runtime and disk needs).
- [ ] `scripts/dev.sh` brings up web and display against a temp data dir with one command.
- [ ] `README.md` replaces the placeholder.

---

## Verification

```bash
scripts/lint-shell.sh
act -j fmt -j clippy -j test   # optional: run the workflow locally with nektos/act
scripts/dev.sh
```
