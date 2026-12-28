//! Pure-Rust K·A·R·E·L·I suite UI for Rhea Reel: drawing, hit testing and input handling.

mod demo;
mod draw;
mod edit;
mod icons;
#[cfg(test)]
mod tests;
mod text;
mod ui;
mod view;

pub use demo::demo_state;
pub use ui::{
    AudioSource, Cursor, InputEvent, Key, MenuKind, Mods, Section, Tab, Target, Ui, Zone,
};
pub use view::{
    DEFAULT_HEIGHT, DEFAULT_WIDTH, MIN_HEIGHT, MIN_WIDTH, render_screenshot_png, render_ui,
};
