use std::path::Path;

use anyhow::Result;

use crate::types::{PhotoId, PhotoMeta, SortOrder};

#[derive(Debug, Default)]
pub struct PhotoIndex {
    _private: (),
}

impl PhotoIndex {
    pub fn new() -> Self {
        Self { _private: () }
    }

    pub fn refresh(&mut self, _photos_dir: &Path) -> Result<()> {
        todo!("implemented in issue 002")
    }

    pub fn find_by_id(&self, _id: &PhotoId) -> Option<PhotoMeta> {
        todo!("implemented in issue 002")
    }

    pub fn list(&self, _order: SortOrder) -> Vec<PhotoMeta> {
        todo!("implemented in issue 002")
    }
}
