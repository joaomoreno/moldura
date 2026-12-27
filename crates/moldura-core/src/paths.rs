use std::path::{Path, PathBuf};

pub const DEFAULT_DATA_DIR: &str = "/data";
pub const DEFAULT_RUN_DIR: &str = "/run/moldura";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MolduraPaths {
    data_dir: PathBuf,
    run_dir: PathBuf,
}

impl MolduraPaths {
    pub fn new(data_dir: impl Into<PathBuf>, run_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            run_dir: run_dir.into(),
        }
    }

    /// Reads `MOLDURA_DATA_DIR` (default `/data`) and `MOLDURA_RUN_DIR` (default `/run/moldura`).
    pub fn from_env() -> Self {
        let data_dir = env_or_default("MOLDURA_DATA_DIR", DEFAULT_DATA_DIR);
        let run_dir = env_or_default("MOLDURA_RUN_DIR", DEFAULT_RUN_DIR);
        Self::new(data_dir, run_dir)
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn run_dir(&self) -> &Path {
        &self.run_dir
    }

    pub fn photos_dir(&self) -> PathBuf {
        self.data_dir.join("photos")
    }

    pub fn thumbs_dir(&self) -> PathBuf {
        self.data_dir.join("thumbs")
    }

    pub fn tmp_dir(&self) -> PathBuf {
        self.data_dir.join(".tmp")
    }

    pub fn upload_staging_dir(&self) -> PathBuf {
        self.run_dir.join("upload-staging")
    }

    pub fn config_file(&self) -> PathBuf {
        self.data_dir.join("config.json")
    }

    pub fn display_run_file(&self) -> PathBuf {
        self.run_dir.join("display.json")
    }

    pub fn display_data_file(&self) -> PathBuf {
        self.data_dir.join("display.json")
    }

    pub fn time_synced_marker(&self) -> PathBuf {
        self.run_dir.join("time-synced")
    }

    /// Present once the Raspberry Pi firmware reported under-voltage since boot
    /// (written by `S16power-monitor`).
    pub fn undervoltage_marker(&self) -> PathBuf {
        self.run_dir.join("undervoltage")
    }

    pub fn network_status_file(&self) -> PathBuf {
        self.run_dir.join("network.json")
    }

    pub fn data_status_file(&self) -> PathBuf {
        self.run_dir.join("data-status")
    }

    pub fn display_heartbeat_file(&self) -> PathBuf {
        self.run_dir.join("display.heartbeat")
    }

    pub fn writer_lock_file(&self) -> PathBuf {
        self.data_dir.join(".writer.lock")
    }

    pub fn wifi_conf_file(&self) -> PathBuf {
        self.data_dir.join("wifi.conf")
    }

    pub fn wifi_scan_file(&self) -> PathBuf {
        self.run_dir.join("wifi-scan.json")
    }

    pub fn session_key_file(&self) -> PathBuf {
        self.data_dir.join(".session-key")
    }

    pub fn update_dir(&self) -> PathBuf {
        self.data_dir.join("update")
    }

    pub fn photo_path(&self, filename: &str) -> PathBuf {
        self.photos_dir().join(filename)
    }

    pub fn thumb_path(&self, filename: &str) -> PathBuf {
        self.thumbs_dir().join(filename)
    }
}

impl Default for MolduraPaths {
    fn default() -> Self {
        Self::new(DEFAULT_DATA_DIR, DEFAULT_RUN_DIR)
    }
}

fn env_or_default(var: &str, default: &str) -> PathBuf {
    match std::env::var_os(var) {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => PathBuf::from(default),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_resolution_matches_contract() {
        let paths = MolduraPaths::new("/tmp/moldura-data", "/tmp/moldura-run");
        assert_eq!(paths.data_dir(), Path::new("/tmp/moldura-data"));
        assert_eq!(paths.run_dir(), Path::new("/tmp/moldura-run"));
        assert_eq!(paths.photos_dir(), Path::new("/tmp/moldura-data/photos"));
        assert_eq!(paths.thumbs_dir(), Path::new("/tmp/moldura-data/thumbs"));
        assert_eq!(paths.tmp_dir(), Path::new("/tmp/moldura-data/.tmp"));
        assert_eq!(
            paths.upload_staging_dir(),
            Path::new("/tmp/moldura-run/upload-staging")
        );
        assert_eq!(
            paths.config_file(),
            Path::new("/tmp/moldura-data/config.json")
        );
        assert_eq!(
            paths.display_run_file(),
            Path::new("/tmp/moldura-run/display.json")
        );
        assert_eq!(
            paths.display_data_file(),
            Path::new("/tmp/moldura-data/display.json")
        );
        assert_eq!(
            paths.time_synced_marker(),
            Path::new("/tmp/moldura-run/time-synced")
        );
        assert_eq!(
            paths.undervoltage_marker(),
            Path::new("/tmp/moldura-run/undervoltage")
        );
        assert_eq!(
            paths.network_status_file(),
            Path::new("/tmp/moldura-run/network.json")
        );
        assert_eq!(
            paths.data_status_file(),
            Path::new("/tmp/moldura-run/data-status")
        );
        assert_eq!(
            paths.display_heartbeat_file(),
            Path::new("/tmp/moldura-run/display.heartbeat")
        );
        assert_eq!(
            paths.writer_lock_file(),
            Path::new("/tmp/moldura-data/.writer.lock")
        );
        assert_eq!(
            paths.photo_path("20250101T000000Z_0123456789ab.jpg"),
            Path::new("/tmp/moldura-data/photos/20250101T000000Z_0123456789ab.jpg")
        );
        assert_eq!(
            paths.thumb_path("20250101T000000Z_0123456789ab.jpg"),
            Path::new("/tmp/moldura-data/thumbs/20250101T000000Z_0123456789ab.jpg")
        );
    }
}
