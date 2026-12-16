//! Accent-coloured geometric abstraction painted behind library chrome.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::prelude::*;
use gpui::{
    AnyElement, Bounds, Corners, Hsla, Pixels, Window, canvas, fill, point, px as raw_px, size,
};

use crate::theme::Palette;
use crate::ui::metrics::px;

static SEED_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) fn next_seed() -> u64 {
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let seq = SEED_SEQ.fetch_add(1, Ordering::Relaxed);
    mix64(
        time ^ seq.wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ (std::process::id() as u64).rotate_left(32),
    )
}

fn mix64(mut value: u64) -> u64 {
    value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    value ^ (value >> 31)
}

struct BackdropRng {
    state: u64,
}

impl BackdropRng {
    fn new(seed: u64) -> Self {
        Self {
            state: seed.wrapping_add(0x9E37_79B9_7F4A_7C15),
        }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        mix64(self.state)
    }

    fn range(&mut self, upper: u32) -> u32 {
        debug_assert!(upper > 0);
        ((self.next_u64() >> 32) as u32) % upper
    }

    fn unit(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }

    fn between(&mut self, min: f32, max: f32) -> f32 {
        min + (max - min) * self.unit()
    }
}

pub(crate) fn library_backdrop(palette: &Palette, seed: u64) -> AnyElement {
    let accent = palette.accent;
    let bg = palette.bg;
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| paint_backdrop(bounds, window, accent, bg, seed),
    )
    .absolute()
    .top(px(0.))
    .left(px(0.))
    .right(px(0.))
    .bottom(px(0.))
    .into_any_element()
}

struct Corner {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    align_right: bool,
    align_bottom: bool,
}

impl Corner {
    fn placement(&self, width: f32, height: f32, rng: &mut BackdropRng) -> (f32, f32) {
        let max_x = (self.x1 - self.x0 - width).max(0.0);
        let max_y = (self.y1 - self.y0 - height).max(0.0);
        let jitter_x = max_x * rng.between(0.12, 0.62);
        let jitter_y = max_y * rng.between(0.12, 0.62);
        let x = if self.align_right {
            self.x1 - width - jitter_x
        } else {
            self.x0 + jitter_x
        };
        let y = if self.align_bottom {
            self.y1 - height - jitter_y
        } else {
            self.y0 + jitter_y
        };
        (x, y)
    }
}

fn corner_rng(seed: u64, corner: usize) -> BackdropRng {
    BackdropRng::new(seed ^ (corner as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15))
}

fn scaled(value: f32) -> f32 {
    px(value).as_f32()
}

fn paint_backdrop(bounds: Bounds<Pixels>, window: &mut Window, accent: Hsla, bg: Hsla, seed: u64) {
    let left = bounds.left().as_f32() + scaled(24.);
    let right = bounds.right().as_f32() - scaled(24.);
    let top = bounds.top().as_f32() + scaled(96.);
    let bottom = bounds.bottom().as_f32() - scaled(24.);
    let frame_w = right - left;
    let frame_h = bottom - top;
    if frame_w < scaled(560.) || frame_h < scaled(280.) {
        return;
    }

    let gap_x = scaled(40.);
    let gap_y = scaled(32.);
    let corner_w = ((frame_w - gap_x) * 0.5).clamp(scaled(130.), scaled(240.));
    let corner_h = ((frame_h - gap_y) * 0.5).clamp(scaled(102.), scaled(210.));

    let corners = [
        Corner {
            x0: left,
            y0: top,
            x1: left + corner_w,
            y1: top + corner_h,
            align_right: false,
            align_bottom: false,
        },
        Corner {
            x0: right - corner_w,
            y0: top,
            x1: right,
            y1: top + corner_h,
            align_right: true,
            align_bottom: false,
        },
        Corner {
            x0: left,
            y0: bottom - corner_h,
            x1: left + corner_w,
            y1: bottom,
            align_right: false,
            align_bottom: true,
        },
        Corner {
            x0: right - corner_w,
            y0: bottom - corner_h,
            x1: right,
            y1: bottom,
            align_right: true,
            align_bottom: true,
        },
    ];

    for (index, corner) in corners.iter().enumerate() {
        paint_corner(window, corner, seed, index, accent, bg);
    }
}

fn paint_corner(
    window: &mut Window,
    corner: &Corner,
    seed: u64,
    index: usize,
    accent: Hsla,
    bg: Hsla,
) {
    let mut rng = corner_rng(seed, index);
    let max_side = ((corner.y1 - corner.y0) * 0.86)
        .min((corner.x1 - corner.x0) * 0.86)
        .clamp(scaled(52.), scaled(150.));

    match rng.range(5) {
        0 => {
            // Soft filled disc.
            let diameter = rng
                .between(scaled(58.), max_side.min(scaled(142.)))
                .max(scaled(48.));
            let (x, y) = corner.placement(diameter, diameter, &mut rng);
            paint_quad(
                window,
                x,
                y,
                diameter,
                diameter,
                accent.opacity(rng.between(0.10, 0.18)),
                diameter * 0.5,
            );
        }
        1 => {
            // Outlined ring.
            let diameter = rng
                .between(scaled(50.), max_side.min(scaled(112.)))
                .max(scaled(44.));
            let stroke = scaled(rng.between(7., 13.)).min(diameter * 0.22);
            let inner = diameter - stroke * 2.0;
            let (x, y) = corner.placement(diameter, diameter, &mut rng);
            paint_quad(
                window,
                x,
                y,
                diameter,
                diameter,
                accent.opacity(rng.between(0.28, 0.42)),
                diameter * 0.5,
            );
            paint_quad(
                window,
                x + stroke,
                y + stroke,
                inner,
                inner,
                bg,
                inner * 0.5,
            );
        }
        2 => {
            // Outlined square.
            let side = rng
                .between(scaled(48.), max_side.min(scaled(96.)))
                .max(scaled(40.));
            let stroke = scaled(rng.between(7., 13.)).min(side * 0.24);
            let inner = side - stroke * 2.0;
            let (x, y) = corner.placement(side, side, &mut rng);
            paint_quad(
                window,
                x,
                y,
                side,
                side,
                accent.opacity(rng.between(0.26, 0.40)),
                0.,
            );
            paint_quad(window, x + stroke, y + stroke, inner, inner, bg, 0.);
        }
        3 => {
            // Dot matrix with one full-strength accent dot.
            let cols = 3 + rng.range(3);
            let rows = 3 + rng.range(2);
            let dot = scaled(rng.between(5., 8.));
            let gap = scaled(rng.between(18., 25.));
            let matrix_w = dot + (cols - 1) as f32 * gap;
            let matrix_h = dot + (rows - 1) as f32 * gap;
            let (x, y) = corner.placement(matrix_w, matrix_h, &mut rng);
            let alpha = rng.between(0.22, 0.38);
            let highlight = rng.range(cols * rows);
            for row in 0..rows {
                for col in 0..cols {
                    let is_highlight = row * cols + col == highlight;
                    paint_quad(
                        window,
                        x + col as f32 * gap,
                        y + row as f32 * gap,
                        dot,
                        dot,
                        if is_highlight {
                            accent
                        } else {
                            accent.opacity(alpha)
                        },
                        dot * 0.5,
                    );
                }
            }
        }
        _ => {
            // Parallel rounded bars.
            let vertical = rng.range(2) == 0;
            let count = 2 + rng.range(2);
            let thickness = scaled(rng.between(8., 13.));
            let gap = scaled(rng.between(12., 18.));
            let length = rng
                .between(scaled(46.), max_side.min(scaled(118.)))
                .max(scaled(36.));
            let group_w = if vertical {
                count as f32 * thickness + (count - 1) as f32 * gap
            } else {
                length
            };
            let group_h = if vertical {
                length
            } else {
                count as f32 * thickness + (count - 1) as f32 * gap
            };
            let (x, y) = corner.placement(group_w, group_h, &mut rng);
            let alpha = rng.between(0.16, 0.30);
            for i in 0..count {
                let (bar_x, bar_y, bar_w, bar_h) = if vertical {
                    (x + i as f32 * (thickness + gap), y, thickness, length)
                } else {
                    (x, y + i as f32 * (thickness + gap), length, thickness)
                };
                paint_quad(
                    window,
                    bar_x,
                    bar_y,
                    bar_w,
                    bar_h,
                    accent.opacity(alpha * (1.0 - i as f32 * 0.18)),
                    thickness * 0.5,
                );
            }
        }
    }

    // Occasional accent dot anchored at the outer corner.
    if rng.range(100) < 55 {
        let dot = scaled(rng.between(8., 14.));
        let margin_x = scaled(rng.between(10., 26.));
        let margin_y = scaled(rng.between(10., 26.));
        let x = if corner.align_right {
            corner.x1 - dot - margin_x
        } else {
            corner.x0 + margin_x
        };
        let y = if corner.align_bottom {
            corner.y1 - dot - margin_y
        } else {
            corner.y0 + margin_y
        };
        paint_quad(window, x, y, dot, dot, accent, dot * 0.5);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn motif_indices(seed: u64) -> [u32; 4] {
        std::array::from_fn(|corner| corner_rng(seed, corner).range(5))
    }

    #[test]
    fn backdrop_seeds_change_between_visits() {
        let first = next_seed();
        let second = next_seed();
        assert_ne!(first, second);
    }

    #[test]
    fn backdrop_combinations_vary_with_seed() {
        assert_ne!(
            motif_indices(0x1234_5678_9ABC_DEF0),
            motif_indices(0x0FED_CBA9_8765_4321)
        );
    }

    #[test]
    fn backdrop_rng_is_deterministic() {
        let mut first = BackdropRng::new(42);
        let mut second = BackdropRng::new(42);
        for _ in 0..8 {
            assert_eq!(first.next_u64(), second.next_u64());
        }
        assert_ne!(
            BackdropRng::new(42).next_u64(),
            BackdropRng::new(43).next_u64()
        );
    }
}
