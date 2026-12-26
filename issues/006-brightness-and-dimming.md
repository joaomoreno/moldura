# 006: Brightness and Night-Time Dimming

- **ID:** 006
- **Wave:** 1
- **Area:** Display (`moldura-display`)
- **Depends on:** 001
- **Blocks:** 013
- **Owned paths:**
  - `crates/moldura-display/src/brightness.rs`

---

## Goal

Implement display brightness control and night-time dimming schedule evaluation, supporting Linux `/sys/class/backlight/*` hardware PWM backlights with a seamless software black-overlay fallback when the display has no sysfs backlight interface.

---

## Context & Interface Contracts

Uses `AppConfig`, `NightDimSchedule`, and `MolduraPaths::time_synced_marker()` from `001`.

### Public API (`crates/moldura-display/src/brightness.rs`)
- `BrightnessOutput`:
  - `software_dim_alpha: f32` (`0.0` = full brightness, `0.95` = nearly black overlay)
  - `effective_pct: u8` (`0..=100`)
  - `screen_on: bool`: `false` only when the effective brightness is `0%` (night window with `night_dim.brightness_pct == 0`). `013` then turns the panel off via DPMS (`011`) instead of drawing black with the backlight still on.
- `BrightnessController`:
  - `discover(sys_backlight_root: &Path) -> Self` (default root: `/sys/class/backlight`)
  - `has_hardware_backlight(&self) -> bool`
  - `update(&mut self, config: &AppConfig, now_local: NaiveTime, time_is_synced: bool, wake_override: bool) -> BrightnessOutput`
    - `now_local` comes from `config.local_now(Utc::now())` (`001`), i.e. the user's configured IANA **timezone**, not the system clock's UTC.
    - `wake_override == true` (a tap-to-wake from `005`) forces day `brightness_pct` and `screen_on = true`.
- Helper:
  - `is_in_night_window(now: NaiveTime, start_hhmm: &str, end_hhmm: &str) -> bool`

---

## Requirements

1. **Sysfs backlight discovery:**
   - Scan `/sys/class/backlight/*` for the first entry containing `max_brightness` and `brightness`.
   - Read `max_brightness` (must be > 0).
   - Map `effective_pct` (`5..=100`) to `0..=max_brightness` and write to `brightness` **only when the target value changes** (avoid redundant sysfs writes).
   - If writing fails (e.g. permission error), log once and gracefully fall back to software overlay.
2. **Software fallback:**
   - When no hardware backlight is present (e.g. HDMI monitors or desktop dev mode), return `software_dim_alpha = 1.0 - (effective_pct as f32 / 100.0)` (clamped so screen is never 100% pitch-black unless `0%` is explicitly requested).
   - When hardware backlight succeeds, `software_dim_alpha = 0.0`.
3. **Night-time dimming schedule:**
   - Handle normal ranges (e.g. `01:00`–`06:00`) and midnight-spanning ranges (e.g. `22:00`–`07:00`).
   - Handle `start == end` safely (treated as inactive or full-day — document clearly).
4. **Unsynced RTC guard (RPi4 has no battery-backed RTC):**
   - On cold boot without internet/NTP, RPi4's clock starts at epoch/build time.
   - Until `time_is_synced` is `true` (e.g., `/run/moldura/time-synced` exists), **ignore** `night_dim` and use day `config.brightness_pct` so the frame never boots into a mysteriously dim screen at noon.

---

## Implementation Notes & Pitfalls

- Inject `sys_backlight_root: &Path`, `now_local: NaiveTime`, `time_is_synced: bool`, and `wake_override: bool` so all behavior is unit-testable with `tempfile::tempdir()`, without root or real hardware.
- Keep `brightness` sysfs writes non-panicking. `moldura-display` may run as a non-root user, so `014` makes the `brightness` file group-writable (`video`) at boot.

---

## Acceptance Criteria

- [ ] Discovers mock sysfs backlight directory, scales `pct` to `max_brightness`, and writes only on change.
- [ ] Falls back to `software_dim_alpha` when no sysfs backlight exists.
- [ ] Correctly evaluates midnight-spanning schedules (`22:00`–`07:00` at `23:30`, `02:00`, `12:00`).
- [ ] Ignores `night_dim` when `time_is_synced == false`.
- [ ] Night `brightness_pct == 0` returns `screen_on = false`. `wake_override` restores day brightness.
- [ ] With `timezone = "Europe/Lisbon"` and a UTC clock, the window is evaluated in local time (test via `AppConfig::local_now`).

---

## Verification

```bash
cargo test -p moldura-display --no-default-features brightness
cargo clippy -p moldura-display --all-targets -- -D warnings
```
