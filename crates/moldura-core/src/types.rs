use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, NaiveDateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{FilenameError, PhotoIdError};

/// Validated 12-character lowercase hex identifier derived from the first
/// 12 hex characters of the SHA-256 of the original uploaded bytes.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct PhotoId(String);

impl PhotoId {
    /// Derives a `PhotoId` from the original uploaded file bytes.
    pub fn from_content(bytes: &[u8]) -> Self {
        let digest = Sha256::digest(bytes);
        let mut hex = String::with_capacity(12);
        for byte in &digest[..6] {
            use std::fmt::Write as _;
            let _ = write!(hex, "{byte:02x}");
        }
        Self(hex)
    }

    /// Validates and constructs a `PhotoId` from an existing string.
    pub fn parse(s: &str) -> Result<Self, PhotoIdError> {
        if s.len() != 12 {
            return Err(PhotoIdError::InvalidLength(s.len()));
        }
        for ch in s.chars() {
            if !matches!(ch, '0'..='9' | 'a'..='f') {
                return Err(PhotoIdError::InvalidChar(ch));
            }
        }
        Ok(Self(s.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for PhotoId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PhotoId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for PhotoId {
    type Err = PhotoIdError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl<'de> Deserialize<'de> for PhotoId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        Self::parse(&s).map_err(serde::de::Error::custom)
    }
}

/// Formats the canonical photo/thumb filename: `<YYYYMMDDTHHMMSSZ>_<id>.jpg`.
pub fn format_photo_filename(taken_at: DateTime<Utc>, id: &PhotoId) -> String {
    format!("{}_{}.jpg", taken_at.format("%Y%m%dT%H%M%SZ"), id.as_str())
}

/// Parses `<YYYYMMDDTHHMMSSZ>_<id>.jpg` into `(taken_at, id)`.
pub fn parse_photo_filename(filename: &str) -> Result<(DateTime<Utc>, PhotoId), FilenameError> {
    let stem = filename
        .strip_suffix(".jpg")
        .ok_or_else(|| FilenameError::InvalidFormat(filename.to_owned()))?;
    let (ts_part, id_part) = stem
        .split_once('_')
        .ok_or_else(|| FilenameError::InvalidFormat(filename.to_owned()))?;
    if ts_part.len() != 16 || !ts_part.ends_with('Z') {
        return Err(FilenameError::InvalidTimestamp(ts_part.to_owned()));
    }
    let naive = NaiveDateTime::parse_from_str(ts_part, "%Y%m%dT%H%M%SZ")
        .map_err(|_| FilenameError::InvalidTimestamp(ts_part.to_owned()))?;
    let id = PhotoId::parse(id_part)?;
    Ok((naive.and_utc(), id))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhotoMeta {
    pub id: PhotoId,
    pub filename: String,
    pub taken_at: DateTime<Utc>,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayInfo {
    #[serde(default = "default_display_width")]
    pub width: u32,
    #[serde(default = "default_display_height")]
    pub height: u32,
    #[serde(default)]
    pub rotation_deg: u16,
}

fn default_display_width() -> u32 {
    1920
}

fn default_display_height() -> u32 {
    1080
}

impl Default for DisplayInfo {
    fn default() -> Self {
        Self {
            width: default_display_width(),
            height: default_display_height(),
            rotation_deg: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SortOrder {
    #[default]
    #[serde(rename = "desc", alias = "newest_first", alias = "NewestFirst")]
    NewestFirst,
    #[serde(rename = "asc", alias = "oldest_first", alias = "OldestFirst")]
    OldestFirst,
    #[serde(rename = "shuffle", alias = "Shuffle")]
    Shuffle,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NightDimSchedule {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_night_start")]
    pub start_hhmm: String,
    #[serde(default = "default_night_end")]
    pub end_hhmm: String,
    #[serde(default = "default_night_brightness_pct")]
    pub brightness_pct: u8,
}

fn default_night_start() -> String {
    "22:00".to_owned()
}

fn default_night_end() -> String {
    "07:00".to_owned()
}

fn default_night_brightness_pct() -> u8 {
    15
}

impl Default for NightDimSchedule {
    fn default() -> Self {
        Self {
            enabled: false,
            start_hhmm: default_night_start(),
            end_hhmm: default_night_end(),
            brightness_pct: default_night_brightness_pct(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateSettings {
    #[serde(default = "default_auto_check")]
    pub auto_check: bool,
    #[serde(default)]
    pub auto_install: bool,
}

fn default_auto_check() -> bool {
    true
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            auto_check: default_auto_check(),
            auto_install: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone as _;

    use super::*;

    #[test]
    fn photo_id_from_content_is_deterministic_12_hex() {
        let id1 = PhotoId::from_content(b"hello moldura");
        let id2 = PhotoId::from_content(b"hello moldura");
        let id3 = PhotoId::from_content(b"different");
        assert_eq!(id1, id2);
        assert_ne!(id1, id3);
        assert_eq!(id1.as_str().len(), 12);
        assert!(id1
            .as_str()
            .chars()
            .all(|c| matches!(c, '0'..='9' | 'a'..='f')));
    }

    #[test]
    fn photo_id_parse_rejects_invalid() {
        assert!(PhotoId::parse("0123456789ab").is_ok());
        assert!(PhotoId::parse("0123456789a").is_err());
        assert!(PhotoId::parse("0123456789abc").is_err());
        assert!(PhotoId::parse("0123456789AB").is_err());
        assert!(PhotoId::parse("../etc/passw").is_err());
    }

    #[test]
    fn filename_roundtrip_and_rejection() {
        let id = PhotoId::from_content(b"sample image");
        let ts = Utc.with_ymd_and_hms(2025, 3, 14, 9, 26, 53).unwrap();
        let name = format_photo_filename(ts, &id);
        assert_eq!(name, format!("20250314T092653Z_{}.jpg", id.as_str()));

        let (parsed_ts, parsed_id) = parse_photo_filename(&name).unwrap();
        assert_eq!(parsed_ts, ts);
        assert_eq!(parsed_id, id);

        assert!(parse_photo_filename("bad.png").is_err());
        assert!(parse_photo_filename("20250314T092653_0123456789ab.jpg").is_err());
        assert!(parse_photo_filename("20251314T092653Z_0123456789ab.jpg").is_err());
        assert!(parse_photo_filename("20250314T092653Z_nothex123456.jpg").is_err());
    }
}
