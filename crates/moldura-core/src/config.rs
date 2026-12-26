use chrono::{DateTime, NaiveDateTime, NaiveTime, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};

use crate::error::ConfigError;
use crate::types::{NightDimSchedule, SortOrder, UpdateSettings};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default = "default_slideshow_interval_secs")]
    pub slideshow_interval_secs: u64,
    #[serde(default)]
    pub sort_order: SortOrder,
    #[serde(default = "default_brightness_pct")]
    pub brightness_pct: u8,
    #[serde(default)]
    pub night_dim: NightDimSchedule,
    #[serde(default = "default_timezone")]
    pub timezone: String,
    #[serde(default)]
    pub updates: UpdateSettings,
}

fn default_slideshow_interval_secs() -> u64 {
    10
}

fn default_brightness_pct() -> u8 {
    100
}

fn default_timezone() -> String {
    "UTC".to_owned()
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            slideshow_interval_secs: default_slideshow_interval_secs(),
            sort_order: SortOrder::default(),
            brightness_pct: default_brightness_pct(),
            night_dim: NightDimSchedule::default(),
            timezone: default_timezone(),
            updates: UpdateSettings::default(),
        }
    }
}

/// Parses a strict `HH:MM` (24-hour) string.
pub fn parse_hhmm(s: &str) -> Option<NaiveTime> {
    let bytes = s.as_bytes();
    if bytes.len() != 5 || bytes[2] != b':' {
        return None;
    }
    if !bytes[0].is_ascii_digit()
        || !bytes[1].is_ascii_digit()
        || !bytes[3].is_ascii_digit()
        || !bytes[4].is_ascii_digit()
    {
        return None;
    }
    NaiveTime::parse_from_str(s, "%H:%M").ok()
}

impl AppConfig {
    /// Clamps out-of-range numeric values silently and rejects malformed
    /// `HH:MM` strings or unknown IANA timezone names.
    pub fn validate(mut self) -> Result<Self, ConfigError> {
        self.slideshow_interval_secs = self.slideshow_interval_secs.clamp(3, 3600);
        self.brightness_pct = self.brightness_pct.clamp(5, 100);
        self.night_dim.brightness_pct = self.night_dim.brightness_pct.clamp(0, 100);

        if parse_hhmm(&self.night_dim.start_hhmm).is_none() {
            return Err(ConfigError::InvalidTimeFormat {
                field: "night_dim.start_hhmm",
                value: self.night_dim.start_hhmm,
            });
        }
        if parse_hhmm(&self.night_dim.end_hhmm).is_none() {
            return Err(ConfigError::InvalidTimeFormat {
                field: "night_dim.end_hhmm",
                value: self.night_dim.end_hhmm,
            });
        }
        self.timezone
            .parse::<Tz>()
            .map_err(|_| ConfigError::UnknownTimezone(self.timezone.clone()))?;

        Ok(self)
    }

    /// Parses the configured IANA timezone.
    pub fn tz(&self) -> Result<Tz, ConfigError> {
        self.timezone
            .parse::<Tz>()
            .map_err(|_| ConfigError::UnknownTimezone(self.timezone.clone()))
    }

    /// Converts a UTC timestamp into local wall-clock time in `self.timezone`.
    /// Falls back to UTC if the timezone string is invalid.
    pub fn local_now(&self, now_utc: DateTime<Utc>) -> NaiveDateTime {
        let tz = self.tz().unwrap_or(chrono_tz::UTC);
        now_utc.with_timezone(&tz).naive_local()
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone as _;

    use super::*;

    #[test]
    fn defaults_and_forward_compat_json() {
        let cfg = AppConfig::default();
        assert_eq!(cfg.slideshow_interval_secs, 10);
        assert_eq!(cfg.sort_order, SortOrder::NewestFirst);
        assert_eq!(cfg.brightness_pct, 100);
        assert!(!cfg.night_dim.enabled);
        assert_eq!(cfg.night_dim.start_hhmm, "22:00");
        assert_eq!(cfg.night_dim.end_hhmm, "07:00");
        assert_eq!(cfg.night_dim.brightness_pct, 15);
        assert_eq!(cfg.timezone, "UTC");
        assert!(cfg.updates.auto_check);
        assert!(!cfg.updates.auto_install);

        // Unknown fields and partial JSON must deserialize cleanly.
        let parsed: AppConfig =
            serde_json::from_str(r#"{"slideshow_interval_secs":20,"future_field":true}"#).unwrap();
        assert_eq!(parsed.slideshow_interval_secs, 20);
        assert_eq!(parsed.timezone, "UTC");
    }

    #[test]
    fn validate_clamps_numbers_and_rejects_bad_strings() {
        let mut cfg = AppConfig {
            slideshow_interval_secs: 1,
            brightness_pct: 2,
            ..AppConfig::default()
        };
        cfg.night_dim.brightness_pct = 200;
        let validated = cfg.validate().unwrap();
        assert_eq!(validated.slideshow_interval_secs, 3);
        assert_eq!(validated.brightness_pct, 5);
        assert_eq!(validated.night_dim.brightness_pct, 100);

        let mut too_high = AppConfig {
            slideshow_interval_secs: 9999,
            brightness_pct: 250,
            ..AppConfig::default()
        };
        too_high.night_dim.brightness_pct = 0;
        let validated = too_high.validate().unwrap();
        assert_eq!(validated.slideshow_interval_secs, 3600);
        assert_eq!(validated.brightness_pct, 100);
        assert_eq!(validated.night_dim.brightness_pct, 0);

        let mut bad_time = AppConfig::default();
        bad_time.night_dim.start_hhmm = "25:00".to_owned();
        assert!(matches!(
            bad_time.validate(),
            Err(ConfigError::InvalidTimeFormat {
                field: "night_dim.start_hhmm",
                ..
            })
        ));

        let mut bad_format = AppConfig::default();
        bad_format.night_dim.end_hhmm = "7:00".to_owned();
        assert!(matches!(
            bad_format.validate(),
            Err(ConfigError::InvalidTimeFormat {
                field: "night_dim.end_hhmm",
                ..
            })
        ));

        let bad_tz = AppConfig {
            timezone: "Mars/Olympus".to_owned(),
            ..AppConfig::default()
        };
        assert!(matches!(
            bad_tz.validate(),
            Err(ConfigError::UnknownTimezone(_))
        ));
    }

    #[test]
    fn local_now_resolves_iana_timezone() {
        let cfg = AppConfig {
            timezone: "Europe/Lisbon".to_owned(),
            ..AppConfig::default()
        }
        .validate()
        .unwrap();

        // Summer time in Lisbon is UTC+1 (WEST).
        let summer_utc = Utc.with_ymd_and_hms(2025, 7, 15, 22, 30, 0).unwrap();
        let local = cfg.local_now(summer_utc);
        assert_eq!(
            local,
            NaiveDateTime::parse_from_str("2025-07-15 23:30:00", "%Y-%m-%d %H:%M:%S").unwrap()
        );

        // Winter time in Lisbon is UTC+0 (WET).
        let winter_utc = Utc.with_ymd_and_hms(2025, 1, 15, 22, 30, 0).unwrap();
        let local = cfg.local_now(winter_utc);
        assert_eq!(
            local,
            NaiveDateTime::parse_from_str("2025-01-15 22:30:00", "%Y-%m-%d %H:%M:%S").unwrap()
        );
    }
}
