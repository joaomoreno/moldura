use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::Result;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher as _};
use tracing::warn;

use crate::index::is_ignored_filename;
use crate::paths::MolduraPaths;

/// Debounce window for coalescing bursts of filesystem events (150–250 ms).
const DEBOUNCE_WINDOW: Duration = Duration::from_millis(180);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageEvent {
    PhotosChanged,
    ConfigChanged,
    StatusChanged,
}

#[derive(Debug)]
pub struct StorageWatcher {
    // Dropped first so notify's sender closes and wakes the debounce thread.
    _watcher: Option<RecommendedWatcher>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for StorageWatcher {
    fn drop(&mut self) {
        drop(self._watcher.take());
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl StorageWatcher {
    /// Starts watching `photos/`, `<data>/config.json`, and `<run>/` status files.
    pub fn start(paths: &MolduraPaths) -> Result<(Self, Receiver<StorageEvent>)> {
        let photos_dir = paths.photos_dir();
        let data_dir = paths.data_dir().to_path_buf();
        let run_dir = paths.run_dir().to_path_buf();
        let config_file = paths.config_file();

        fs::create_dir_all(&photos_dir)?;
        fs::create_dir_all(&data_dir)?;
        fs::create_dir_all(&run_dir)?;

        let (raw_tx, raw_rx) = mpsc::channel::<notify::Result<Event>>();
        let (out_tx, out_rx) = mpsc::channel::<StorageEvent>();

        let mut watcher = notify::recommended_watcher(move |res| {
            let _ = raw_tx.send(res);
        })?;

        watcher.watch(&photos_dir, RecursiveMode::NonRecursive)?;
        watcher.watch(&data_dir, RecursiveMode::NonRecursive)?;
        watcher.watch(&run_dir, RecursiveMode::NonRecursive)?;

        let watch_ctx = WatchContext {
            photos_dir,
            data_dir,
            run_dir,
            config_file,
        };

        let thread = thread::Builder::new()
            .name("moldura-watcher".to_owned())
            .spawn(move || run_debounce_loop(raw_rx, out_tx, watch_ctx))?;

        Ok((
            Self {
                _watcher: Some(watcher),
                thread: Some(thread),
            },
            out_rx,
        ))
    }
}

struct WatchContext {
    photos_dir: PathBuf,
    data_dir: PathBuf,
    run_dir: PathBuf,
    config_file: PathBuf,
}

#[derive(Default)]
struct PendingDeadlines {
    photos: Option<Instant>,
    config: Option<Instant>,
    status: Option<Instant>,
}

impl PendingDeadlines {
    fn next_deadline(&self) -> Option<Instant> {
        [self.photos, self.config, self.status]
            .into_iter()
            .flatten()
            .min()
    }

    fn flush_expired(&mut self, now: Instant, tx: &Sender<StorageEvent>) -> bool {
        if self.photos.is_some_and(|d| now >= d) {
            self.photos = None;
            if tx.send(StorageEvent::PhotosChanged).is_err() {
                return false;
            }
        }
        if self.config.is_some_and(|d| now >= d) {
            self.config = None;
            if tx.send(StorageEvent::ConfigChanged).is_err() {
                return false;
            }
        }
        if self.status.is_some_and(|d| now >= d) {
            self.status = None;
            if tx.send(StorageEvent::StatusChanged).is_err() {
                return false;
            }
        }
        true
    }
}

fn run_debounce_loop(
    raw_rx: Receiver<notify::Result<Event>>,
    out_tx: Sender<StorageEvent>,
    ctx: WatchContext,
) {
    let mut pending = PendingDeadlines::default();

    loop {
        let now = Instant::now();
        if !pending.flush_expired(now, &out_tx) {
            break;
        }

        let recv_res = match pending.next_deadline() {
            Some(deadline) => {
                let wait = deadline.saturating_duration_since(Instant::now());
                raw_rx.recv_timeout(wait)
            }
            None => raw_rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };

        match recv_res {
            Ok(Ok(event)) => {
                let deadline = Instant::now() + DEBOUNCE_WINDOW;
                classify_event(&event, &ctx, deadline, &mut pending);
            }
            Ok(Err(err)) => {
                warn!(error = %err, "filesystem watcher error");
            }
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
}

fn classify_event(
    event: &Event,
    ctx: &WatchContext,
    deadline: Instant,
    pending: &mut PendingDeadlines,
) {
    if matches!(event.kind, EventKind::Access(_)) {
        return;
    }

    for path in &event.paths {
        if is_photo_event(path, &ctx.photos_dir) {
            pending.photos = Some(deadline);
        }
        if is_config_event(path, &ctx.data_dir, &ctx.config_file) {
            pending.config = Some(deadline);
        }
        if is_status_event(path, &ctx.run_dir) {
            pending.status = Some(deadline);
        }
    }
}

fn is_photo_event(path: &Path, photos_dir: &Path) -> bool {
    if path.parent() != Some(photos_dir) {
        return false;
    }
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| !is_ignored_filename(name))
}

fn is_config_event(path: &Path, data_dir: &Path, config_file: &Path) -> bool {
    path == config_file
        || (path.parent() == Some(data_dir)
            && path.file_name().and_then(|n| n.to_str()) == Some("config.json"))
}

fn is_status_event(path: &Path, run_dir: &Path) -> bool {
    if path.parent() != Some(run_dir) {
        return false;
    }
    matches!(
        path.file_name().and_then(|n| n.to_str()),
        Some("network.json" | "data-status" | "time-synced")
    )
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use chrono::{TimeZone as _, Utc};
    use tempfile::tempdir;

    use super::*;
    use crate::config::AppConfig;
    use crate::storage::{atomic_write, PhotoStorage};
    use crate::types::{format_photo_filename, PhotoId};

    fn make_test_jpeg() -> Vec<u8> {
        vec![
            0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x0B, 8, 0x00, 0x10, 0x00, 0x10, 1, 1, 0x11, 0, 0xFF,
            0xD9,
        ]
    }

    fn drain_events(rx: &Receiver<StorageEvent>, timeout: Duration) -> Vec<StorageEvent> {
        let mut events = Vec::new();
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            match rx.recv_timeout(remaining) {
                Ok(ev) => events.push(ev),
                Err(_) => break,
            }
        }
        events
    }

    #[test]
    fn watcher_emits_debounced_events_for_atomic_writes() {
        let root = tempdir().unwrap();
        let paths = MolduraPaths::new(root.path().join("data"), root.path().join("run"));
        let storage = PhotoStorage::new(paths.clone());
        storage.ensure_dirs().unwrap();

        let (_watcher, rx) = StorageWatcher::start(&paths).unwrap();
        let lock = storage.acquire_writer_lock().unwrap();

        // 1. Burst of two photo commits should coalesce into a single PhotosChanged.
        let ts = Utc.with_ymd_and_hms(2025, 6, 1, 12, 0, 0).unwrap();
        let name1 = format_photo_filename(ts, &PhotoId::from_content(b"a"));
        let name2 = format_photo_filename(ts, &PhotoId::from_content(b"b"));
        let jpg = make_test_jpeg();
        storage.commit_photo(&lock, &name1, &jpg, &jpg).unwrap();
        storage.commit_photo(&lock, &name2, &jpg, &jpg).unwrap();

        let ev = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(ev, StorageEvent::PhotosChanged);
        // Ensure debouncing coalesced the burst (no duplicate PhotosChanged).
        assert!(drain_events(&rx, Duration::from_millis(300)).is_empty());

        // 2. Atomic config replacement emits ConfigChanged.
        storage.save_config(&lock, &AppConfig::default()).unwrap();
        let ev = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(ev, StorageEvent::ConfigChanged);

        // 3. Atomic status replacement emits StatusChanged; heartbeat does NOT.
        fs::write(paths.display_heartbeat_file(), b"1").unwrap();
        assert!(drain_events(&rx, Duration::from_millis(300)).is_empty());

        atomic_write(
            paths.run_dir(),
            &paths.network_status_file(),
            br#"{"state":"connected"}"#,
        )
        .unwrap();
        let ev = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(ev, StorageEvent::StatusChanged);
    }
}
