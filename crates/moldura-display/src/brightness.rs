use std::fs;
use std::path::{Path, PathBuf};

use chrono::NaiveTime;
use moldura_core::{parse_hhmm, AppConfig};

/// Default Linux sysfs backlight directory.
pub const DEFAULT_SYS_BACKLIGHT_ROOT: &str = "/sys/class/backlight";

/// While no usable hardware backlight is active, re-scan sysfs every this many
/// `update()` calls (~1 s each). Backlight drivers for DSI panels are loaded
/// asynchronously by udev and can appear after `moldura-display` starts.
const RESCAN_EVERY_UPDATES: u32 = 30;

/// How many times a backlight whose writes failed (e.g. `EACCES` before the udev
/// permission rule ran) is retried before giving up on it for good.
const MAX_FAILED_BACKLIGHT_RETRIES: u32 = 5;

/// Computed brightness state for the current frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BrightnessOutput {
    /// Alpha (`0.0` = full brightness, `0.95` = nearly black overlay, `1.0` = 0% screen-off)
    /// for the software dimming fallback when no hardware backlight is active.
    pub software_dim_alpha: f32,
    /// Effective brightness percentage (`0..=100`).
    pub effective_pct: u8,
    /// `false` only when `effective_pct == 0` (night window with `night_dim.brightness_pct == 0`).
    /// Downstream display loop turns the panel off via DPMS when `false`.
    pub screen_on: bool,
}

#[derive(Debug)]
struct HardwareBacklight {
    brightness_path: PathBuf,
    max_brightness: u32,
    last_written: Option<u32>,
    write_failed: bool,
}

/// Controls display brightness via sysfs hardware PWM backlight when available,
/// falling back to a software black-overlay alpha otherwise.
#[derive(Debug)]
pub struct BrightnessController {
    backlight: Option<HardwareBacklight>,
    sys_backlight_root: PathBuf,
    updates_since_rescan: u32,
    failed_retries_left: u32,
}

impl BrightnessController {
    /// Scans `sys_backlight_root` (typically `/sys/class/backlight`) for the first
    /// backlight device containing readable `max_brightness` (> 0) and `brightness` files.
    ///
    /// If none is usable yet, `update()` keeps re-scanning periodically.
    pub fn discover(sys_backlight_root: &Path) -> Self {
        Self {
            backlight: scan_backlight(sys_backlight_root),
            sys_backlight_root: sys_backlight_root.to_path_buf(),
            updates_since_rescan: 0,
            failed_retries_left: MAX_FAILED_BACKLIGHT_RETRIES,
        }
    }

    /// Re-scans sysfs while no usable hardware backlight is active (rate limited).
    fn maybe_rescan(&mut self) {
        if self.has_hardware_backlight() {
            self.updates_since_rescan = 0;
            return;
        }
        self.updates_since_rescan += 1;
        if self.updates_since_rescan < RESCAN_EVERY_UPDATES {
            return;
        }
        self.updates_since_rescan = 0;

        let previously_failed = self.backlight.as_ref().is_some_and(|b| b.write_failed);
        if previously_failed {
            if self.failed_retries_left == 0 {
                return;
            }
            self.failed_retries_left -= 1;
        }
        if let Some(found) = scan_backlight(&self.sys_backlight_root) {
            self.backlight = Some(found);
        }
    }

    /// Returns `true` if a usable hardware backlight was discovered and has not failed writes.
    pub fn has_hardware_backlight(&self) -> bool {
        self.backlight.as_ref().is_some_and(|b| !b.write_failed)
    }

    /// Evaluates the effective brightness for `now_local` and updates the hardware
    /// backlight if present (writing sysfs only when the scaled value changes).
    ///
    /// - `now_local` must be in the user's configured IANA timezone (`config.local_now(Utc::now())`).
    /// - When `time_is_synced` is `false`, `night_dim` is ignored so an unsynced RTC never dims at noon.
    /// - When `wake_override` is `true`, day `config.brightness_pct` and `screen_on = true` are forced.
    pub fn update(
        &mut self,
        config: &AppConfig,
        now_local: NaiveTime,
        time_is_synced: bool,
        wake_override: bool,
    ) -> BrightnessOutput {
        self.maybe_rescan();

        let in_night_dim = time_is_synced
            && config.night_dim.enabled
            && !wake_override
            && is_in_night_window(
                now_local,
                &config.night_dim.start_hhmm,
                &config.night_dim.end_hhmm,
            );

        let effective_pct = if in_night_dim {
            config.night_dim.brightness_pct.clamp(0, 100)
        } else {
            config.brightness_pct.clamp(5, 100)
        };
        let screen_on = effective_pct > 0;

        if let Some(hw) = self.backlight.as_mut().filter(|b| !b.write_failed) {
            let target = scale_brightness(effective_pct, hw.max_brightness);
            if hw.last_written == Some(target) {
                return BrightnessOutput {
                    software_dim_alpha: 0.0,
                    effective_pct,
                    screen_on,
                };
            }

            match fs::write(&hw.brightness_path, target.to_string()) {
                Ok(()) => {
                    hw.last_written = Some(target);
                    return BrightnessOutput {
                        software_dim_alpha: 0.0,
                        effective_pct,
                        screen_on,
                    };
                }
                Err(err) => {
                    tracing::warn!(
                        path = %hw.brightness_path.display(),
                        error = %err,
                        "failed to write hardware backlight; falling back to software dimming"
                    );
                    hw.write_failed = true;
                }
            }
        }

        BrightnessOutput {
            software_dim_alpha: software_alpha_for_pct(effective_pct),
            effective_pct,
            screen_on,
        }
    }
}

fn scan_backlight(sys_backlight_root: &Path) -> Option<HardwareBacklight> {
    let entries = fs::read_dir(sys_backlight_root).ok()?;

    let mut dirs: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .collect();
    dirs.sort();

    for dir in dirs {
        let max_path = dir.join("max_brightness");
        let brightness_path = dir.join("brightness");
        if !max_path.is_file() || !brightness_path.is_file() {
            continue;
        }
        let Ok(raw_max) = fs::read_to_string(&max_path) else {
            continue;
        };
        let Ok(max_brightness) = raw_max.trim().parse::<u32>() else {
            continue;
        };
        if max_brightness == 0 {
            continue;
        }

        tracing::info!(
            device = %dir.display(),
            max_brightness,
            "discovered hardware backlight"
        );
        return Some(HardwareBacklight {
            brightness_path,
            max_brightness,
            last_written: None,
            write_failed: false,
        });
    }

    None
}

fn scale_brightness(effective_pct: u8, max_brightness: u32) -> u32 {
    if effective_pct == 0 {
        return 0;
    }
    let scaled = ((u64::from(effective_pct) * u64::from(max_brightness) + 50) / 100) as u32;
    scaled.clamp(1, max_brightness)
}

fn software_alpha_for_pct(effective_pct: u8) -> f32 {
    if effective_pct == 0 {
        return 1.0;
    }
    (1.0 - (f32::from(effective_pct) / 100.0)).clamp(0.0, 0.95)
}

/// Evaluates whether `now` falls inside the half-open `[start, end)` night window.
///
/// Supports both same-day ranges (e.g. `01:00`–`06:00`) and midnight-crossing ranges
/// (e.g. `22:00`–`07:00`). When `start == end` or either string is not valid `HH:MM`,
/// the window is treated as inactive (`false`).
pub fn is_in_night_window(now: NaiveTime, start_hhmm: &str, end_hhmm: &str) -> bool {
    let (Some(start), Some(end)) = (parse_hhmm(start_hhmm), parse_hhmm(end_hhmm)) else {
        return false;
    };

    if start == end {
        return false;
    }

    if start < end {
        now >= start && now < end
    } else {
        now >= start || now < end
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use chrono::{TimeZone as _, Utc};
    use tempfile::tempdir;

    use super::*;

    fn time(h: u32, m: u32) -> NaiveTime {
        NaiveTime::from_hms_opt(h, m, 0).unwrap()
    }

    fn create_mock_backlight(
        root: &Path,
        name: &str,
        max_brightness: &str,
        initial: &str,
    ) -> PathBuf {
        let dir = root.join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("max_brightness"), max_brightness).unwrap();
        fs::write(dir.join("brightness"), initial).unwrap();
        dir
    }

    #[test]
    fn night_window_same_day_and_midnight_crossing() {
        // Midnight-crossing: 22:00 - 07:00
        assert!(is_in_night_window(time(22, 0), "22:00", "07:00"));
        assert!(is_in_night_window(time(23, 30), "22:00", "07:00"));
        assert!(is_in_night_window(time(2, 0), "22:00", "07:00"));
        assert!(is_in_night_window(time(6, 59), "22:00", "07:00"));
        assert!(!is_in_night_window(time(7, 0), "22:00", "07:00"));
        assert!(!is_in_night_window(time(12, 0), "22:00", "07:00"));

        // Same-day: 01:00 - 06:00
        assert!(!is_in_night_window(time(0, 59), "01:00", "06:00"));
        assert!(is_in_night_window(time(1, 0), "01:00", "06:00"));
        assert!(is_in_night_window(time(3, 30), "01:00", "06:00"));
        assert!(!is_in_night_window(time(6, 0), "01:00", "06:00"));

        // Equal start and end -> inactive
        assert!(!is_in_night_window(time(22, 0), "22:00", "22:00"));
        assert!(!is_in_night_window(time(0, 0), "00:00", "00:00"));

        // Invalid strings -> inactive
        assert!(!is_in_night_window(time(23, 0), "bad", "07:00"));
        assert!(!is_in_night_window(time(23, 0), "22:00", "7:00"));
    }

    #[test]
    fn discovers_hardware_backlight_scales_and_writes_only_on_change() {
        let tmp = tempdir().unwrap();
        // Invalid entry with max_brightness = 0 should be skipped
        create_mock_backlight(tmp.path(), "00_invalid", "0\n", "0\n");
        let dev = create_mock_backlight(tmp.path(), "10_rpi_backlight", "255\n", "255\n");

        let mut ctrl = BrightnessController::discover(tmp.path());
        assert!(ctrl.has_hardware_backlight());

        let mut cfg = AppConfig {
            brightness_pct: 80,
            ..AppConfig::default()
        };
        cfg.night_dim.enabled = true;
        cfg.night_dim.start_hhmm = "22:00".to_owned();
        cfg.night_dim.end_hhmm = "07:00".to_owned();
        cfg.night_dim.brightness_pct = 20;

        // Day update -> 80% of 255 = 204
        let out = ctrl.update(&cfg, time(12, 0), true, false);
        assert_eq!(
            out,
            BrightnessOutput {
                software_dim_alpha: 0.0,
                effective_pct: 80,
                screen_on: true,
            }
        );
        assert_eq!(fs::read_to_string(dev.join("brightness")).unwrap(), "204");

        // Overwrite file externally with sentinel to verify no redundant write when target unchanged
        fs::write(dev.join("brightness"), "sentinel").unwrap();
        let out2 = ctrl.update(&cfg, time(12, 5), true, false);
        assert_eq!(out2.effective_pct, 80);
        assert_eq!(
            fs::read_to_string(dev.join("brightness")).unwrap(),
            "sentinel"
        );

        // Night update -> 20% of 255 = 51
        let out3 = ctrl.update(&cfg, time(23, 30), true, false);
        assert_eq!(out3.effective_pct, 20);
        assert_eq!(out3.software_dim_alpha, 0.0);
        assert!(out3.screen_on);
        assert_eq!(fs::read_to_string(dev.join("brightness")).unwrap(), "51");
    }

    #[test]
    fn falls_back_to_software_overlay_when_no_backlight_exists() {
        let tmp = tempdir().unwrap();
        let mut ctrl = BrightnessController::discover(tmp.path());
        assert!(!ctrl.has_hardware_backlight());

        let mut cfg = AppConfig {
            brightness_pct: 100,
            ..AppConfig::default()
        };
        cfg.night_dim.enabled = true;
        cfg.night_dim.brightness_pct = 25;

        let day = ctrl.update(&cfg, time(14, 0), true, false);
        assert_eq!(day.effective_pct, 100);
        assert!((day.software_dim_alpha - 0.0).abs() < f32::EPSILON);
        assert!(day.screen_on);

        let night = ctrl.update(&cfg, time(23, 0), true, false);
        assert_eq!(night.effective_pct, 25);
        assert!((night.software_dim_alpha - 0.75).abs() < 1e-6);
        assert!(night.screen_on);
    }

    #[test]
    fn falls_back_gracefully_on_sysfs_write_permission_error() {
        let tmp = tempdir().unwrap();
        let dev = create_mock_backlight(tmp.path(), "rpi_backlight", "255\n", "255\n");
        let brightness_file = dev.join("brightness");
        let mut perms = fs::metadata(&brightness_file).unwrap().permissions();
        perms.set_mode(0o444);
        fs::set_permissions(&brightness_file, perms).unwrap();

        let mut ctrl = BrightnessController::discover(tmp.path());
        assert!(ctrl.has_hardware_backlight());

        let cfg = AppConfig {
            brightness_pct: 60,
            ..AppConfig::default()
        };
        let out = ctrl.update(&cfg, time(12, 0), true, false);
        assert!(!ctrl.has_hardware_backlight());
        assert_eq!(out.effective_pct, 60);
        assert!((out.software_dim_alpha - 0.40).abs() < 1e-6);
        assert!(out.screen_on);

        // Restore write permission so tempdir cleanup succeeds cleanly
        let mut perms = fs::metadata(&brightness_file).unwrap().permissions();
        perms.set_mode(0o644);
        fs::set_permissions(&brightness_file, perms).unwrap();
    }

    #[test]
    fn picks_up_backlight_that_appears_after_startup() {
        let tmp = tempdir().unwrap();
        let mut ctrl = BrightnessController::discover(tmp.path());
        assert!(!ctrl.has_hardware_backlight());

        let cfg = AppConfig {
            brightness_pct: 50,
            ..AppConfig::default()
        };

        // Driver loads later (udev coldplug of the DSI panel backlight module).
        let dev = create_mock_backlight(tmp.path(), "rpi_backlight", "100\n", "100\n");

        for _ in 0..RESCAN_EVERY_UPDATES - 1 {
            let out = ctrl.update(&cfg, time(12, 0), true, false);
            assert!(out.software_dim_alpha > 0.0, "still software dimming");
        }
        let out = ctrl.update(&cfg, time(12, 0), true, false);
        assert!(ctrl.has_hardware_backlight());
        assert_eq!(out.software_dim_alpha, 0.0);
        assert_eq!(fs::read_to_string(dev.join("brightness")).unwrap(), "50");
    }

    #[test]
    fn retries_failed_backlight_after_permissions_are_fixed() {
        let tmp = tempdir().unwrap();
        let dev = create_mock_backlight(tmp.path(), "rpi_backlight", "255\n", "255\n");
        let brightness_file = dev.join("brightness");
        let set_mode = |mode| {
            let mut perms = fs::metadata(&brightness_file).unwrap().permissions();
            perms.set_mode(mode);
            fs::set_permissions(&brightness_file, perms).unwrap();
        };
        set_mode(0o444);

        let mut ctrl = BrightnessController::discover(tmp.path());
        let cfg = AppConfig {
            brightness_pct: 100,
            ..AppConfig::default()
        };
        if fs::write(&brightness_file, "1").is_ok() {
            // Running as root: permission bits are not enforced; nothing to test.
            set_mode(0o644);
            return;
        }
        ctrl.update(&cfg, time(12, 0), true, false);
        assert!(!ctrl.has_hardware_backlight());

        // udev rule fixes the permissions.
        set_mode(0o644);
        for _ in 0..RESCAN_EVERY_UPDATES {
            ctrl.update(&cfg, time(12, 0), true, false);
        }
        assert!(ctrl.has_hardware_backlight());
        assert_eq!(fs::read_to_string(&brightness_file).unwrap(), "255");
    }

    #[test]
    fn unsynced_rtc_ignores_night_dim() {
        let tmp = tempdir().unwrap();
        let mut ctrl = BrightnessController::discover(tmp.path());

        let mut cfg = AppConfig {
            brightness_pct: 90,
            ..AppConfig::default()
        };
        cfg.night_dim.enabled = true;
        cfg.night_dim.start_hhmm = "22:00".to_owned();
        cfg.night_dim.end_hhmm = "07:00".to_owned();
        cfg.night_dim.brightness_pct = 0;

        let out = ctrl.update(&cfg, time(23, 30), false, false);
        assert_eq!(out.effective_pct, 90);
        assert!(out.screen_on);
        assert!((out.software_dim_alpha - 0.10).abs() < 1e-6);
    }

    #[test]
    fn zero_pct_night_turns_screen_off_and_wake_override_restores_day() {
        let tmp = tempdir().unwrap();
        let dev = create_mock_backlight(tmp.path(), "rpi_backlight", "255\n", "255\n");
        let mut ctrl = BrightnessController::discover(tmp.path());

        let mut cfg = AppConfig {
            brightness_pct: 80,
            ..AppConfig::default()
        };
        cfg.night_dim.enabled = true;
        cfg.night_dim.start_hhmm = "22:00".to_owned();
        cfg.night_dim.end_hhmm = "07:00".to_owned();
        cfg.night_dim.brightness_pct = 0;

        let night = ctrl.update(&cfg, time(2, 0), true, false);
        assert_eq!(night.effective_pct, 0);
        assert!(!night.screen_on);
        assert_eq!(fs::read_to_string(dev.join("brightness")).unwrap(), "0");

        let woken = ctrl.update(&cfg, time(2, 0), true, true);
        assert_eq!(woken.effective_pct, 80);
        assert!(woken.screen_on);
        assert_eq!(fs::read_to_string(dev.join("brightness")).unwrap(), "204");
    }

    #[test]
    fn evaluates_night_window_in_configured_iana_timezone() {
        let tmp = tempdir().unwrap();
        let mut ctrl = BrightnessController::discover(tmp.path());

        let mut cfg = AppConfig {
            brightness_pct: 100,
            timezone: "Europe/Lisbon".to_owned(),
            ..AppConfig::default()
        };
        cfg.night_dim.enabled = true;
        cfg.night_dim.start_hhmm = "22:00".to_owned();
        cfg.night_dim.end_hhmm = "07:00".to_owned();
        cfg.night_dim.brightness_pct = 15;
        let cfg = cfg.validate().unwrap();

        // 21:30 UTC in July is 22:30 WEST (Europe/Lisbon) -> inside 22:00-07:00 night window.
        let summer_utc = Utc.with_ymd_and_hms(2025, 7, 15, 21, 30, 0).unwrap();
        let local_summer = cfg.local_now(summer_utc).time();
        let out_summer = ctrl.update(&cfg, local_summer, true, false);
        assert_eq!(out_summer.effective_pct, 15);

        // 21:30 UTC in January is 21:30 WET (Europe/Lisbon) -> outside 22:00-07:00 night window.
        let winter_utc = Utc.with_ymd_and_hms(2025, 1, 15, 21, 30, 0).unwrap();
        let local_winter = cfg.local_now(winter_utc).time();
        let out_winter = ctrl.update(&cfg, local_winter, true, false);
        assert_eq!(out_winter.effective_pct, 100);
    }
}
