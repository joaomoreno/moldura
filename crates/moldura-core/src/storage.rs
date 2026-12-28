use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write as _};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::RwLock;

use anyhow::{anyhow, Context, Result};
use rustix::fs::FlockOperation;
use tracing::warn;

use crate::config::AppConfig;
use crate::error::CoreError;
use crate::index::{is_ignored_filename, parse_jpeg_dimensions_from_bytes, PhotoIndex};
use crate::paths::MolduraPaths;
use crate::status::{DataStatus, NetworkStatus};
use crate::types::{parse_photo_filename, DisplayInfo, PhotoId, PhotoMeta, SortOrder};

/// Minimum free-space headroom reserved for `config.json` and `display.json`.
const MIN_HEADROOM_BYTES: u64 = 256 * 1024 * 1024;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug)]
pub struct WriterLock {
    _file: File,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecoveryReport {
    pub removed_tmp_files: usize,
    pub removed_orphan_thumbs: usize,
    pub photos_missing_thumbs: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StorageStats {
    pub total_bytes: u64,
    pub free_bytes: u64,
}

#[derive(Debug)]
pub struct PhotoStorage {
    paths: MolduraPaths,
    index: RwLock<PhotoIndex>,
}

impl PhotoStorage {
    pub fn new(paths: MolduraPaths) -> Self {
        Self {
            paths,
            index: RwLock::new(PhotoIndex::new()),
        }
    }

    pub fn paths(&self) -> &MolduraPaths {
        &self.paths
    }

    /// Creates `data_dir`, `photos/`, `thumbs/`, `.tmp/`, and `run_dir` if missing.
    pub fn ensure_dirs(&self) -> Result<()> {
        fs::create_dir_all(self.paths.data_dir())?;
        fs::create_dir_all(self.paths.photos_dir())?;
        fs::create_dir_all(self.paths.thumbs_dir())?;
        fs::create_dir_all(self.paths.tmp_dir())?;
        fs::create_dir_all(self.paths.run_dir())?;
        Ok(())
    }

    /// Acquires a non-blocking exclusive `flock` on `<data>/.writer.lock`.
    ///
    /// Returns `CoreError::WriterLockHeld` if another writer holds the lock.
    pub fn acquire_writer_lock(&self) -> Result<WriterLock> {
        fs::create_dir_all(self.paths.data_dir())?;
        let lock_path = self.paths.writer_lock_file();
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .with_context(|| format!("opening writer lock {}", lock_path.display()))?;

        match rustix::fs::flock(&file, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => Ok(WriterLock { _file: file }),
            Err(rustix::io::Errno::WOULDBLOCK) => Err(CoreError::WriterLockHeld.into()),
            Err(err) => Err(std::io::Error::from(err).into()),
        }
    }

    /// Performs startup crash recovery while holding the single-writer lock.
    pub fn recover_and_cleanup(&self, _lock: &WriterLock) -> Result<RecoveryReport> {
        self.ensure_dirs()?;
        let mut report = RecoveryReport::default();

        // 1. Remove all leftover files in .tmp/.
        let tmp_dir = self.paths.tmp_dir();
        for entry_res in fs::read_dir(&tmp_dir)? {
            let entry = entry_res?;
            let path = entry.path();
            if entry.file_type().is_ok_and(|ft| ft.is_dir()) {
                fs::remove_dir_all(&path)?;
            } else {
                fs::remove_file(&path)?;
            }
            report.removed_tmp_files += 1;
        }
        if report.removed_tmp_files > 0 {
            fsync_dir(&tmp_dir)?;
        }

        // 1b. Clean up any leftover files in RAM-backed upload staging dir (no fsync needed).
        let upload_staging = self.paths.upload_staging_dir();
        if let Ok(entries) = fs::read_dir(&upload_staging) {
            for entry in entries.flatten() {
                let path = entry.path();
                if entry.file_type().is_ok_and(|ft| ft.is_dir()) {
                    let _ = fs::remove_dir_all(&path);
                } else {
                    let _ = fs::remove_file(&path);
                }
            }
        }

        // 2. Collect all photo filenames in photos/.
        let photos_dir = self.paths.photos_dir();
        let mut photo_names = HashSet::new();
        for entry_res in fs::read_dir(&photos_dir)? {
            let entry = entry_res?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if is_ignored_filename(&name) {
                continue;
            }
            if entry.file_type().is_ok_and(|ft| ft.is_file()) {
                photo_names.insert(name);
            }
        }

        // 3. Remove orphan files in thumbs/ that have no matching photos/ entry.
        let thumbs_dir = self.paths.thumbs_dir();
        for entry_res in fs::read_dir(&thumbs_dir)? {
            let entry = entry_res?;
            let name = entry.file_name();
            let keep = name
                .to_str()
                .is_some_and(|s| !is_ignored_filename(s) && photo_names.contains(s));
            if !keep {
                let path = entry.path();
                if entry.file_type().is_ok_and(|ft| ft.is_dir()) {
                    fs::remove_dir_all(&path)?;
                } else {
                    fs::remove_file(&path)?;
                }
                report.removed_orphan_thumbs += 1;
            }
        }
        if report.removed_orphan_thumbs > 0 {
            fsync_dir(&thumbs_dir)?;
        }

        // 4. Warn if any photo is missing its thumbnail (never delete user photos).
        for name in &photo_names {
            if !thumbs_dir.join(name).exists() {
                warn!(filename = %name, "photo is missing thumbnail during recovery");
                report.photos_missing_thumbs += 1;
            }
        }

        // 5. Populate the in-memory index.
        let mut index = self
            .index
            .write()
            .map_err(|_| anyhow!("photo index lock poisoned"))?;
        index.refresh(&photos_dir)?;

        Ok(report)
    }

    /// Two-phase atomic commit: thumb first, then photo.
    pub fn commit_photo(
        &self,
        _lock: &WriterLock,
        filename: &str,
        photo_jpeg: &[u8],
        thumb_jpeg: &[u8],
    ) -> Result<PhotoMeta> {
        let (taken_at, id) = parse_photo_filename(filename)?;
        let (width, height) = parse_jpeg_dimensions_from_bytes(photo_jpeg)
            .ok_or_else(|| anyhow!("invalid JPEG header for `{filename}`"))?;

        let tmp_dir = self.paths.tmp_dir();
        fs::create_dir_all(&tmp_dir)?;
        fs::create_dir_all(self.paths.thumbs_dir())?;
        fs::create_dir_all(self.paths.photos_dir())?;

        // Phase 1: commit thumbnail.
        let thumb_stage = tmp_dir.join(format!("{filename}.thumb.part"));
        let thumb_target = self.paths.thumb_path(filename);
        atomic_write_staged(&thumb_stage, &thumb_target, thumb_jpeg)?;

        // Phase 2: commit full photo.
        let photo_stage = tmp_dir.join(format!("{filename}.photo.part"));
        let photo_target = self.paths.photo_path(filename);
        atomic_write_staged(&photo_stage, &photo_target, photo_jpeg)?;

        let meta = PhotoMeta {
            id,
            filename: filename.to_owned(),
            taken_at,
            width,
            height,
        };

        let mut index = self
            .index
            .write()
            .map_err(|_| anyhow!("photo index lock poisoned"))?;
        index.insert(meta.clone());

        Ok(meta)
    }

    /// O(1) lookup via the in-memory index (no directory scan).
    pub fn find_by_id(&self, id: &PhotoId) -> Option<PhotoMeta> {
        let index = self.index.read().ok()?;
        index.find_by_id(id)
    }

    /// Deletes the photo first (`fsync(photos/)`), then the thumb (`fsync(thumbs/)`).
    pub fn delete_photo(&self, _lock: &WriterLock, id: &PhotoId) -> Result<bool> {
        let meta = {
            let index = self
                .index
                .read()
                .map_err(|_| anyhow!("photo index lock poisoned"))?;
            index.find_by_id(id)
        };

        let Some(meta) = meta else {
            return Ok(false);
        };

        let photo_path = self.paths.photo_path(&meta.filename);
        remove_if_exists(&photo_path)?;
        fsync_dir(&self.paths.photos_dir())?;

        let thumb_path = self.paths.thumb_path(&meta.filename);
        remove_if_exists(&thumb_path)?;
        fsync_dir(&self.paths.thumbs_dir())?;

        let mut index = self
            .index
            .write()
            .map_err(|_| anyhow!("photo index lock poisoned"))?;
        index.remove(id);

        Ok(true)
    }

    /// Refreshes the index from `photos/` and returns photos sorted by `order`.
    pub fn list_photos(&self, order: SortOrder) -> Result<Vec<PhotoMeta>> {
        let mut index = self
            .index
            .write()
            .map_err(|_| anyhow!("photo index lock poisoned"))?;
        index.refresh(&self.paths.photos_dir())?;
        Ok(index.list(order))
    }

    /// Loads `config.json`, returning `AppConfig::default()` if missing or corrupt.
    pub fn load_config(&self) -> Result<AppConfig> {
        let path = self.paths.config_file();
        let bytes = match fs::read(&path) {
            Ok(b) => b,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(AppConfig::default()),
            Err(err) => {
                warn!(path = %path.display(), error = %err, "failed to read config; using defaults");
                return Ok(AppConfig::default());
            }
        };

        match serde_json::from_slice::<AppConfig>(&bytes) {
            Ok(cfg) => match cfg.validate() {
                Ok(valid) => Ok(valid),
                Err(err) => {
                    warn!(path = %path.display(), error = %err, "invalid config values; using defaults");
                    Ok(AppConfig::default())
                }
            },
            Err(err) => {
                warn!(path = %path.display(), error = %err, "corrupt config.json; using defaults");
                Ok(AppConfig::default())
            }
        }
    }

    pub fn save_config(&self, _lock: &WriterLock, cfg: &AppConfig) -> Result<()> {
        let config_path = self.paths.config_file();
        let unchanged = fs::read(&config_path)
            .ok()
            .and_then(|existing| serde_json::from_slice::<AppConfig>(&existing).ok())
            .is_some_and(|existing| existing == *cfg);
        if unchanged {
            return Ok(());
        }

        fs::create_dir_all(self.paths.tmp_dir())?;
        let bytes = serde_json::to_vec_pretty(cfg)?;
        atomic_write(&self.paths.tmp_dir(), &config_path, &bytes)
    }

    /// Always writes `<run>/display.json`; writes `<data>/display.json` only if
    /// its contents differ, using same-directory staging (never `.tmp/`).
    pub fn write_display_info(&self, info: &DisplayInfo) -> Result<()> {
        fs::create_dir_all(self.paths.run_dir())?;
        fs::create_dir_all(self.paths.data_dir())?;

        let bytes = serde_json::to_vec(info)?;

        let run_target = self.paths.display_run_file();
        let run_stage = self.paths.run_dir().join(".display.json.tmp");
        atomic_write_staged(&run_stage, &run_target, &bytes)?;

        let data_target = self.paths.display_data_file();
        let unchanged = fs::read(&data_target)
            .ok()
            .and_then(|existing| serde_json::from_slice::<DisplayInfo>(&existing).ok())
            .is_some_and(|existing| existing == *info);

        if !unchanged {
            let data_stage = self.paths.data_dir().join(".display.json.tmp");
            atomic_write_staged(&data_stage, &data_target, &bytes)?;
        }

        Ok(())
    }

    /// Reads `display.json` from `<run>` first, falling back to `<data>`.
    pub fn read_display_info(&self) -> Option<DisplayInfo> {
        read_json_opt(&self.paths.display_run_file())
            .or_else(|| read_json_opt(&self.paths.display_data_file()))
    }

    pub fn read_network_status(&self) -> NetworkStatus {
        fs::read(self.paths.network_status_file())
            .map(|b| NetworkStatus::parse_tolerant(&b))
            .unwrap_or_default()
    }

    pub fn read_data_status(&self) -> DataStatus {
        fs::read_to_string(self.paths.data_status_file())
            .map(|s| DataStatus::parse_tolerant(&s))
            .unwrap_or_default()
    }

    pub fn storage_stats(&self) -> Result<StorageStats> {
        storage_stats_at(self.paths.data_dir())
    }

    pub fn has_space_for(&self, incoming_bytes: u64) -> Result<bool> {
        Ok(has_space_for_stats(self.storage_stats()?, incoming_bytes))
    }
}

/// Returns `(total_bytes, free_bytes)` for the filesystem containing `path`.
pub fn storage_stats_at(path: &Path) -> Result<StorageStats> {
    let stat = rustix::fs::statvfs(path)
        .map_err(std::io::Error::from)
        .with_context(|| format!("statvfs on {}", path.display()))?;

    let block_size = if stat.f_frsize > 0 {
        stat.f_frsize
    } else {
        stat.f_bsize
    };

    Ok(StorageStats {
        total_bytes: block_size.saturating_mul(stat.f_blocks),
        free_bytes: block_size.saturating_mul(stat.f_bavail),
    })
}

/// Returns available bytes for unprivileged writes on the filesystem containing `path`.
pub fn free_bytes_at(path: &Path) -> Result<u64> {
    Ok(storage_stats_at(path)?.free_bytes)
}

/// Pure headroom check: requires `free_bytes - incoming_bytes >= max(5% of total, 256 MiB)`.
pub fn has_space_for_stats(stats: StorageStats, incoming_bytes: u64) -> bool {
    let headroom = (stats.total_bytes / 20).max(MIN_HEADROOM_BYTES);
    stats
        .free_bytes
        .checked_sub(incoming_bytes)
        .is_some_and(|remaining| remaining >= headroom)
}

/// Atomically writes `bytes` to `target_path` by staging in `staging_dir`.
///
/// `staging_dir` MUST be on the same filesystem as `target_path`.
pub fn atomic_write(staging_dir: &Path, target_path: &Path, bytes: &[u8]) -> Result<()> {
    let target_name = target_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let stage_path = staging_dir.join(format!(".{target_name}.{pid}.{seq}.tmp"));
    atomic_write_staged(&stage_path, target_path, bytes)
}

fn atomic_write_staged(stage_path: &Path, target_path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(stage_path)
        .with_context(|| format!("creating staging file {}", stage_path.display()))?;

    let write_res = (|| -> Result<()> {
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();

    drop(file);

    if let Err(err) = write_res {
        let _ = fs::remove_file(stage_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(stage_path, target_path) {
        let _ = fs::remove_file(stage_path);
        return Err(err).with_context(|| {
            format!(
                "renaming {} to {}",
                stage_path.display(),
                target_path.display()
            )
        });
    }

    if let Some(parent) = target_path.parent() {
        fsync_dir(parent)?;
    }

    Ok(())
}

fn fsync_dir(dir: &Path) -> Result<()> {
    let handle = File::open(dir).with_context(|| format!("opening dir {}", dir.display()))?;
    handle
        .sync_all()
        .with_context(|| format!("fsyncing dir {}", dir.display()))?;
    Ok(())
}

fn remove_if_exists(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.into()),
    }
}

fn read_json_opt<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

#[cfg(test)]
mod tests {
    use chrono::{TimeZone as _, Utc};
    use tempfile::tempdir;

    use super::*;
    use crate::types::format_photo_filename;

    fn make_test_jpeg(width: u16, height: u16) -> Vec<u8> {
        let mut buf = vec![0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x0B, 8];
        buf.extend_from_slice(&height.to_be_bytes());
        buf.extend_from_slice(&width.to_be_bytes());
        buf.extend_from_slice(&[1, 1, 0x11, 0, 0xFF, 0xD9]);
        buf
    }

    fn setup_storage() -> (tempfile::TempDir, PhotoStorage) {
        let root = tempdir().unwrap();
        let paths = MolduraPaths::new(root.path().join("data"), root.path().join("run"));
        let storage = PhotoStorage::new(paths);
        storage.ensure_dirs().unwrap();
        (root, storage)
    }

    #[test]
    fn writer_lock_is_exclusive_and_released_on_drop() {
        let (_root, storage) = setup_storage();
        let lock1 = storage.acquire_writer_lock().unwrap();
        let err = storage.acquire_writer_lock().unwrap_err();
        assert!(matches!(
            err.downcast_ref::<CoreError>(),
            Some(CoreError::WriterLockHeld)
        ));

        drop(lock1);
        let _lock2 = storage.acquire_writer_lock().unwrap();
    }

    #[test]
    fn commit_find_list_and_delete_photo() {
        let (_root, storage) = setup_storage();
        let lock = storage.acquire_writer_lock().unwrap();

        let id1 = PhotoId::from_content(b"p1");
        let ts1 = Utc.with_ymd_and_hms(2025, 1, 1, 10, 0, 0).unwrap();
        let name1 = format_photo_filename(ts1, &id1);
        let photo1 = make_test_jpeg(1920, 1080);
        let thumb1 = make_test_jpeg(320, 320);

        let meta1 = storage
            .commit_photo(&lock, &name1, &photo1, &thumb1)
            .unwrap();
        assert_eq!(meta1.id, id1);
        assert_eq!((meta1.width, meta1.height), (1920, 1080));
        assert!(storage.paths().photo_path(&name1).exists());
        assert!(storage.paths().thumb_path(&name1).exists());

        // O(1) lookup via index
        assert_eq!(storage.find_by_id(&id1), Some(meta1.clone()));

        let listed = storage.list_photos(SortOrder::NewestFirst).unwrap();
        assert_eq!(listed, vec![meta1]);

        assert!(storage.delete_photo(&lock, &id1).unwrap());
        assert!(!storage.paths().photo_path(&name1).exists());
        assert!(!storage.paths().thumb_path(&name1).exists());
        assert!(storage.find_by_id(&id1).is_none());
        assert!(!storage.delete_photo(&lock, &id1).unwrap());
    }

    #[test]
    fn power_loss_recovery_cleans_tmp_and_orphans_but_keeps_photos() {
        let (_root, storage) = setup_storage();
        let lock = storage.acquire_writer_lock().unwrap();

        // 1. Valid committed photo
        let id_ok = PhotoId::from_content(b"valid");
        let ts_ok = Utc.with_ymd_and_hms(2025, 5, 1, 0, 0, 0).unwrap();
        let name_ok = format_photo_filename(ts_ok, &id_ok);
        storage
            .commit_photo(
                &lock,
                &name_ok,
                &make_test_jpeg(800, 600),
                &make_test_jpeg(320, 320),
            )
            .unwrap();

        // 2. Leftover .part files in .tmp/
        fs::write(
            storage.paths().tmp_dir().join("aborted.jpg.photo.part"),
            b"partial",
        )
        .unwrap();
        fs::write(
            storage.paths().tmp_dir().join("aborted.jpg.thumb.part"),
            b"partial",
        )
        .unwrap();

        // 3. Orphan thumb (power cut between phase 1 and phase 2)
        let id_orphan = PhotoId::from_content(b"orphan");
        let name_orphan = format_photo_filename(ts_ok, &id_orphan);
        fs::write(
            storage.paths().thumb_path(&name_orphan),
            make_test_jpeg(320, 320),
        )
        .unwrap();

        // 4. Photo missing its thumb (must NOT be deleted!)
        let id_missing_thumb = PhotoId::from_content(b"no_thumb");
        let name_missing_thumb = format_photo_filename(ts_ok, &id_missing_thumb);
        fs::write(
            storage.paths().photo_path(&name_missing_thumb),
            make_test_jpeg(1024, 768),
        )
        .unwrap();

        let report = storage.recover_and_cleanup(&lock).unwrap();
        assert_eq!(
            report,
            RecoveryReport {
                removed_tmp_files: 2,
                removed_orphan_thumbs: 1,
                photos_missing_thumbs: 1,
            }
        );

        assert!(!storage.paths().thumb_path(&name_orphan).exists());
        assert!(storage.paths().photo_path(&name_ok).exists());
        assert!(storage.paths().photo_path(&name_missing_thumb).exists());
        assert!(storage.find_by_id(&id_ok).is_some());
        assert!(storage.find_by_id(&id_missing_thumb).is_some());
    }

    #[test]
    fn config_load_recovers_from_missing_and_corrupt_files() {
        let (_root, storage) = setup_storage();
        let lock = storage.acquire_writer_lock().unwrap();

        // Missing -> default
        assert_eq!(storage.load_config().unwrap(), AppConfig::default());

        // Corrupt JSON -> default
        fs::write(storage.paths().config_file(), b"{broken json").unwrap();
        assert_eq!(storage.load_config().unwrap(), AppConfig::default());

        // Save valid config -> loads back
        let cfg = AppConfig {
            slideshow_interval_secs: 30,
            timezone: "Europe/Lisbon".to_owned(),
            ..Default::default()
        };
        storage.save_config(&lock, &cfg).unwrap();
        assert_eq!(storage.load_config().unwrap(), cfg);
    }

    #[test]
    fn write_display_info_avoids_redundant_data_writes() {
        let (_root, storage) = setup_storage();
        let info = DisplayInfo {
            width: 1920,
            height: 1080,
            rotation_deg: 90,
        };

        storage.write_display_info(&info).unwrap();
        assert_eq!(storage.read_display_info(), Some(info));

        // Replace data/display.json with same semantic content + extra whitespace;
        // write_display_info with identical DisplayInfo must NOT rewrite it.
        let data_file = storage.paths().display_data_file();
        let custom_bytes = br#"{"width":1920,"height":1080,"rotation_deg":90} "#;
        fs::write(&data_file, custom_bytes).unwrap();

        storage.write_display_info(&info).unwrap();
        assert_eq!(fs::read(&data_file).unwrap(), custom_bytes);

        // Changing a field DOES rewrite data/display.json.
        let info2 = DisplayInfo {
            width: 1280,
            height: 800,
            rotation_deg: 0,
        };
        storage.write_display_info(&info2).unwrap();
        assert_eq!(storage.read_display_info(), Some(info2));
        assert_ne!(fs::read(&data_file).unwrap(), custom_bytes);
    }

    #[test]
    fn has_space_for_enforces_headroom_threshold() {
        const MIB: u64 = 1024 * 1024;
        // Small disk (2 GiB): 5% = 102.4 MiB < 256 MiB, so 256 MiB floor applies.
        let small = StorageStats {
            total_bytes: 2048 * MIB,
            free_bytes: 300 * MIB,
        };
        assert!(has_space_for_stats(small, 44 * MIB));
        assert!(!has_space_for_stats(small, 45 * MIB));

        // Large disk (100 GiB): 5% = 5 GiB > 256 MiB, so 5% threshold applies.
        let large = StorageStats {
            total_bytes: 100 * 1024 * MIB,
            free_bytes: 6 * 1024 * MIB,
        };
        assert!(has_space_for_stats(large, 1024 * MIB));
        assert!(!has_space_for_stats(large, 1025 * MIB));
    }

    #[test]
    fn status_readers_are_tolerant() {
        let (_root, storage) = setup_storage();
        assert_eq!(storage.read_data_status(), DataStatus::Unknown);
        assert_eq!(
            storage.read_network_status().state,
            crate::status::NetworkState::Unknown
        );

        fs::write(storage.paths().data_status_file(), "ok\n").unwrap();
        assert_eq!(storage.read_data_status(), DataStatus::Ok);

        fs::write(
            storage.paths().network_status_file(),
            br#"{"state":"connected","ip":"10.0.0.5"}"#,
        )
        .unwrap();
        let net = storage.read_network_status();
        assert_eq!(net.state, crate::status::NetworkState::Connected);
        assert_eq!(net.ip.as_deref(), Some("10.0.0.5"));
    }

    #[test]
    fn save_config_skips_rewrite_when_unchanged() {
        use std::os::unix::fs::MetadataExt;

        let (_root, storage) = setup_storage();
        let lock = storage.acquire_writer_lock().unwrap();
        storage.recover_and_cleanup(&lock).unwrap();

        let mut cfg = AppConfig::default();
        storage.save_config(&lock, &cfg).unwrap();

        let config_path = storage.paths().config_file();
        let ino_before = fs::metadata(&config_path).unwrap().ino();

        // Saving an identical config must not rewrite or replace the file.
        storage.save_config(&lock, &cfg).unwrap();
        let ino_after = fs::metadata(&config_path).unwrap().ino();
        assert_eq!(ino_before, ino_after);

        // Changing a field DOES rewrite the file (new inode via atomic rename).
        cfg.slideshow_interval_secs = 30;
        storage.save_config(&lock, &cfg).unwrap();
        let ino_changed = fs::metadata(&config_path).unwrap().ino();
        assert_ne!(ino_before, ino_changed);
        assert_eq!(storage.load_config().unwrap().slideshow_interval_secs, 30);
    }
}
