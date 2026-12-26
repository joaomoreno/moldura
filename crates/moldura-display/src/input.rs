use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchPhase {
    Down,
    Move,
    Up,
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TouchEvent {
    pub id: u64,
    pub phase: TouchPhase,
    pub x: f32,
    pub y: f32,
    pub timestamp: Duration,
}

impl TouchEvent {
    pub fn new(id: u64, phase: TouchPhase, x: f32, y: f32, timestamp: Duration) -> Self {
        Self {
            id,
            phase,
            x,
            y,
            timestamp,
        }
    }
}

/// Rotates physical panel pixel coordinates `(x, y)` into logical display coordinates
/// for a clockwise display rotation of `rotation_deg` (`0`, `90`, `180`, `270`).
///
/// For `90` and `270` degrees, the logical display dimensions are `(panel_height, panel_width)`.
/// Any unrecognized rotation value defaults to `0` degrees.
pub fn rotate_touch_coords(
    x: f32,
    y: f32,
    panel_width: f32,
    panel_height: f32,
    rotation_deg: u16,
) -> (f32, f32) {
    match rotation_deg % 360 {
        90 => (y, panel_width - x),
        180 => (panel_width - x, panel_height - y),
        270 => (panel_height - y, x),
        _ => (x, y),
    }
}

/// Maps normalized `[0.0, 1.0]` touch sensor coordinates to logical display pixel
/// coordinates, clamping out-of-range inputs and applying `rotation_deg`.
pub fn map_normalized_touch(
    norm_x: f32,
    norm_y: f32,
    panel_width: u32,
    panel_height: u32,
    rotation_deg: u16,
) -> (f32, f32) {
    let w = panel_width as f32;
    let h = panel_height as f32;
    let px = norm_x.clamp(0.0, 1.0) * w;
    let py = norm_y.clamp(0.0, 1.0) * h;
    rotate_touch_coords(px, py, w, h, rotation_deg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotate_touch_coords_all_orientations() {
        let (w, h) = (1920.0, 1080.0);

        // 0 deg: identity
        assert_eq!(rotate_touch_coords(100.0, 200.0, w, h, 0), (100.0, 200.0));
        assert_eq!(rotate_touch_coords(100.0, 200.0, w, h, 360), (100.0, 200.0));

        // 90 deg CW: logical (0, 0) is physical top-right (w, 0)
        assert_eq!(rotate_touch_coords(w, 0.0, w, h, 90), (0.0, 0.0));
        assert_eq!(rotate_touch_coords(w, h, w, h, 90), (h, 0.0));
        assert_eq!(rotate_touch_coords(0.0, 0.0, w, h, 90), (0.0, w));

        // 180 deg: logical (0, 0) is physical bottom-right (w, h)
        assert_eq!(rotate_touch_coords(w, h, w, h, 180), (0.0, 0.0));
        assert_eq!(rotate_touch_coords(0.0, 0.0, w, h, 180), (w, h));

        // 270 deg CW: logical (0, 0) is physical bottom-left (0, h)
        assert_eq!(rotate_touch_coords(0.0, h, w, h, 270), (0.0, 0.0));
        assert_eq!(rotate_touch_coords(0.0, 0.0, w, h, 270), (h, 0.0));
        assert_eq!(rotate_touch_coords(w, h, w, h, 270), (0.0, w));
    }

    #[test]
    fn map_normalized_touch_clamps_and_rotates() {
        assert_eq!(map_normalized_touch(-0.2, 1.5, 800, 480, 0), (0.0, 480.0));
        assert_eq!(map_normalized_touch(0.5, 0.25, 800, 480, 0), (400.0, 120.0));
        assert_eq!(map_normalized_touch(1.0, 0.0, 800, 480, 90), (0.0, 0.0));
        assert_eq!(map_normalized_touch(0.0, 1.0, 800, 480, 270), (0.0, 0.0));
    }
}
