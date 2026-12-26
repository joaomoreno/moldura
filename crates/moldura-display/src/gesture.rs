use std::time::Duration;

use crate::input::TouchEvent;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwipeDirection {
    Next,
    Prev,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GestureEvent {
    Tap { x: f32, y: f32 },
    SwipeStart,
    SwipeUpdate { dx: f32 },
    SwipeEnd { dx: f32, velocity_x: f32 },
    ScrollStart,
    ScrollUpdate { dy: f32 },
    ScrollEnd { velocity_y: f32 },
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

#[derive(Debug)]
pub struct GestureRecognizer {
    _config: GestureConfig,
    mode: GestureMode,
}

impl GestureRecognizer {
    pub fn new(config: GestureConfig) -> Self {
        Self {
            _config: config,
            mode: GestureMode::Slideshow,
        }
    }

    pub fn mode(&self) -> GestureMode {
        self.mode
    }

    pub fn set_mode(&mut self, mode: GestureMode) {
        self.mode = mode;
    }

    pub fn handle_event(&mut self, _ev: TouchEvent) -> Vec<GestureEvent> {
        todo!("implemented in issue 004")
    }
}
