use std::collections::VecDeque;
use std::time::Duration;

use crate::input::{TouchEvent, TouchPhase};

const VELOCITY_WINDOW: Duration = Duration::from_millis(80);
const MIN_VELOCITY_DT_SECS: f32 = 1e-6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwipeDirection {
    Next,
    Prev,
}

impl SwipeDirection {
    /// Returns `Next` for a leftward swipe (`dx < 0`), `Prev` for a rightward swipe (`dx > 0`),
    /// or `None` when `dx == 0.0` (or `NaN`).
    pub fn from_dx(dx: f32) -> Option<Self> {
        if dx < 0.0 {
            Some(Self::Next)
        } else if dx > 0.0 {
            Some(Self::Prev)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GestureEvent {
    Tap {
        x: f32,
        y: f32,
    },
    SwipeStart,
    /// Cumulative horizontal delta from touch-down in pixels.
    SwipeUpdate {
        dx: f32,
    },
    SwipeEnd {
        dx: f32,
        velocity_x: f32,
    },
    ScrollStart,
    /// Incremental vertical delta since the previous scroll position in pixels.
    ScrollUpdate {
        dy: f32,
    },
    ScrollEnd {
        velocity_y: f32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GestureMode {
    Slideshow,
    Gallery,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GestureConfig {
    pub touch_slop_px: f32,
    pub max_tap_duration: Duration,
}

impl Default for GestureConfig {
    fn default() -> Self {
        Self {
            touch_slop_px: 12.0,
            max_tap_duration: Duration::from_millis(350),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Sample {
    x: f32,
    y: f32,
    t: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GesturePhase {
    Pending,
    Swiping,
    Scrolling,
    Ignored,
}

#[derive(Debug)]
struct ActiveTouch {
    id: u64,
    down: Sample,
    last_scroll_y: f32,
    phase: GesturePhase,
    samples: VecDeque<Sample>,
}

impl ActiveTouch {
    fn new(ev: TouchEvent) -> Self {
        let down = Sample {
            x: ev.x,
            y: ev.y,
            t: ev.timestamp,
        };
        let mut samples = VecDeque::with_capacity(16);
        samples.push_back(down);
        Self {
            id: ev.id,
            down,
            last_scroll_y: ev.y,
            phase: GesturePhase::Pending,
            samples,
        }
    }

    fn push_sample(&mut self, ev: TouchEvent) {
        self.samples.push_back(Sample {
            x: ev.x,
            y: ev.y,
            t: ev.timestamp,
        });
        // Keep samples within VELOCITY_WINDOW plus one immediately preceding sample
        // so sparse moves still have a non-zero dt reference.
        while self.samples.len() > 2 {
            let second = self.samples[1];
            if ev.timestamp.saturating_sub(second.t) > VELOCITY_WINDOW {
                self.samples.pop_front();
            } else {
                break;
            }
        }
    }

    fn velocity(&self, axis: fn(Sample) -> f32) -> f32 {
        let Some(&newest) = self.samples.back() else {
            return 0.0;
        };

        // Prefer the oldest sample inside VELOCITY_WINDOW that has a distinct timestamp.
        let in_window_oldest = self
            .samples
            .iter()
            .find(|s| newest.t.saturating_sub(s.t) <= VELOCITY_WINDOW)
            .copied();

        let reference = match in_window_oldest {
            Some(s) if newest.t.saturating_sub(s.t).as_secs_f32() > MIN_VELOCITY_DT_SECS => s,
            _ => match self.samples.front().copied() {
                Some(s) => s,
                None => return 0.0,
            },
        };

        let dt = newest.t.saturating_sub(reference.t).as_secs_f32();
        if dt <= MIN_VELOCITY_DT_SECS {
            return 0.0;
        }
        (axis(newest) - axis(reference)) / dt
    }
}

#[derive(Debug)]
pub struct GestureRecognizer {
    config: GestureConfig,
    mode: GestureMode,
    active: Option<ActiveTouch>,
}

impl GestureRecognizer {
    pub fn new(config: GestureConfig) -> Self {
        Self {
            config,
            mode: GestureMode::Slideshow,
            active: None,
        }
    }

    pub fn mode(&self) -> GestureMode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: GestureMode) {
        self.mode = mode;
    }

    pub fn handle_event(&mut self, ev: TouchEvent) -> Vec<GestureEvent> {
        match self.active.as_mut() {
            None => {
                if ev.phase == TouchPhase::Down {
                    self.active = Some(ActiveTouch::new(ev));
                }
                Vec::new()
            }
            Some(active) if active.id != ev.id => Vec::new(),
            Some(_) => self.handle_primary_event(ev),
        }
    }

    fn handle_primary_event(&mut self, ev: TouchEvent) -> Vec<GestureEvent> {
        match ev.phase {
            TouchPhase::Down => {
                self.active = Some(ActiveTouch::new(ev));
                Vec::new()
            }
            TouchPhase::Move => self.handle_move(ev),
            TouchPhase::Up => self.handle_up(ev),
            TouchPhase::Cancel => self.handle_cancel(ev),
        }
    }

    fn handle_move(&mut self, ev: TouchEvent) -> Vec<GestureEvent> {
        let Some(active) = self.active.as_mut() else {
            return Vec::new();
        };
        active.push_sample(ev);

        match active.phase {
            GesturePhase::Pending => {
                let dx = ev.x - active.down.x;
                let dy = ev.y - active.down.y;
                if dx.hypot(dy) <= self.config.touch_slop_px {
                    return Vec::new();
                }

                match self.mode {
                    GestureMode::Slideshow => {
                        if dx.abs() >= dy.abs() {
                            active.phase = GesturePhase::Swiping;
                            vec![GestureEvent::SwipeStart, GestureEvent::SwipeUpdate { dx }]
                        } else {
                            active.phase = GesturePhase::Ignored;
                            Vec::new()
                        }
                    }
                    GestureMode::Gallery => {
                        if dy.abs() >= dx.abs() {
                            active.phase = GesturePhase::Scrolling;
                            active.last_scroll_y = ev.y;
                            vec![GestureEvent::ScrollStart, GestureEvent::ScrollUpdate { dy }]
                        } else {
                            active.phase = GesturePhase::Ignored;
                            Vec::new()
                        }
                    }
                }
            }
            GesturePhase::Swiping => {
                let dx = ev.x - active.down.x;
                vec![GestureEvent::SwipeUpdate { dx }]
            }
            GesturePhase::Scrolling => {
                let dy = ev.y - active.last_scroll_y;
                active.last_scroll_y = ev.y;
                vec![GestureEvent::ScrollUpdate { dy }]
            }
            GesturePhase::Ignored => Vec::new(),
        }
    }

    fn handle_up(&mut self, ev: TouchEvent) -> Vec<GestureEvent> {
        let Some(mut active) = self.active.take() else {
            return Vec::new();
        };
        active.push_sample(ev);

        match active.phase {
            GesturePhase::Pending => {
                let elapsed = ev.timestamp.saturating_sub(active.down.t);
                let dist = (ev.x - active.down.x).hypot(ev.y - active.down.y);
                if dist <= self.config.touch_slop_px && elapsed <= self.config.max_tap_duration {
                    vec![GestureEvent::Tap { x: ev.x, y: ev.y }]
                } else {
                    Vec::new()
                }
            }
            GesturePhase::Swiping => {
                let dx = ev.x - active.down.x;
                let velocity_x = active.velocity(|s| s.x);
                vec![GestureEvent::SwipeEnd { dx, velocity_x }]
            }
            GesturePhase::Scrolling => {
                let velocity_y = active.velocity(|s| s.y);
                vec![GestureEvent::ScrollEnd { velocity_y }]
            }
            GesturePhase::Ignored => Vec::new(),
        }
    }

    fn handle_cancel(&mut self, ev: TouchEvent) -> Vec<GestureEvent> {
        let Some(active) = self.active.take() else {
            return Vec::new();
        };

        match active.phase {
            GesturePhase::Pending | GesturePhase::Ignored => Vec::new(),
            GesturePhase::Swiping => vec![GestureEvent::SwipeEnd {
                dx: ev.x - active.down.x,
                velocity_x: 0.0,
            }],
            GesturePhase::Scrolling => vec![GestureEvent::ScrollEnd { velocity_y: 0.0 }],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(v: u64) -> Duration {
        Duration::from_millis(v)
    }

    fn ev(id: u64, phase: TouchPhase, x: f32, y: f32, t_ms: u64) -> TouchEvent {
        TouchEvent::new(id, phase, x, y, ms(t_ms))
    }

    #[test]
    fn tap_with_jitter_within_slop_emits_tap() {
        let mut rec = GestureRecognizer::new(GestureConfig::default());
        assert!(rec
            .handle_event(ev(1, TouchPhase::Down, 100.0, 200.0, 0))
            .is_empty());
        assert!(rec
            .handle_event(ev(1, TouchPhase::Move, 105.0, 204.0, 50))
            .is_empty());
        let events = rec.handle_event(ev(1, TouchPhase::Up, 106.0, 205.0, 120));
        assert_eq!(events, vec![GestureEvent::Tap { x: 106.0, y: 205.0 }]);
    }

    #[test]
    fn long_press_does_not_emit_tap() {
        let mut rec = GestureRecognizer::new(GestureConfig::default());
        assert!(rec
            .handle_event(ev(1, TouchPhase::Down, 100.0, 200.0, 0))
            .is_empty());
        let events = rec.handle_event(ev(1, TouchPhase::Up, 101.0, 200.0, 500));
        assert!(events.is_empty());
    }

    #[test]
    fn move_past_slop_then_return_does_not_emit_tap() {
        let mut rec = GestureRecognizer::new(GestureConfig::default());
        rec.set_mode(GestureMode::Slideshow);
        rec.handle_event(ev(1, TouchPhase::Down, 100.0, 200.0, 0));
        // Exceed vertical slop in slideshow mode -> Ignored
        let mid = rec.handle_event(ev(1, TouchPhase::Move, 100.0, 220.0, 40));
        assert!(mid.is_empty());
        // Return to original spot and lift -> still no Tap
        let up = rec.handle_event(ev(1, TouchPhase::Up, 100.0, 200.0, 80));
        assert!(up.is_empty());
    }

    #[test]
    fn slideshow_horizontal_swipe_and_flick_velocity() {
        let mut rec = GestureRecognizer::new(GestureConfig::default());
        rec.set_mode(GestureMode::Slideshow);

        assert!(rec
            .handle_event(ev(1, TouchPhase::Down, 400.0, 240.0, 0))
            .is_empty());
        // Within slop
        assert!(rec
            .handle_event(ev(1, TouchPhase::Move, 392.0, 241.0, 10))
            .is_empty());
        // Crosses slop leftward (dx = -20)
        assert_eq!(
            rec.handle_event(ev(1, TouchPhase::Move, 380.0, 241.0, 20)),
            vec![
                GestureEvent::SwipeStart,
                GestureEvent::SwipeUpdate { dx: -20.0 }
            ]
        );
        // Continues leftward
        assert_eq!(
            rec.handle_event(ev(1, TouchPhase::Move, 340.0, 242.0, 40)),
            vec![GestureEvent::SwipeUpdate { dx: -60.0 }]
        );
        // Lift at t=60ms, x=300 => dx = -100, vx = -100 / 0.060 = -1666.67 px/s
        let end = rec.handle_event(ev(1, TouchPhase::Up, 300.0, 242.0, 60));
        assert_eq!(end.len(), 1);
        match end[0] {
            GestureEvent::SwipeEnd { dx, velocity_x } => {
                assert!((dx - (-100.0)).abs() < 1e-3);
                assert!((velocity_x - (-100.0 / 0.06)).abs() < 1.0);
            }
            other => panic!("expected SwipeEnd, got {other:?}"),
        }
    }

    #[test]
    fn gallery_vertical_scroll_and_fling_velocity() {
        let mut rec = GestureRecognizer::new(GestureConfig::default());
        rec.set_mode(GestureMode::Gallery);

        assert!(rec
            .handle_event(ev(1, TouchPhase::Down, 200.0, 500.0, 0))
            .is_empty());
        assert_eq!(
            rec.handle_event(ev(1, TouchPhase::Move, 202.0, 470.0, 25)),
            vec![
                GestureEvent::ScrollStart,
                GestureEvent::ScrollUpdate { dy: -30.0 }
            ]
        );
        assert_eq!(
            rec.handle_event(ev(1, TouchPhase::Move, 202.0, 430.0, 50)),
            vec![GestureEvent::ScrollUpdate { dy: -40.0 }]
        );
        let end = rec.handle_event(ev(1, TouchPhase::Up, 202.0, 410.0, 70));
        assert_eq!(end.len(), 1);
        match end[0] {
            GestureEvent::ScrollEnd { velocity_y } => {
                // -90 px over 0.070 s = -1285.71 px/s
                assert!((velocity_y - (-90.0 / 0.07)).abs() < 1.0);
            }
            other => panic!("expected ScrollEnd, got {other:?}"),
        }
    }

    #[test]
    fn velocity_window_ignores_earlier_pause() {
        let mut rec = GestureRecognizer::new(GestureConfig::default());
        rec.set_mode(GestureMode::Slideshow);

        rec.handle_event(ev(1, TouchPhase::Down, 100.0, 100.0, 0));
        // Slow drag for 200ms
        rec.handle_event(ev(1, TouchPhase::Move, 120.0, 100.0, 200));
        // Fast flick over the last 40ms
        rec.handle_event(ev(1, TouchPhase::Move, 160.0, 100.0, 220));
        let end = rec.handle_event(ev(1, TouchPhase::Up, 200.0, 100.0, 240));
        match end[0] {
            GestureEvent::SwipeEnd { dx, velocity_x } => {
                assert!((dx - 100.0).abs() < 1e-3);
                // Window [160ms..240ms] sees (200ms, 120) -> (240ms, 200) => 80 / 0.04 = 2000 px/s
                assert!((velocity_x - 2000.0).abs() < 1.0);
            }
            other => panic!("expected SwipeEnd, got {other:?}"),
        }
    }

    #[test]
    fn zero_dt_events_do_not_produce_nan() {
        let mut rec = GestureRecognizer::new(GestureConfig::default());
        rec.set_mode(GestureMode::Slideshow);

        rec.handle_event(ev(1, TouchPhase::Down, 100.0, 100.0, 50));
        rec.handle_event(ev(1, TouchPhase::Move, 150.0, 100.0, 50));
        let end = rec.handle_event(ev(1, TouchPhase::Up, 150.0, 100.0, 50));
        assert_eq!(
            end,
            vec![GestureEvent::SwipeEnd {
                dx: 50.0,
                velocity_x: 0.0
            }]
        );
    }

    #[test]
    fn secondary_finger_ignored_until_primary_lifts() {
        let mut rec = GestureRecognizer::new(GestureConfig::default());
        rec.set_mode(GestureMode::Slideshow);

        rec.handle_event(ev(1, TouchPhase::Down, 100.0, 100.0, 0));
        // Secondary finger down/move/up must not interfere
        assert!(rec
            .handle_event(ev(2, TouchPhase::Down, 300.0, 100.0, 10))
            .is_empty());
        assert!(rec
            .handle_event(ev(2, TouchPhase::Move, 400.0, 100.0, 20))
            .is_empty());
        assert!(rec
            .handle_event(ev(2, TouchPhase::Up, 400.0, 100.0, 30))
            .is_empty());

        // Primary finger still taps cleanly
        assert_eq!(
            rec.handle_event(ev(1, TouchPhase::Up, 102.0, 101.0, 50)),
            vec![GestureEvent::Tap { x: 102.0, y: 101.0 }]
        );

        // Now finger 2 can be tracked as primary
        rec.handle_event(ev(2, TouchPhase::Down, 250.0, 250.0, 100));
        assert_eq!(
            rec.handle_event(ev(2, TouchPhase::Up, 250.0, 250.0, 150)),
            vec![GestureEvent::Tap { x: 250.0, y: 250.0 }]
        );
    }

    #[test]
    fn cancel_never_emits_tap_and_closes_active_drag() {
        let mut rec = GestureRecognizer::new(GestureConfig::default());
        rec.set_mode(GestureMode::Slideshow);

        // Cancel while pending
        rec.handle_event(ev(1, TouchPhase::Down, 100.0, 100.0, 0));
        assert!(rec
            .handle_event(ev(1, TouchPhase::Cancel, 100.0, 100.0, 50))
            .is_empty());

        // Cancel while swiping
        rec.handle_event(ev(1, TouchPhase::Down, 100.0, 100.0, 100));
        rec.handle_event(ev(1, TouchPhase::Move, 140.0, 100.0, 120));
        assert_eq!(
            rec.handle_event(ev(1, TouchPhase::Cancel, 140.0, 100.0, 140)),
            vec![GestureEvent::SwipeEnd {
                dx: 40.0,
                velocity_x: 0.0
            }]
        );

        // Cancel while scrolling
        rec.set_mode(GestureMode::Gallery);
        rec.handle_event(ev(1, TouchPhase::Down, 100.0, 100.0, 200));
        rec.handle_event(ev(1, TouchPhase::Move, 100.0, 140.0, 220));
        assert_eq!(
            rec.handle_event(ev(1, TouchPhase::Cancel, 100.0, 140.0, 240)),
            vec![GestureEvent::ScrollEnd { velocity_y: 0.0 }]
        );
    }

    #[test]
    fn swipe_direction_from_dx() {
        assert_eq!(SwipeDirection::from_dx(-10.0), Some(SwipeDirection::Next));
        assert_eq!(SwipeDirection::from_dx(10.0), Some(SwipeDirection::Prev));
        assert_eq!(SwipeDirection::from_dx(0.0), None);
        assert_eq!(SwipeDirection::from_dx(f32::NAN), None);
    }
}
