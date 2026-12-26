use std::path::Path;

use chrono::NaiveTime;
use moldura_core::AppConfig;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BrightnessOutput {
    pub software_dim_alpha: f32,
    pub effective_pct: u8,
    pub screen_on: bool,
}

#[derive(Debug)]
pub struct BrightnessController {
    _private: (),
}

impl BrightnessController {
    pub fn discover(_sys_backlight_root: &Path) -> Self {
        todo!("implemented in issue 006")
    }

    pub fn has_hardware_backlight(&self) -> bool {
        todo!("implemented in issue 006")
    }

    pub fn update(
        &mut self,
        _config: &AppConfig,
        _now_local: NaiveTime,
        _time_is_synced: bool,
        _wake_override: bool,
    ) -> BrightnessOutput {
        todo!("implemented in issue 006")
    }
}

pub fn is_in_night_window(_now: NaiveTime, _start_hhmm: &str, _end_hhmm: &str) -> bool {
    todo!("implemented in issue 006")
}
