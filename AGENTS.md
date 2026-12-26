# AGENTS.md — Guidelines for Moldura Agents

This repository implements **Moldura**, a fast-booting, power-loss-safe, Rust-powered digital photo frame for the Raspberry Pi 4 (`aarch64`) with a connected touch display.

See [issues/README.md](issues/README.md) for the full architecture decisions, shared on-disk/REST API contracts, dependency DAG, and issue index.

---

## 1. Git & SCM Workflow

- **Branch per issue:** Always work on a dedicated branch named `issue/NNN-short-slug` (e.g., `issue/002-atomic-storage`).
- **Commit early and often, and push after every commit:** Make small, atomic, compiling commits as you progress (e.g., scaffolding → core logic → unit tests → integration/visual fixes), and `git push` each one right away so work is never stranded locally and sibling agents and CI see it.
- **Conventional Commits:** Use clear prefixes (`feat`, `fix`, `test`, `docs`, `chore`, `refactor`) with a scope when helpful, e.g.:
  - `feat(core): add atomic_write and two-phase photo commit`
  - `test(core): add power-loss recovery tests for orphan thumbs`
  - `fix(display): clamp dt_secs in slideshow tick`
- **Never commit generated artifacts:** Keep screenshots, screen recordings, and temporary VM disk images in `test-artifacts/` (gitignored). Summarize and reference captured artifact paths in your final report or PR description.
- **Keep `main` green:** Rebase/merge cleanly only after all code quality gates and tests pass.

---

## 2. Testing & Validation Pyramid

Every change must be backed by tests at the appropriate layers:

1. **Unit Tests (Required for all crates/modules):**
   - Test pure logic in isolation using injected clocks, `tempfile::tempdir()`, mock sysfs trees, synthetic image fixtures, and deterministic timestamps.
2. **Integration Tests (Required for cross-module boundaries):**
   - Test HTTP routes (`tower::ServiceExt` / ephemeral TCP), `PhotoStorage` + `StorageWatcher` + `AppState` wiring, and backend adapters.
3. **E2E & Power-Loss Tests (Scaffold: [015](issues/015-e2e-integration-and-powerloss-tests.md)):**
   - Exercise `moldura-web` + storage + state machine together against isolated temporary `/data` and `/run/moldura` directories, including simulated mid-write crash recovery. Cross-crate tests live in `crates/moldura-e2e/tests/`. A root `tests/` dir is never compiled, because the workspace root is a virtual manifest.
4. **Virtualized Visual Validation, Screenshots & Screen Recordings (Scaffold: [016](issues/016-visual-testing-screenshots-and-recordings.md)):**
   - Any change touching `moldura-display` rendering, gestures, layout, dimming, or `web/` UI must be validated under `Xvfb` + Mesa `llvmpipe` (`LIBGL_ALWAYS_SOFTWARE=1`) and/or headless Chromium/Playwright.
   - Capture PNG screenshots and MP4/WebM screen recordings into `test-artifacts/` and validate rendered pixels, layouts, and responsive viewports (`375×812` mobile, `1280×800` desktop).
5. **Full-OS QEMU `aarch64` Virtualization (Scaffold: [017](issues/017-qemu-aarch64-os-virtualization-tests.md)):**
   - Any change touching Buildroot, init scripts, DRM/KMS, `evdev`, or filesystem power-loss recovery should be validated in `qemu-system-aarch64` (`virtio-gpu-pci`, `virtio-tablet-pci`, `virtio-net-pci`), including QMP `screendump` screenshots/recordings and hard power-cut (`QMP quit`) reboot recovery.

---

## 3. Code Quality Gates

Run these checks before committing or merging any Rust or script change:

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p moldura-display --no-default-features --all-targets -- -D warnings
cargo clippy -p moldura-display --no-default-features --features drm-backend -- -D warnings
cargo test --workspace
```

`moldura-display` defaults to `desktop-backend`, so the plain workspace commands never check the production `drm-backend` path. The two extra `clippy` lines cover it. CI (`018`) runs the same matrix.

For shell scripts (init scripts, test harnesses):

```bash
sh -n <script>
# plus shellcheck <script> if installed
```

---

## 4. Parallel Agent Coordination

- **Check dependencies first:** Before picking up an issue, verify all issues listed in its `Depends on:` field are complete on `main`.
- **Respect `Owned paths:`:** Only modify files listed in your issue's `Owned paths` (unless fixing a verified contract bug coordinated across issues) so sibling agents working in parallel never hit merge conflicts.
- **Module stubs already exist:** `001` creates every module file as a compiling stub and declares all of them in each crate's `lib.rs`. Replace your stub's body; never edit `lib.rs`.
- **`Cargo.toml` / `Cargo.lock` are shared, append-only files:** `001` pre-declares the anticipated dependencies. If you truly need a new one, add a single dependency line to your crate's `Cargo.toml` (and `[workspace.dependencies]`), regenerate `Cargo.lock` on rebase, and mention it in your PR.
- **Keep contracts consistent:** Do not alter shared on-disk paths, JSON schemas, or REST endpoints documented in [issues/README.md](issues/README.md) without updating the contract and notifying dependent issues.
