pub mod app;
pub mod backend;
pub mod brightness;
pub mod gesture;
pub mod input;
pub mod layout;
pub mod renderer;
pub mod shuffle;
pub mod state;

pub use app::{run, DisplayConfig};
pub use backend::{BackendEvent, DisplayBackend};
pub use brightness::{is_in_night_window, BrightnessController, BrightnessOutput};
pub use gesture::{GestureConfig, GestureEvent, GestureMode, GestureRecognizer, SwipeDirection};
pub use input::{TouchEvent, TouchPhase};
pub use layout::{compute_gallery_layout, hit_test, GalleryLayout, GalleryTile};
pub use renderer::Renderer;
pub use shuffle::ShuffleDeck;
pub use state::{AppState, MessageLevel, RenderView, StatusMessage, StatusOverlay, UiMode};
