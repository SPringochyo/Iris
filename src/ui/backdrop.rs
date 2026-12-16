//! Accent-coloured geometric abstraction painted behind library chrome.

use gpui::prelude::*;
use gpui::{
    AnyElement, Bounds, Corners, Hsla, Pixels, Window, canvas, fill, point, px as raw_px, size,
};

use crate::theme::Palette;
use crate::ui::metrics::px;

pub(crate) fn library_backdrop(palette: &Palette) -> AnyElement {
    let accent = palette.accent;
    let bg = palette.bg;
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| paint_backdrop(bounds, window, accent, bg),
    )
    .absolute()
    .top(px(0.))
    .left(px(0.))
    .right(px(0.))
    .bottom(px(0.))
    .into_any_element()
}

fn paint_backdrop(bounds: Bounds<Pixels>, window: &mut Window, accent: Hsla, bg: Hsla) {
    let left = bounds.left().as_f32() + px(24.).as_f32();
    let right = bounds.right().as_f32() - px(24.).as_f32();
    let top = bounds.top().as_f32() + px(96.).as_f32();
    let bottom = bounds.bottom().as_f32() - px(24.).as_f32();
    let frame_w = right - left;
    let frame_h = bottom - top;
    if frame_w < px(560.).as_f32() || frame_h < px(280.).as_f32() {
        return;
    }

    let u = |value: f32| px(value).as_f32();

    // Large disc near the upper-right corner.
    paint_quad(
        window,
        right - u(190.),
        top + u(10.),
        u(180.),
        u(180.),
        accent.opacity(0.12),
        u(90.),
    );

    // 6x4 dot matrix on the left.
    for col in 0..6 {
        for row in 0..4 {
            paint_quad(
                window,
                left + u(20.) + col as f32 * u(18.),
                top + u(28.) + row as f32 * u(18.),
                u(6.),
                u(6.),
                accent.opacity(0.30),
                u(3.),
            );
        }
    }

    // One full-strength accent dot.
    paint_quad(
        window,
        left + u(132.),
        top + u(28.),
        u(12.),
        u(12.),
        accent,
        u(6.),
    );

    // Outlined square in the lower-left corner, only when there is room.
    if frame_h >= u(360.) {
        paint_quad(
            window,
            left + u(20.),
            bottom - u(104.),
            u(84.),
            u(84.),
            accent.opacity(0.35),
            0.,
        );
        paint_quad(
            window,
            left + u(32.),
            bottom - u(92.),
            u(60.),
            u(60.),
            bg,
            0.,
        );
    }

    // Edge pills need a wider pane.
    if frame_w >= u(760.) {
        paint_quad(
            window,
            right - u(24.),
            top + u(148.),
            u(10.),
            u(120.),
            accent.opacity(0.30),
            u(5.),
        );
        paint_quad(
            window,
            right - u(180.),
            bottom - u(26.),
            u(160.),
            u(12.),
            accent.opacity(0.20),
            u(6.),
        );
    }
}

fn paint_quad(
    window: &mut Window,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    color: Hsla,
    radius: f32,
) {
    let bounds = Bounds::new(
        point(raw_px(x), raw_px(y)),
        size(raw_px(width), raw_px(height)),
    );
    let radius = radius.min(width * 0.5).min(height * 0.5).max(0.0);
    window.paint_quad(fill(bounds, color).corner_radii(Corners::all(raw_px(radius))));
}
