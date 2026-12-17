//! Shared GPUI widgets, icons, generated covers, badges, buttons, avatars,
//! Material Design helpers and bounded LRU image cache for decoded covers and inline images.

pub mod backdrop;
pub mod icons;
pub mod library;
pub mod metrics;
pub mod reader;
pub mod scrollbar;
pub mod settings;
pub mod style;
pub mod text;

use std::hash::Hash;
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    Bounds, ClickEvent, Corners, Div, ElementId, Entity, FontWeight, Hsla, ImageCache,
    ImageCacheError, ImageCacheItem, ObjectFit, Path, PathBuilder, Pixels, Point, RenderImage,
    Resource, SharedString, StyledImage, Window, canvas, div, fill, img, linear_color_stop,
    linear_gradient, point, px as raw_px, relative, rgb, svg, white,
};
use lru::LruCache;

use crate::model::{Book, Format, accent_for};
use crate::theme::{MONO, Palette, SERIF, ui_font};
use crate::ui::metrics::px;

/// Returns the approximate decoded BGRA RAM footprint of a `RenderImage` across all frames.
pub fn render_image_bytes(image: &RenderImage) -> usize {
    (0..image.frame_count()).fold(0usize, |acc, frame| {
        let size = image.size(frame);
        let frame_bytes = (size.width.0.max(0) as usize)
            .saturating_mul(size.height.0.max(0) as usize)
            .saturating_mul(4);
        acc.saturating_add(frame_bytes)
    })
}

struct CachedImageEntry {
    item: ImageCacheItem,
    bytes: usize,
    accounted: bool,
    last_used_frame: u64,
}

fn select_evictable_key<K: Eq + Hash, V>(
    entries: &LruCache<K, V>,
    max_entries: usize,
    max_bytes: usize,
    total_bytes: usize,
    current_frame: u64,
    last_used_frame: impl Fn(&V) -> u64,
) -> Option<&K> {
    let over_budget = entries.len() > max_entries || (entries.len() > 1 && total_bytes > max_bytes);
    if !over_budget {
        return None;
    }
    entries
        .iter()
        .rev()
        .find(|(_, entry)| last_used_frame(entry) != current_frame)
        .map(|(key, _)| key)
}

/// Bounded count + byte-budget LRU `gpui::ImageCache` that drops evicted
/// `RenderImage`s from GPUI's window sprite atlas instead of retaining them forever,
/// while protecting entries touched in the active render frame from intra-frame eviction.
pub struct BoundedImageCache {
    entries: LruCache<Resource, CachedImageEntry>,
    max_entries: usize,
    max_bytes: usize,
    total_bytes: usize,
    frame_id: u64,
}

impl BoundedImageCache {
    pub fn new(max_entries: usize, max_bytes: usize, cx: &mut gpui::App) -> Entity<Self> {
        let max_entries = max_entries.max(1);
        let entity = cx.new(|_| Self {
            entries: LruCache::unbounded(),
            max_entries,
            max_bytes,
            total_bytes: 0,
            frame_id: 1,
        });
        cx.observe_release(&entity, |cache, cx| {
            while let Some((_, entry)) = cache.entries.pop_lru() {
                cache.total_bytes = cache.total_bytes.saturating_sub(entry.bytes);
                if let Some(Ok(image)) = entry.item.get() {
                    cx.drop_image(image, None);
                }
            }
        })
        .detach();
        entity
    }

    /// Advances the active frame generation so only entries from earlier frames can be evicted.
    pub fn begin_frame(&mut self) {
        self.frame_id = self.frame_id.wrapping_add(1);
    }

    pub fn evict_resource(&mut self, resource: &Resource, cx: &mut gpui::App) {
        if let Some(entry) = self.entries.pop(resource) {
            self.total_bytes = self.total_bytes.saturating_sub(entry.bytes);
            if let Some(Ok(image)) = entry.item.get() {
                cx.drop_image(image, None);
            }
        }
    }

    pub fn clear(&mut self, window: &mut Window, cx: &mut gpui::App) {
        while let Some((_, entry)) = self.entries.pop_lru() {
            self.total_bytes = self.total_bytes.saturating_sub(entry.bytes);
            Self::drop_entry(entry, window, cx);
        }
        self.total_bytes = 0;
    }

    fn drop_entry(entry: CachedImageEntry, window: &mut Window, cx: &mut gpui::App) {
        if let Some(Ok(image)) = entry.item.get() {
            cx.drop_image(image, Some(window));
        }
    }

    fn evict_over_budget(&mut self, window: &mut Window, cx: &mut gpui::App) {
        while let Some(key) = select_evictable_key(
            &self.entries,
            self.max_entries,
            self.max_bytes,
            self.total_bytes,
            self.frame_id,
            |entry| entry.last_used_frame,
        )
        .cloned()
        {
            if let Some(evicted) = self.entries.pop(&key) {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.bytes);
                Self::drop_entry(evicted, window, cx);
            }
        }
    }
}

impl ImageCache for BoundedImageCache {
    fn load(
        &mut self,
        resource: &Resource,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        if let Some(entry) = self.entries.get_mut(resource) {
            entry.last_used_frame = self.frame_id;
            let result = entry.item.use_image(window);
            if !entry.accounted
                && let Some(ref res) = result
            {
                let bytes = match res {
                    Ok(image) => render_image_bytes(image),
                    Err(_) => 0,
                };
                entry.bytes = bytes;
                entry.accounted = true;
                self.total_bytes = self.total_bytes.saturating_add(bytes);
                self.evict_over_budget(window, cx);
            }
            return result;
        }

        let item = ImageCacheItem::new(resource, cx);
        let result = item.use_image(window);
        let (bytes, accounted) = match &result {
            Some(Ok(image)) => (render_image_bytes(image), true),
            Some(Err(_)) => (0, true),
            None => (0, false),
        };
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.entries.push(
            resource.clone(),
            CachedImageEntry {
                item,
                bytes,
                accounted,
                last_used_frame: self.frame_id,
            },
        );
        self.evict_over_budget(window, cx);
        result
    }
}

pub fn icon(data: &'static [u8], size: f32, tint: Hsla) -> impl IntoElement {
    svg().data(data).size(px(size)).text_color(tint).flex_none()
}

/// Geometry of `packaging/iris.svg` in its 256×256 viewBox.
type BrandCurve = (f32, f32, f32, f32, f32, f32);
const BRAND_PRIMARY_PETALS: [((f32, f32), [BrandCurve; 2]); 3] = [
    (
        (128.0, 48.0),
        [
            (154.0, 78.0, 156.0, 124.0, 128.0, 156.0),
            (100.0, 124.0, 102.0, 78.0, 128.0, 48.0),
        ],
    ),
    (
        (119.0, 162.0),
        [
            (102.0, 128.0, 84.0, 98.0, 52.0, 92.0),
            (54.0, 132.0, 78.0, 160.0, 119.0, 162.0),
        ],
    ),
    (
        (137.0, 162.0),
        [
            (154.0, 128.0, 172.0, 98.0, 204.0, 92.0),
            (202.0, 132.0, 178.0, 160.0, 137.0, 162.0),
        ],
    ),
];
const BRAND_SECONDARY_PETALS: [((f32, f32), [BrandCurve; 2]); 2] = [
    (
        (123.0, 176.0),
        [
            (100.0, 164.0, 68.0, 162.0, 44.0, 172.0),
            (62.0, 192.0, 94.0, 188.0, 123.0, 202.0),
        ],
    ),
    (
        (133.0, 176.0),
        [
            (156.0, 164.0, 188.0, 162.0, 212.0, 172.0),
            (194.0, 192.0, 162.0, 188.0, 133.0, 202.0),
        ],
    ),
];

fn brand_point(bounds: Bounds<Pixels>, x: f32, y: f32, scale: f32) -> Point<Pixels> {
    point(
        raw_px(bounds.left().as_f32() + x * scale),
        raw_px(bounds.top().as_f32() + y * scale),
    )
}

fn brand_petal(
    bounds: Bounds<Pixels>,
    start: (f32, f32),
    curves: [BrandCurve; 2],
    scale: f32,
) -> Option<Path> {
    let mut path = PathBuilder::fill();
    path.move_to(brand_point(bounds, start.0, start.1, scale));
    for (c1x, c1y, c2x, c2y, ex, ey) in curves {
        path.cubic_bezier_to(
            brand_point(bounds, ex, ey, scale),
            brand_point(bounds, c1x, c1y, scale),
            brand_point(bounds, c2x, c2y, scale),
        );
    }
    path.close();
    path.build().ok()
}

/// Theme-aware application mark in the top-left of the library sidebar.
///
/// Keeps the iris flower artwork and proportions from `packaging/iris.svg`,
/// while using the flat accent fill, hard outline and contrast-safe petals
/// from the active palette.
pub fn brand_mark(size: f32, palette: &Palette) -> impl IntoElement {
    let fill_color = palette.accent;
    let border_color = palette.border_strong;
    let primary = palette.on_accent;
    let secondary = palette.on_accent.opacity(0.75);
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let scale = bounds.size.width.as_f32() / 256.0;
            let radius = 58.0 * scale;
            let stroke = px(style::STROKE_STRONG).as_f32();
            window
                .paint_quad(fill(bounds, border_color).corner_radii(Corners::all(raw_px(radius))));
            let inner_bounds = Bounds::new(
                point(
                    raw_px(bounds.left().as_f32() + stroke),
                    raw_px(bounds.top().as_f32() + stroke),
                ),
                gpui::size(
                    raw_px((bounds.size.width.as_f32() - stroke * 2.0).max(0.0)),
                    raw_px((bounds.size.height.as_f32() - stroke * 2.0).max(0.0)),
                ),
            );
            window.paint_quad(
                fill(inner_bounds, fill_color)
                    .corner_radii(Corners::all(raw_px((radius - stroke).max(0.0)))),
            );
            for (start, curves) in BRAND_PRIMARY_PETALS {
                if let Some(path) = brand_petal(bounds, start, curves, scale) {
                    window.paint_path(path, primary);
                }
            }
            for (start, curves) in BRAND_SECONDARY_PETALS {
                if let Some(path) = brand_petal(bounds, start, curves, scale) {
                    window.paint_path(path, secondary);
                }
            }
        },
    )
    .size(px(size))
    .flex_none()
}

pub fn icon_button(
    id: impl Into<ElementId>,
    data: &'static [u8],
    size: f32,
    tint: Hsla,
    palette: &Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<Div> {
    let surface = palette.surface;
    let border = palette.border_strong;
    let hover = palette.accent_soft;
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(style::ICON_BUTTON_SIZE))
        .rounded(px(style::RADIUS_CONTROL))
        .border(px(style::STROKE_STRONG))
        .border_color(border)
        .bg(surface)
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .active(|style| style.opacity(0.8))
        .on_click(on_click)
        .child(icon(data, size, tint))
}

pub fn quiet_icon_button(
    id: impl Into<ElementId>,
    data: &'static [u8],
    size: f32,
    tint: Hsla,
    palette: &Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<Div> {
    let hover = palette.accent_soft;
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(style::QUIET_ICON_SIZE))
        .rounded(px(style::RADIUS_SMALL))
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .active(|style| style.opacity(0.8))
        .on_click(on_click)
        .child(icon(data, size, tint))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    Primary,
    Secondary,
}

pub fn action_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    icon_data: Option<&'static [u8]>,
    kind: ButtonKind,
    palette: &Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<Div> {
    let (bg, fg, hover) = match kind {
        ButtonKind::Primary => (palette.accent, palette.on_accent, palette.accent_hover),
        ButtonKind::Secondary => (palette.surface, palette.text, palette.accent_soft),
    };
    let element_id: ElementId = id.into();
    let group: SharedString = format!("action-button-{element_id}").into();
    let mut button = div()
        .id(element_id)
        .group(group.clone())
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .h(px(style::CONTROL_HEIGHT))
        .px(px(14.))
        .cursor_pointer()
        .text_size(px(13.))
        .font_family(ui_font())
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(fg)
        .active(|style| style.opacity(0.8))
        .on_click(on_click);
    // Solid outline block painted edge to edge. It doubles as the shadow
    // backing so no page background can show through subpixel seams at the
    // rounded corners.
    button = button.child(
        div()
            .absolute()
            .inset_0()
            .rounded(px(style::RADIUS_CONTROL))
            .bg(palette.border_strong),
    );
    if kind == ButtonKind::Primary {
        button = button.child(
            div()
                .absolute()
                .top(px(style::SHADOW_OFFSET))
                .left(px(style::SHADOW_OFFSET))
                .w_full()
                .h_full()
                .rounded(px(style::RADIUS_CONTROL))
                .bg(palette.border_strong),
        );
    }
    // Face fill is inset by the stroke; the exposed backing paints the border.
    // Rendering bg and border as separate rounded shapes made the fill fringe
    // peek through at the corners and look like a gap before the shadow.
    button = button.child(
        div()
            .absolute()
            .inset(px(style::STROKE_STRONG))
            .rounded(px(style::RADIUS_CONTROL - style::STROKE_STRONG))
            .bg(bg)
            .group_hover(group, move |style| style.bg(hover)),
    );
    if let Some(data) = icon_data {
        button = button.child(icon(data, 16.0, fg));
    }
    button.child(label.into().to_string())
}

pub fn format_badge(format: Format, small: bool, palette: &Palette) -> Div {
    let color: Hsla = rgb(format.color()).into();
    div()
        .self_start()
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .h(px(if small { 18. } else { 21. }))
        .px(px(if small { 6. } else { 8. }))
        .rounded(px(style::RADIUS_BADGE))
        .border(px(style::STROKE))
        .border_color(palette.border_strong)
        .bg(color)
        .font_family(MONO)
        .text_size(px(if small { 8.5 } else { 9.5 }))
        .font_weight(FontWeight::BOLD)
        .text_color(white())
        .child(format.badge())
}

pub fn book_cover(book: &Book, palette: &Palette, width: f32, height: f32) -> Div {
    let radius = 10.0;
    let stroke = style::STROKE_STRONG;
    let inner_radius = radius - stroke;
    // Solid opaque backing paints the frame; the clipped cover is inset by
    // the stroke so it cannot bleed over or outside the rounded outline.
    let mut inner = div()
        .absolute()
        .inset(px(stroke))
        .rounded(px(inner_radius))
        .overflow_hidden()
        .bg(palette.surface_soft);

    if let Some(path) = book.cover.as_ref() {
        inner = inner.child(
            img(path.clone())
                .size_full()
                .rounded(px(inner_radius))
                .object_fit(ObjectFit::Cover),
        );
    } else {
        inner = inner.child(generated_cover(book, palette, width, height, inner_radius));
    }

    let mut cover = div()
        .relative()
        .flex_none()
        .w(px(width))
        .h(px(height))
        .rounded(px(radius))
        .overflow_hidden()
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(px(radius))
                .bg(palette.border_strong),
        )
        .child(inner);

    if width >= 100.0 {
        cover = cover.child(
            div()
                .absolute()
                .top(px(7.))
                .left(px(7.))
                .child(format_badge(book.format, false, palette)),
        );
    }

    if book.favorite && width >= 100.0 {
        cover = cover.child(
            div()
                .absolute()
                .top(px(6.))
                .right(px(6.))
                .flex()
                .items_center()
                .justify_center()
                .size(px(22.))
                .rounded_full()
                .bg(rgb(0x111111))
                .opacity(0.8)
                .child(icon(icons::STAR_FILLED, 12.0, rgb(0xF4C869).into())),
        );
    }

    if book.missing {
        cover = cover.child(
            div()
                .absolute()
                .bottom(px(7.))
                .left(px(7.))
                .right(px(7.))
                .rounded(px(style::RADIUS_BADGE))
                .border(px(style::STROKE))
                .border_color(palette.border_strong)
                .bg(palette.danger)
                .px(px(6.))
                .py(px(3.))
                .font_family(MONO)
                .text_size(px(9.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.bg)
                .text_center()
                .child(crate::i18n::tr("Файл не найден", "File missing")),
        );
    } else if book.progress > 0.0 {
        let track: Hsla = rgb(0x000000).into();
        let inset_x = if width >= 100.0 { 8.0 } else { 4.0 };
        let inset_bottom = if width >= 100.0 { 5.0 } else { 3.0 };
        cover = cover.child(
            div()
                .absolute()
                .bottom(px(inset_bottom))
                .left(px(inset_x))
                .right(px(inset_x))
                .h(px(3.))
                .rounded_full()
                .bg(track.opacity(0.38))
                .child(
                    div()
                        .h(px(3.))
                        .rounded_full()
                        .w(relative(book.progress.clamp(0.0, 1.0)))
                        .bg(palette.accent),
                ),
        );
    }

    cover
}

fn generated_cover(book: &Book, _palette: &Palette, width: f32, height: f32, radius: f32) -> Div {
    let base: Hsla = rgb(accent_for(&book.title)).into();
    let mut dark = base;
    dark.l = (base.l * 0.55).clamp(0.10, 0.45);
    let mut light = base;
    light.l = (base.l * 1.08 + 0.04).clamp(0.18, 0.70);
    let text: Hsla = rgb(0xF8F3E6).into();
    let small = width < 100.0;
    let pad = if small {
        6.0
    } else {
        (width * 0.085).clamp(10.0, 18.0)
    };
    let title_size = if small {
        9.0
    } else {
        (width * 0.105).clamp(13.0, 21.0)
    };

    let font_family = if book.format == Format::Source {
        MONO
    } else {
        SERIF
    };

    let mut inner = div()
        .flex()
        .flex_col()
        .size_full()
        .px(px(pad))
        .pt(px(if small { pad } else { pad + 20.0 }))
        .pb(px(pad))
        .justify_center()
        .text_color(text);

    let mut title = div()
        .w_full()
        .font_family(font_family)
        .font_weight(FontWeight::BOLD)
        .text_size(px(title_size))
        .line_height(px(title_size * 1.18))
        .overflow_hidden()
        .line_clamp(if small { 3 } else { 6 })
        .child(book.title.clone());
    if book.format == Format::Source {
        title = title.text_size(px(title_size * 0.72))
    }

    if !small {
        inner = inner.child(title);
    } else {
        inner = inner.child(
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(icon(
                    icons::BOOK_OPEN,
                    (width * 0.36).clamp(12.0, 20.0),
                    text.opacity(0.78),
                )),
        );
    }

    let mut cover = div()
        .relative()
        .flex()
        .flex_col()
        .size_full()
        .rounded(px(radius))
        .overflow_hidden()
        .bg(linear_gradient(
            138.0,
            linear_color_stop(light, 0.0),
            linear_color_stop(dark, 1.0),
        ));
    cover = cover.child(
        div()
            .absolute()
            .right(px(-height * 0.14))
            .bottom(px(-height * 0.09))
            .opacity(0.065)
            .child(icon(
                icons::BOOK_OPEN,
                (height * 0.52).clamp(40.0, 170.0),
                white(),
            )),
    );
    cover.child(inner)
}

pub fn section_title(text: impl Into<SharedString>, palette: &Palette) -> Div {
    div()
        .text_size(px(10.5))
        .font_family(MONO)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(palette.muted)
        .child(text.into().to_uppercase())
}

pub fn divider(palette: &Palette) -> Div {
    div().h(px(style::STROKE)).w_full().bg(palette.border)
}

pub fn avatar(name: &str, size: f32, palette: &Palette) -> Div {
    let base: Hsla = rgb(accent_for(name)).into();
    let initial = name
        .trim()
        .chars()
        .next()
        .map(|ch| ch.to_uppercase().to_string())
        .unwrap_or_else(|| "?".to_string());
    div()
        .flex_none()
        .size(px(size))
        .rounded(px(style::RADIUS_SMALL))
        .flex()
        .items_center()
        .justify_center()
        .bg(base.opacity(0.18))
        .text_color(palette.text)
        .text_size(px(size * 0.4))
        .font_weight(FontWeight::SEMIBOLD)
        .font_family(ui_font())
        .child(initial)
        .border(px(style::STROKE_STRONG))
        .border_color(palette.border_strong)
}

pub fn kv_chip(
    label: impl Into<SharedString>,
    value: impl Into<SharedString>,
    palette: &Palette,
) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(5.))
        .px(px(8.))
        .py(px(3.))
        .rounded(px(style::RADIUS_SMALL))
        .border(px(style::STROKE))
        .border_color(palette.border)
        .bg(palette.surface_soft)
        .text_size(px(11.))
        .text_color(palette.text_soft)
        .child(label.into().to_string())
        .child(
            div()
                .font_family(MONO)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.text)
                .child(value.into().to_string()),
        )
}

#[cfg(test)]
mod tests {
    use super::{render_image_bytes, select_evictable_key};
    use lru::LruCache;

    #[test]
    fn render_image_bytes_accounts_bgra_pixels() {
        let img = crate::doc::pdfium::bgra_bytes_to_render_image(10, 20, vec![0u8; 10 * 20 * 4])
            .expect("valid image");
        assert_eq!(render_image_bytes(&img), 10 * 20 * 4);
    }

    #[test]
    fn eviction_protects_current_frame_entries_and_evicts_older_lru() {
        let mut entries = LruCache::unbounded();
        // Frame 1 loaded A and B.
        entries.push("a", (10usize, 1u64));
        entries.push("b", (10usize, 1u64));
        // Frame 2 touched C and D (over byte budget 25 and entry budget 3).
        entries.push("c", (10usize, 2u64));
        entries.push("d", (10usize, 2u64));

        // First evictable key must be oldest non-current-frame ("a").
        assert_eq!(
            select_evictable_key(&entries, 3, 25, 40, 2, |v| v.1),
            Some(&"a")
        );
        entries.pop(&"a");

        // Still over byte budget (30 > 25), next evictable must be "b".
        assert_eq!(
            select_evictable_key(&entries, 3, 25, 30, 2, |v| v.1),
            Some(&"b")
        );
        entries.pop(&"b");

        // Now within budget (20 <= 25, len 2 <= 3).
        assert_eq!(select_evictable_key(&entries, 3, 25, 20, 2, |v| v.1), None);

        // Even if remaining entries in the SAME frame exceed budget, none are evicted mid-frame.
        entries.push("e", (10usize, 2u64));
        entries.push("f", (10usize, 2u64));
        assert_eq!(select_evictable_key(&entries, 3, 25, 40, 2, |v| v.1), None);
    }
}
