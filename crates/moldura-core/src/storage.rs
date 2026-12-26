use anyhow::Result;

use crate::config::AppConfig;
use crate::paths::MolduraPaths;
use crate::status::{DataStatus, NetworkStatus};
use crate::types::{DisplayInfo, PhotoId, PhotoMeta, SortOrder};

#[derive(Debug)]
pub struct WriterLock {
    _private: (),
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
}

impl PhotoStorage {
    pub fn new(paths: MolduraPaths) -> Self {
        Self { paths }
    }

    pub fn paths(&self) -> &MolduraPaths {
        &self.paths
    }

    pub fn ensure_dirs(&self) -> Result<()> {
        todo!("implemented in issue 002")
    }

    pub fn acquire_writer_lock(&self) -> Result<WriterLock> {
        todo!("implemented in issue 002")
    }

    pub fn recover_and_cleanup(&self, _lock: &WriterLock) -> Result<RecoveryReport> {
        todo!("implemented in issue 002")
    }

    pub fn commit_photo(
        &self,
        _lock: &WriterLock,
        _filename: &str,
        _photo_jpeg: &[u8],
        _thumb_jpeg: &[u8],
    ) -> Result<PhotoMeta> {
        todo!("implemented in issue 002")
    }

    pub fn find_by_id(&self, _id: &PhotoId) -> Option<PhotoMeta> {
        todo!("implemented in issue 002")
    }

    pub fn delete_photo(&self, _lock: &WriterLock, _id: &PhotoId) -> Result<bool> {
        todo!("implemented in issue 002")
    }

    pub fn list_photos(&self, _order: SortOrder) -> Result<Vec<PhotoMeta>> {
        todo!("implemented in issue 002")
    }

    pub fn load_config(&self) -> Result<AppConfig> {
        todo!("implemented in issue 002")
    }

    pub fn save_config(&self, _lock: &WriterLock, _cfg: &AppConfig) -> Result<()> {
        todo!("implemented in issue 002")
    }

    pub fn write_display_info(&self, _info: &DisplayInfo) -> Result<()> {
        todo!("implemented in issue 002")
    }

    pub fn read_display_info(&self) -> Option<DisplayInfo> {
        todo!("implemented in issue 002")
    }

    pub fn read_network_status(&self) -> NetworkStatus {
        todo!("implemented in issue 002")
    }

    pub fn read_data_status(&self) -> DataStatus {
        todo!("implemented in issue 002")
    }

    pub fn storage_stats(&self) -> Result<StorageStats> {
        todo!("implemented in issue 002")
    }

    pub fn has_space_for(&self, _incoming_bytes: u64) -> Result<bool> {
        todo!("implemented in issue 002")
    }
}
