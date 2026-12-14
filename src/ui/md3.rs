//! Material Design 3 shape, elevation and state-layer tokens.
//!
//! These constants keep the custom GPUI widgets on one shape scale. Colour
//! roles themselves live in [`crate::theme::Palette`].
#![allow(dead_code)]

use gpui::Hsla;

/// Extra-small component radius.
pub const SHAPE_XS: f32 = 4.0;
/// Small component radius.
pub const SHAPE_SM: f32 = 8.0;
/// Medium component radius.
pub const SHAPE_MD: f32 = 12.0;
/// Large card and dialog radius.
pub const SHAPE_LG: f32 = 16.0;
/// Extra-large dialog radius.
pub const SHAPE_XL: f32 = 28.0;
/// Fully rounded pill/FAB radius.
pub const SHAPE_FULL: f32 = 999.0;
/// Standard filled/tonal button height.
pub const BUTTON_HEIGHT: f32 = 40.0;
/// Standard icon-button hit target.
pub const ICON_BUTTON_SIZE: f32 = 36.0;
/// Extended FAB height.
pub const FAB_HEIGHT: f32 = 56.0;
/// Hover state-layer opacity.
pub const STATE_HOVER: f32 = 0.08;
/// Pressed state-layer opacity.
pub const STATE_PRESSED: f32 = 0.12;

/// Applies the Material state-layer opacity to any role colour.
pub fn state_layer(color: Hsla, opacity: f32) -> Hsla {
    color.opacity(opacity)
}
