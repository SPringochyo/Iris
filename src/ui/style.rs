//! Utility-core shape, stroke and elevation tokens.
//!
//! Tokens are expressed in chrome pixels and scaled with [`crate::ui::metrics::px`]
//! at call sites. Colour roles live in [`crate::theme::Palette`].

use gpui::{BoxShadow, Hsla};

use crate::ui::metrics::px;

/// Badge and tiny marker radius.
pub const RADIUS_BADGE: f32 = 4.0;
/// Small chip and quiet-control radius.
pub const RADIUS_SMALL: f32 = 6.0;
/// Button, input and row radius.
pub const RADIUS_CONTROL: f32 = 9.0;
/// Card, dialog and panel radius.
pub const RADIUS_CARD: f32 = 12.0;
/// Passive separator stroke.
pub const STROKE: f32 = 1.0;
/// Interactive outline and frame stroke.
pub const STROKE_STRONG: f32 = 1.5;
/// Standard button height.
pub const CONTROL_HEIGHT: f32 = 36.0;
/// Standard icon-button box.
pub const ICON_BUTTON_SIZE: f32 = 32.0;
/// Quiet icon-button box.
pub const QUIET_ICON_SIZE: f32 = 24.0;
/// Hard shadow offset for primary buttons.
pub const SHADOW_BUTTON: f32 = 2.0;
/// Hard shadow offset for floating layers.
pub const SHADOW_FLOAT: f32 = 4.0;

/// One zero-blur offset shadow in chrome pixels.
///
/// The shadow is spread under the element by `overlap` so subpixel rounding at
/// fractional UI scales cannot open a gap between the border and the shadow.
pub fn hard_shadow(color: Hsla, offset: f32) -> Vec<BoxShadow> {
    let overlap = 0.75;
    vec![
        BoxShadow::new(px(offset - overlap), px(offset - overlap), color)
            .spread_radius(px(overlap)),
    ]
}
