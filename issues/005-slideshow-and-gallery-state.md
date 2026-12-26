# 005: Slideshow and Gallery State Machine

- **ID:** 005
- **Wave:** 1
- **Area:** Display (`moldura-display`)
- **Depends on:** 001
- **Blocks:** 009, 013
- **Owned paths:**
  - `crates/moldura-display/src/state.rs`
  - `crates/moldura-display/src/layout.rs`
  - `crates/moldura-display/src/shuffle.rs`

---

## Goal

Implement the pure-Rust UI state machine and layout math for the **Slideshow** (auto-advance, crossfade transitions, interactive swipe physics, empty state) and the **Thumbnail Gallery** (responsive grid layout, inertial scrolling, rubber-band bounds, tap-to-select).

---

## Context & Interface Contracts

Uses `PhotoMeta`, `PhotoId`, `AppConfig`, `DisplayInfo` from `001`, and `GestureEvent` types (or a clean input command enum) compatible with `004`.

### State & Render Snapshot (`crates/moldura-display/src/state.rs`)
- `UiMode` enum: `Slideshow`, `Gallery`
- `RenderView` (a read-only snapshot consumed by the GLES renderer in `009`):
  - `EmptyState { status: StatusOverlay }` (when there are 0 photos)
  - `Slideshow { current: PhotoMeta, next: Option<PhotoMeta>, crossfade_t: f32, drag_offset_px: f32, status: Option<StatusOverlay> }`
  - `Gallery { visible: Vec<GalleryTile>, scroll_y: f32, viewport_w: f32, viewport_h: f32, status: Option<StatusOverlay> }`. Only the tiles intersecting the viewport (plus one row of margin) are included, so `render_view()` stays O(visible) and doesn't clone thousands of `PhotoMeta` per frame.
  - `ScreenOff` (night brightness 0%: nothing is rendered)
- `StatusOverlay { hostname: String, ip: Option<String>, network_state, messages: Vec<StatusMessage> }`, where `StatusMessage` is `Info`/`Error` plus text. It is derived from `NetworkStatus`, `DataStatus`, and storage-full state.
- `AppState`:
  - `new(display: DisplayInfo, config: AppConfig) -> Self`
  - `set_photos(&mut self, photos: Vec<PhotoMeta>)` — preserves currently viewed `PhotoId` if it still exists; safely clamps index otherwise.
  - `set_config(&mut self, config: AppConfig)`
  - `set_status(&mut self, network: NetworkStatus, data: DataStatus, storage_full: bool)`
  - `set_screen_off(&mut self, off: bool)`: driven by `BrightnessOutput.screen_on` (`006`).
  - `wake_override_active(&self) -> bool`: true for `WAKE_SECS` (60 s) after a tap-to-wake.
  - `tick(&mut self, dt_secs: f32) -> bool` — advances timers, crossfade, swipe spring-back/completion, and gallery scroll inertia; returns `true` if another frame is needed (animation active) or `false` if idle!
  - `on_tap(&mut self, x: f32, y: f32)`
  - `on_swipe_update(&mut self, dx: f32)` / `on_swipe_end(&mut self, dx: f32, velocity_x: f32)`
  - `on_scroll_update(&mut self, dy: f32)` / `on_scroll_end(&mut self, velocity_y: f32)`
  - `render_view(&self) -> RenderView`
  - `is_animating(&self) -> bool`

### Gallery Layout (`crates/moldura-display/src/layout.rs`)
- `GalleryTile { index: usize, photo: PhotoMeta, x: f32, y: f32, size: f32 }`
- `compute_gallery_layout(photos: &[PhotoMeta], screen_w: f32, screen_h: f32) -> GalleryLayout`:
  - Computes responsive column count based on `screen_w` (e.g., 3 cols for ~480–800px, 4–5 cols for ~1024–1920px), uniform padding/gap, square tile size, and `max_scroll_y`.
  - `hit_test(layout: &GalleryLayout, scroll_y: f32, tap_x: f32, tap_y: f32) -> Option<usize>`.

---

## Requirements

1. **Slideshow auto-advance:** advances every `config.slideshow_interval_secs` with a smooth crossfade (~`0.5s` ease-in-out). Auto-advance pauses while user is actively dragging or in `Gallery` mode.
2. **Swipe physics:**
   - During drag, `drag_offset_px` tracks finger movement.
   - On release: if `|dx| > screen_w * 0.25` OR `|velocity_x| > threshold` (e.g. `450 px/s`), snap/animate to `Next` or `Prev` photo (wrapping around at ends). Otherwise spring smoothly back to `0.0`.
3. **Tap behavior:**
   - **When the screen is off or night-dimmed:** the first tap only **wakes** the screen at day brightness for 60 s (`wake_override_active`). It does not open the gallery. Taps during the wake window behave normally.
   - In `Slideshow`: tapping anywhere opens `Gallery`, scrolled so the current photo is visible.
   - In `Gallery`: tapping a photo tile switches back to `Slideshow` displaying that photo; tapping empty space/margin returns to `Slideshow` on the current photo (or stays in gallery if scrolling — only `Tap` triggers).
4. **Inertial gallery scrolling:** velocity decays exponentially on `tick(dt)` and clamps/rubber-bands within `[0.0, max_scroll_y]`.
5. **Idle detection:** `is_animating()` returns `false` when no crossfade, swipe snap, or scroll fling is active. That lets `moldura-display` (`013`) sleep until the next timer or touch event and keeps the RPi4 CPU cool.
6. **Shuffle (`shuffle.rs`): only the display implements `SortOrder::Shuffle`** (storage returns ascending order).
   - Keep a `ShuffleDeck`: a random permutation that plays through without repeats, then reshuffles. Avoid putting the just-shown photo first in the new permutation.
   - `set_photos` while shuffling **preserves the deck**: removed IDs are dropped, and newly added IDs are inserted at random positions *after* the current position, so a fresh upload shows up soon without reshuffling everything. A batch upload must not scramble the order.
   - Use an injectable RNG seed for deterministic tests.

---

## Implementation Notes & Pitfalls

- Handle `photos.len() == 0` and `photos.len() == 1` edge cases (no panic on wrap-around, no crossfade to self when only 1 photo exists).
- Clamp `dt_secs` (e.g. `dt_secs.min(0.1)`) so a slow frame never causes a giant animation jump.

---

## Acceptance Criteria

- [ ] `set_photos` preserves the active `PhotoId` when new photos are added or other photos are deleted.
- [ ] Auto-advance triggers crossfade and wraps from last photo to first.
- [ ] Fast flick and >25% drag both advance/rewind; small drag springs back to 0.
- [ ] `Gallery` layout computes non-overlapping tiles and `hit_test` returns the exact tapped photo index accounting for `scroll_y`.
- [ ] `is_animating()` accurately reflects active vs idle states.
- [ ] Shuffle never repeats within a cycle and keeps its order across `set_photos` calls that add or remove photos. New photos appear within the remaining cycle.
- [ ] `Gallery` `visible` contains only on-screen tiles (test with 5,000 photos).
- [ ] Tap while screen-off/dimmed wakes without opening the gallery. The wake override expires after 60 s.

---

## Verification

```bash
cargo test -p moldura-display --no-default-features state layout shuffle
cargo clippy -p moldura-display --all-targets -- -D warnings
```
