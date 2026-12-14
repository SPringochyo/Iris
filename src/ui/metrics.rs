//! Interface metrics.
//!
//! The scale factor is a UI preference. It is applied only to chrome sizes
//! built with [`px`]; document content uses `gpui::px` directly (through the
//! reader's `DocumentPixelScope`) so document zoom stays independent from UI
//! scale.

use std::cell::Cell;

use gpui::{Pixels, px as raw_px};

thread_local! {
    static UI_SCALE: Cell<f32> = const { Cell::new(1.0) };
}

/// Installs the current UI scale for this thread.
pub fn set_scale(scale: f32) {
    UI_SCALE.with(|value| value.set(scale.clamp(0.75, 1.45)));
}

/// Returns the current UI scale.
pub fn scale() -> f32 {
    UI_SCALE.with(Cell::get)
}

/// A scaled chrome length.
pub fn px(value: f32) -> Pixels {
    raw_px(value * scale())
}
