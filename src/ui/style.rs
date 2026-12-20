//! Utility-core shape, stroke and elevation tokens.
//!
//! Tokens are expressed in chrome pixels and scaled with [`crate::ui::metrics::px`]
//! at call sites. Colour roles live in [`crate::theme::Palette`].

use gpui::{BoxShadow, Div, Hsla, SpringConfig, Styled, div, px as raw_px};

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
/// Hard shadow offset for buttons and floating layers.
pub const SHADOW_OFFSET: f32 = 2.0;
/// Critically damped spring curve shared by the library sidebar and reader panels.
pub const SIDEBAR_SPRING: SpringConfig = SpringConfig::new(440.0, 42.0, 1.0);

/// Solid backing blocks for a raised surface.
///
/// The first block covers the whole element footprint, the second repeats it
/// shifted by `offset` to the right and bottom. Together they paint the hard
/// shadow without a box shadow, so subpixel seams at rounded corners always
/// show shadow colour rather than the page background.
pub fn shadow_plate(radius: f32, offset: f32, color: Hsla) -> [Div; 2] {
    [
        div().absolute().inset_0().rounded(px(radius)).bg(color),
        div()
            .absolute()
            .top(px(offset))
            .left(px(offset))
            .right(px(-offset))
            .bottom(px(-offset))
            .rounded(px(radius))
            .bg(color),
    ]
}

/// Soft page and slide shadow tinted with the theme outline colour.
pub fn soft_shadow(color: Hsla) -> Vec<BoxShadow> {
    vec![
        BoxShadow::new(raw_px(0.), raw_px(10.), color.opacity(0.10))
            .blur_radius(raw_px(15.))
            .spread_radius(raw_px(-3.)),
        BoxShadow::new(raw_px(0.), raw_px(4.), color.opacity(0.10))
            .blur_radius(raw_px(6.))
            .spread_radius(raw_px(-4.)),
    ]
}
