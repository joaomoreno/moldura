# 002: Atomic Storage, Photo Index, and Watcher

- **ID:** 002
- **Wave:** 1
- **Area:** Core (`moldura-core`)
- **Depends on:** 001
- **Blocks:** 012, 013
- **Owned paths:**
  - `crates/moldura-core/src/storage.rs`
  - `crates/moldura-core/src/index.rs`
  - `crates/moldura-core/src/watcher.rs`

---

## Goal

Implement power-loss-safe, database-free filesystem storage, startup crash recovery, an in-memory photo index (ID lookup + cached dimensions), and a debounced `inotify` watcher. With these, `moldura-web` and `moldura-display` can safely read, write, delete, and react to photo, config, and status changes, even if power is cut mid-operation.

---

## Context & Interface Contracts

Uses `MolduraPaths`, `PhotoMeta`, `PhotoId`, `AppConfig`, `DisplayInfo`, `SortOrder`, `NetworkStatus`, and `DataStatus` from `001`.

### Single-Writer Rule (fixes a cross-process recovery race)
- **`moldura-web` is the only writer** of `photos/`, `thumbs/`, `.tmp/`, and `config.json`. It holds an exclusive `flock` on `<data>/.writer.lock` for its whole lifetime.
- `moldura-display` **never** calls `recover_and_cleanup()` and never writes `photos/`, `thumbs/`, or `.tmp/`. If it did, a display crash-and-respawn during an upload would delete the in-flight `.part` files and the phase-1 thumb.
- `moldura-display` writes only `display.json`. It stages that file in the **target's own directory** (`<data>/.display.json.tmp`, `<run>/.display.json.tmp`), never in `.tmp/`.

### Public API (`storage.rs`)
- `PhotoStorage::new(paths: MolduraPaths)`
- `ensure_dirs(&self) -> Result<()>`: creates `photos/`, `thumbs/`, `.tmp/`, and the run dir if missing. Idempotent and safe from either process.
- `acquire_writer_lock(&self) -> Result<WriterLock>`: non-blocking `flock(LOCK_EX)`. Returns an error if another writer is running.
- `recover_and_cleanup(&self, _lock: &WriterLock) -> Result<RecoveryReport>`. The `WriterLock` argument makes it impossible to call without the lock.
  1. Remove all files in `.tmp/`.
  2. Remove orphan files in `thumbs/` that have no matching `photos/` entry.
  3. If a `photos/` entry has no thumb, log a warning and **regenerate the thumb** from the photo (or leave it to `012`). Never delete user photos.
- `commit_photo(&self, _lock: &WriterLock, filename: &str, photo_jpeg: &[u8], thumb_jpeg: &[u8]) -> Result<PhotoMeta>`. Two-phase atomic commit:
  1. Thumb: `.tmp/<filename>.thumb.part` → `sync_all` → `rename` to `thumbs/` → `fsync(thumbs/)`.
  2. Photo: `.tmp/<filename>.photo.part` → `sync_all` → `rename` to `photos/` → `fsync(photos/)`.
  - If power is lost after step 1, startup recovery removes the orphan thumb. If it is lost after step 2, both files are intact.
- `find_by_id(&self, id: &PhotoId) -> Option<PhotoMeta>`: O(1) via the index (used for dedup, `GET /photos/:id`, and `DELETE`).
- `delete_photo(&self, _lock: &WriterLock, id: &PhotoId) -> Result<bool>`: delete the photo first, `fsync(photos/)`, then the thumb, `fsync(thumbs/)`.
- `list_photos(&self, order: SortOrder) -> Result<Vec<PhotoMeta>>`: `Shuffle` is treated as `OldestFirst` here, because shuffling belongs to the display (`005`).
- `load_config(&self) -> Result<AppConfig>`: if the file is missing or corrupt, log a warning and return `AppConfig::default()`.
- `save_config(&self, _lock: &WriterLock, cfg: &AppConfig) -> Result<()>`: uses `atomic_write`.
- `write_display_info(&self, info: &DisplayInfo) -> Result<()>`: always writes the run file. It writes the data file **only if its contents differ** (to reduce SD wear). Uses same-dir staging (see above).
- `read_display_info(&self) -> Option<DisplayInfo>`: checks the run file first, then the data file.
- `read_network_status(&self) -> NetworkStatus` and `read_data_status(&self) -> DataStatus`: tolerant parsers from `001`.
- `storage_stats(&self) -> Result<StorageStats>`: `{ total_bytes, free_bytes }` via `statvfs` (`f_bavail`, i.e. space available to unprivileged users).
- `has_space_for(&self, incoming_bytes: u64) -> Result<bool>`: requires `free_bytes - incoming_bytes >= max(5% of total, 256 MiB)`. This headroom ensures `config.json` and `display.json` writes never fail on a full card.

### Photo Index (`index.rs`)
- `PhotoIndex`: an in-memory `HashMap<PhotoId, PhotoMeta>` plus a sorted `Vec`, owned by `PhotoStorage` (behind a `Mutex`/`RwLock`).
- `refresh()`: `readdir(photos/)` is cheap. **Only filenames not already in the index** have their JPEG SOF header read for `width`/`height` (the first few KB). Committed photos are immutable, so cached metadata never goes stale. Removed names are dropped.
- This keeps `list_photos` fast with thousands of photos, even when called on every watcher event during a batch upload.

### Watcher (`watcher.rs`)
- `StorageWatcher::start(paths: &MolduraPaths) -> Result<(StorageWatcher, Receiver<StorageEvent>)>`
- `StorageEvent` enum: `PhotosChanged`, `ConfigChanged`, `StatusChanged` (`network.json`, `data-status`, or `time-synced` changed in the run dir).
- Uses `notify` (`inotify`) to watch `photos/`, the **data dir** (for atomic-rename replacement of `config.json`), and the **run dir**. Debounced to about 150–250 ms.

---

## Requirements

1. Every persistent write goes through a shared `atomic_write(staging_dir, target_path, bytes)` helper: create the temp file, `write_all`, `sync_all`, `rename`, then `fsync` the parent dir.
2. `list_photos` and `PhotoIndex::refresh` ignore hidden and temp files (`.` prefix, `.part`/`.tmp` suffix) and handle malformed filenames or corrupt JPEG headers gracefully (log and skip).
3. The watcher detects atomic `rename()` replacements of `config.json` and of the status files in the run dir.

---

## Implementation Notes & Pitfalls

- `rename()` is only atomic within one filesystem. `.tmp/` MUST live inside `MOLDURA_DATA_DIR`, never in `/tmp` (which is `tmpfs`).
- On Linux, you must `fsync()` a directory fd after `rename()`/`unlink()` to make the entry change survive power loss.
- Release the `flock` automatically on process exit (fd close). Never use PID files, because a stale PID file survives a power cut.

---

## Acceptance Criteria

- [ ] `commit_photo` and `delete_photo` follow the exact two-phase ordering and `fsync` protocol.
- [ ] `recover_and_cleanup` requires a `WriterLock`. A second `acquire_writer_lock` while one is held fails.
- [ ] `recover_and_cleanup` removes `.tmp/*` and orphan `thumbs/*` and preserves all valid `photos/*`.
- [ ] `PhotoIndex` returns correct dimensions, reads each JPEG header only once, and `find_by_id` works without a dir scan.
- [ ] `write_display_info` does not rewrite `/data/display.json` when its values are unchanged.
- [ ] `has_space_for` refuses writes that would cross the headroom threshold (test with an injected `StorageStats`).
- [ ] Simulated power-loss unit tests pass: leftover `.part` files, orphan thumb, missing thumb, corrupt `config.json`.
- [ ] Watcher test covers debounced `PhotosChanged`, `ConfigChanged`, and `StatusChanged` on atomic writes.

---

## Verification

```bash
cargo test -p moldura-core
cargo clippy -p moldura-core --all-targets -- -D warnings
```
