use std::path::Path;

use chrono::{DateTime, Utc};
use chrono_tz::Tz;
use moldura_core::{DisplayInfo, PhotoId};
use thiserror::Error;

#[derive(Debug, Clone)]
pub struct ProcessedPhoto {
    pub id: PhotoId,
    pub filename: String,
    pub taken_at: DateTime<Utc>,
    pub width: u32,
    pub height: u32,
    pub photo_jpeg: Vec<u8>,
    pub thumb_jpeg: Vec<u8>,
}

#[derive(Debug, Error)]
pub enum ProcessError {
    #[error("unsupported format: {0}")]
    UnsupportedFormat(String),

    #[error("HEIC/HEIF photos aren't supported. On iPhone, upload through Safari (which converts automatically) or set Settings -> Camera -> Formats -> Most Compatible.")]
    Heic,

    #[error("image too large ({megapixels:.1} MP, max 50 MP)")]
    ImageTooLarge { megapixels: f32 },

    #[error("failed to decode image: {0}")]
    DecodeFailed(String),

    #[error("failed to encode image: {0}")]
    EncodeFailed(String),
}

#[derive(Debug, Clone, Copy)]
pub struct TimeHints {
    pub last_modified: Option<DateTime<Utc>>,
    pub client_now: Option<DateTime<Utc>>,
    pub server_time_synced: bool,
    pub timezone: Tz,
}

pub fn process_upload(
    _source: &Path,
    _id: PhotoId,
    _target: DisplayInfo,
    _hints: TimeHints,
) -> Result<ProcessedPhoto, ProcessError> {
    todo!("implemented in issue 003")
}
