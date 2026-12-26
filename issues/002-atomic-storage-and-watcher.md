# 002: Atomic Storage and Watcher

- **ID:** 002
- **Wave:** 1
- **Area:** Core (`moldura-core`)
- **Depends on:** 001
- **Blocks:** 012, 013
- **Owned paths:**
  - `crates/moldura-core/src/storage.rs`
  - `crates/moldura-core/src/watcher.rs`
  - `crates/moldura-core/src/lib.rs` (export `storage` and `watcher`)

---

## Goal

Implement power-loss-safe, database-free filesystem storage, startup crash recovery, and a debounced `inotify` directory watcher so `moldura-web` and `moldura-display` can safely read, write, delete, and react to photo and config changes even if power is cut mid-operation.

---

## Context & Interface Contracts

Uses `MolduraPaths`, `PhotoMeta`, `PhotoId`, `AppConfig`, `DisplayInfo`, and `SortOrder` from `001`.

### Public API (`crates/moldura-core/src/storage.rs`)
- `PhotoStorage::new(paths: MolduraPaths)`
- `ensure_dirs(&self) -> Result<()>` — creates `photos/`, `thumbs/`, `.tmp/`, and `run` dir if missing.
- `recover_and_cleanup(&self) -> Result<RecoveryReport>`:
  1. Remove any leftover files in `.tmp/`.
  2. Remove any orphan file in `thumbs/` that has no matching file in `photos/`.
  3. (If a `photos/` entry has no `thumbs/` entry, log a warning — `photos/` is source of truth; do not delete user photos.)
- `commit_photo(&self, filename: &str, photo_jpeg: &[u8], thumb_jpeg: &[u8]) -> Result<PhotoMeta>`:
  - Two-phase atomic commit:
    1. Write thumb to `.tmp/<filename>.thumb.part` -> `file.sync_all()` -> `rename` to `thumbs/<filename>` -> `fsync(thumbs/)`.
    2. Write photo to `.tmp/<filename>.photo.part` -> `file.sync_all()` -> `rename` to `photos/<filename>` -> `fsync(photos/)`.
  - Why this order: if power is lost after step 1, startup recovery cleans the orphan thumb; if power is lost after step 2, both files exist and are intact.
- `delete_photo(&self, id: &PhotoId) -> Result<bool>`:
  - Delete `photos/<filename>` first (source of truth), `fsync(photos/)`, then delete `thumbs/<filename>`, `fsync(thumbs/)`.
- `list_photos(&self, order: SortOrder) -> Result<Vec<PhotoMeta>>` — scans `photos/`, parses filename timestamps, sorts without any database.
- `load_config(&self) -> Result<AppConfig>` — reads `config.json`; if missing or corrupt JSON (e.g. from external edit), logs warning and returns `AppConfig::default()`.
- `save_config(&self, cfg: &AppConfig) -> Result<()>` — atomic write + `fsync` + `rename` + dir `fsync`.
- `write_display_info(&self, info: &DisplayInfo) -> Result<()>` — writes `/run/moldura/display.json` always; updates `/data/display.json` **only** if contents differ from existing `/data/display.json` (avoids SD wear).
- `read_display_info(&self) -> Option<DisplayInfo>` — checks `display_run_file()` first, then `display_data_file()`.

### Public API (`crates/moldura-core/src/watcher.rs`)
- `StorageWatcher::start(paths: &MolduraPaths) -> Result<(StorageWatcher, Receiver<StorageEvent>)>`
- `StorageEvent` enum: `PhotosChanged`, `ConfigChanged`.
- Uses `notify` crate (`inotify` on Linux) watching `photos/` and `config.json` (or parent dir for atomic rename replacement of `config.json`), debounced (~150–250 ms) so batch uploads don't flood `moldura-display`.

---

## Requirements

1. Every persistent write must go through a shared `atomic_write(tmp_dir, target_path, bytes)` helper: create temp file in `tmp_dir`, `write_all`, `sync_all`, `rename`, open parent dir and `sync_all`.
2. `list_photos` must ignore hidden/temp files (`.` prefix, `.part` suffix) and malformed filenames gracefully.
3. `StorageWatcher` must detect atomic `rename()` replacements of `config.json` (watching `MOLDURA_DATA_DIR` for `config.json` events, since `inotify` on a replaced file inode stops firing).
4. Include `storage_stats(&self) -> Result<(u64, u64)>` (`total_bytes`, `free_bytes`) for `GET /api/status`.

---

## Implementation Notes & Pitfalls

- `rename()` is only atomic within the **same** filesystem/mount. `.tmp/` MUST live inside `MOLDURA_DATA_DIR` (`/data/.tmp`), never `/tmp` (which is `tmpfs` on Buildroot).
- On Linux, `fsync()` on a directory fd is required after `rename()`/`unlink()` to persist directory entry updates across sudden power loss.
- For `StorageWatcher`, watching `photos/` directly catches `rename()` into `photos/` (`MOVED_TO`) and `unlink()` (`DELETE`).

---

## Acceptance Criteria

- [ ] `commit_photo` and `delete_photo` follow the exact two-phase ordering and `fsync` protocol.
- [ ] `recover_and_cleanup` removes `.tmp/*` and orphan `thumbs/*` while preserving all valid `photos/*`.
- [ ] `write_display_info` does not rewrite `/data/display.json` when values are unchanged.
- [ ] Simulated power-loss unit tests pass (leftover `.part` files, orphan thumb, corrupt `config.json`).
- [ ] `StorageWatcher` unit test verifies debounced `PhotosChanged` and `ConfigChanged` events on atomic writes.

---

## Verification

```bash
cargo test -p moldura-core
cargo clippy -p moldura-core --all-targets -- -D warnings
```
