use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ConfigError {
    #[error("invalid HH:MM time format for `{field}`: `{value}`")]
    InvalidTimeFormat { field: &'static str, value: String },

    #[error("unknown IANA timezone: `{0}`")]
    UnknownTimezone(String),
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum PhotoIdError {
    #[error("photo id must be 12 lowercase hex characters, got length {0}")]
    InvalidLength(usize),

    #[error("photo id contains invalid character `{0}` (expected [0-9a-f])")]
    InvalidChar(char),
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum FilenameError {
    #[error("invalid photo filename `{0}` (expected <YYYYMMDDTHHMMSSZ>_<id>.jpg)")]
    InvalidFormat(String),

    #[error("invalid timestamp in photo filename: `{0}`")]
    InvalidTimestamp(String),

    #[error(transparent)]
    InvalidPhotoId(#[from] PhotoIdError),
}

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    #[error(transparent)]
    Config(#[from] ConfigError),

    #[error(transparent)]
    PhotoId(#[from] PhotoIdError),

    #[error(transparent)]
    Filename(#[from] FilenameError),

    #[error("writer lock is already held by another process")]
    WriterLockHeld,

    #[error(transparent)]
    Other(#[from] anyhow::Error),
}
