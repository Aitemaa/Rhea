//! Pure-Rust Kavox-family UI renderer for Karec.

pub mod draw;
pub mod render;

pub use render::{
    DEFAULT_HEIGHT, DEFAULT_WIDTH, FrameLayout, HitZone, render_screenshot_png, render_ui,
};
