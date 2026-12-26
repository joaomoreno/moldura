# 005: Slideshow and Gallery State Machine

- **ID:** 005
- **Wave:** 1
- **Area:** Display (`moldura-display`)
- **Depends on:** 001
- **Blocks:** 009, 013
- **Owned paths:**
  - `crates/moldura-display/src/state.rs`
  - `crates/moldura-display/src/layout.rs`

---

## Goal

Implement the pure-Rust UI state machine and layout math for the **Slideshow** (auto-advance, crossfade transitions, interactive swipe physics, empty state) and the **Thumbnail Gallery** (responsive grid layout, inertial scrolling, rubber-band bounds, tap-to-select).

---

## Context & Interface Contracts

Uses `PhotoMeta`, `PhotoId`, `AppConfig`, `DisplayInfo` from `001`, and `GestureEvent` types (or a clean input command enum) compatible with `004`.

### State & Render Snapshot (`crates/moldura-display/src/state.rs`)
- `UiMode` enum: `Slideshow`, `Gallery`
- `RenderView` (read-only snapshot consumed by the GLES renderer in `009`):
  - `EmptyState` (when 0 photos exist)
  - `Slideshow { current: PhotoMeta, next: Option<PhotoMeta>, crossfade_t: f32, drag_offset_px: f32 }`
  - `Gallery { items: Vec<GalleryTile>, scroll_y: f32, viewport_w: f32, viewport_h: f32 }`
- `AppState`:
  - `new(display: DisplayInfo, config: AppConfig) -> Self`
  - `set_photos(&mut self, photos: Vec<PhotoMeta>)` — preserves currently viewed `PhotoId` if it still exists; safely clamps index otherwise.
  - `set_config(&mut self, config: AppConfig)`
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
   - In `Slideshow`: tapping anywhere opens `Gallery`, scrolled so the current photo is visible.
   - In `Gallery`: tapping a photo tile switches back to `Slideshow` displaying that photo; tapping empty space/margin returns to `Slideshow` on the current photo (or stays in gallery if scrolling — only `Tap` triggers).
4. **Inertial gallery scrolling:** velocity decays exponentially on `tick(dt)` and clamps/rubber-bands within `[0.0, max_scroll_y]`.
5. **Idle detection:** `is_animating()` returns `false` when no crossfade, swipe snap, or scroll fling is active so `moldura-display` (`013`) can sleep until the next timer/touch event and keep RPi4 CPU cool.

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

---

## Verification

```bash
cargo test -p moldura-display state layout
cargo clippy -p moldura-display --all-targets -- -D warnings
```
