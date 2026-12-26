# 004: Touch Gesture Recognizer

- **ID:** 004
- **Wave:** 1
- **Area:** Display (`moldura-display`)
- **Depends on:** 001
- **Blocks:** 010, 011
- **Owned paths:**
  - `crates/moldura-display/src/input.rs`
  - `crates/moldura-display/src/gesture.rs`

---

## Goal

Implement a hardware-independent touch input model and pure-Rust gesture recognizer that turns raw pointer/touch events into crisp taps, horizontal swipes (for slideshow navigation), and vertical scrolls/flings (for the thumbnail gallery).

---

## Context & Interface Contracts

### Input Events (`crates/moldura-display/src/input.rs`)
- `TouchPhase` enum: `Down`, `Move`, `Up`, `Cancel`
- `TouchEvent`:
  - `id: u64` (tracking primary pointer/slot)
  - `phase: TouchPhase`
  - `x: f32` (screen pixels)
  - `y: f32` (screen pixels)
  - `timestamp: std::time::Instant` (or `Duration` from start for deterministic testing)

### Gesture Events (`crates/moldura-display/src/gesture.rs`)
- `SwipeDirection` enum: `Next` (swipe left, `dx < 0`), `Prev` (swipe right, `dx > 0`)
- `GestureEvent` enum:
  - `Tap { x: f32, y: f32 }`
  - `SwipeStart`
  - `SwipeUpdate { dx: f32 }` (cumulative horizontal delta from touch-down)
  - `SwipeEnd { dx: f32, velocity_x: f32 }`
  - `ScrollStart`
  - `ScrollUpdate { dy: f32 }` (incremental or cumulative vertical delta — document clearly)
  - `ScrollEnd { velocity_y: f32 }`
- `GestureMode` enum (passed in or configured per screen):
  - `Slideshow` (locks to horizontal swipe once touch slop is exceeded)
  - `Gallery` (locks to vertical scroll once touch slop is exceeded)
- `GestureRecognizer`:
  - `new(config: GestureConfig) -> Self`
  - `set_mode(&mut self, mode: GestureMode)`
  - `handle_event(&mut self, ev: TouchEvent) -> Vec<GestureEvent>`

---

## Requirements

1. **Touch slop threshold** (e.g. `12.0` px): small finger jitter on tap must not trigger a swipe or scroll.
2. **Tap detection:** `Down` followed by `Up` within slop distance and within max tap duration (e.g. `350 ms`) emits `Tap { x, y }`.
3. **Axis-locked drag:**
   - In `Slideshow` mode, movement exceeding slop horizontally emits `SwipeStart`, `SwipeUpdate`, and on `Up` emits `SwipeEnd { dx, velocity_x }`.
   - In `Gallery` mode, movement exceeding slop vertically emits `ScrollStart`, `ScrollUpdate`, and on `Up` emits `ScrollEnd { velocity_y }`.
4. **Velocity estimation:** compute instantaneous/recent pointer velocity over the last ~50–100 ms of `Move` samples (using monotonic timestamps) so a quick flick reliably triggers page turn or gallery fling even for short drags.
5. **Multi-touch resilience:** track only the active primary finger ID; ignore secondary touches until primary lifts, and handle `Cancel` cleanly without emitting `Tap`.

---

## Implementation Notes & Pitfalls

- Use injectable timestamps (`Instant` or `Duration` relative to epoch) so unit tests can simulate exact timings (fast flick vs slow drag vs long press) without `std::thread::sleep`.
- Avoid `NaN` or division-by-zero when two events share the exact same timestamp (`dt == 0`).

---

## Acceptance Criteria

- [ ] Tap with slight jitter (< slop) emits `Tap`.
- [ ] Long press (> max tap duration) without movement does not emit `Tap` (or clearly defined behavior).
- [ ] Horizontal drag & flick in `Slideshow` mode emits `SwipeStart`, `SwipeUpdate`, `SwipeEnd` with accurate `velocity_x`.
- [ ] Vertical drag & flick in `Gallery` mode emits `ScrollStart`, `ScrollUpdate`, `ScrollEnd` with accurate `velocity_y`.
- [ ] Secondary finger events do not corrupt primary gesture tracking.

---

## Verification

```bash
cargo test -p moldura-display gesture
cargo clippy -p moldura-display --all-targets -- -D warnings
```
