use std::sync::mpsc::Receiver;

use anyhow::Result;

use crate::paths::MolduraPaths;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageEvent {
    PhotosChanged,
    ConfigChanged,
    StatusChanged,
}

#[derive(Debug)]
pub struct StorageWatcher {
    _private: (),
}

impl StorageWatcher {
    pub fn start(_paths: &MolduraPaths) -> Result<(Self, Receiver<StorageEvent>)> {
        todo!("implemented in issue 002")
    }
}
