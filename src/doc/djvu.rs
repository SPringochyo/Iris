//! DjVu ingestion and page rendering through the pure-Rust `djvu-rs` crate.
//!
//! Page text layers are transformed into normalized word boxes for selection;
//! rendered pages are persisted as PNGs in the shared page cache.

use super::{
    Content, Document, FixedDoc, FixedKind, LinkTarget, PageLink, PageMetrics, PageRect, PageWord,
    TocItem,
};
use crate::model::{Format, data_root, stable_id};
use djvu_rs::Document as DjvuHandle;
use djvu_rs::djvu_render::Resampling;
use djvu_rs::text::{TextZone, TextZoneKind};
use gpui::RenderImage;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const MIN_RENDER_WIDTH: u32 = 160;
pub const MAX_RENDER_WIDTH: u32 = 4096;
const MAX_TEXTURE_DIM: u32 = 6144;

#[derive(Clone, Debug)]
pub struct DjvuProbe {
    pub title: Option<String>,
    pub author: Option<String>,
    pub pages: usize,
}

fn open_document(path: &Path) -> Result<DjvuHandle, String> {
    match DjvuHandle::open(path) {
        Ok(doc) => Ok(doc),
        Err(first) => DjvuHandle::open_dir(path).map_err(|_| {
            format!("Не удалось открыть DjVu: {first}. Возможно, это составной документ без страниц рядом с файлом.")
        }),
    }
}

pub fn probe(path: &Path) -> Result<DjvuProbe, String> {
    let doc = open_document(path)?;
    let pages = doc.page_count();
    if pages == 0 {
        return Err("В DjVu-документе нет страниц".to_string());
    }
    let (mut title, mut author) = (None, None);
    if let Ok(Some(metadata)) = doc.inner().metadata() {
        title = metadata.title.filter(|title| !title.trim().is_empty());
        author = metadata.author.filter(|author| !author.trim().is_empty());
    }
    Ok(DjvuProbe {
        title,
        author,
        pages,
    })
}

pub fn load(path: &Path) -> Result<Document, String> {
    let doc = open_document(path)?;
    let page_count = doc.page_count();
    if page_count == 0 {
        return Err("В DjVu-документе нет страниц".to_string());
    }
    let (mut title, mut author) = (None, None);
    if let Ok(Some(metadata)) = doc.inner().metadata() {
        title = metadata.title.filter(|title| !title.trim().is_empty());
        author = metadata.author.filter(|author| !author.trim().is_empty());
    }
    let mut page_metrics = Vec::with_capacity(page_count);
    let mut search_text = Vec::with_capacity(page_count);
    for index in 0..page_count {
        let (metric, text) = match doc.page(index) {
            Ok(page) => {
                let width = page.display_width().max(1) as f32;
                let height = page.display_height().max(1) as f32;
                let text = page.text().ok().flatten().unwrap_or_default();
                (
                    PageMetrics {
                        width_pt: width,
                        height_pt: height,
                        rotation: 0,
                    },
                    text,
                )
            }
            Err(_) => (PageMetrics::uniform(1.414), String::new()),
        };
        page_metrics.push(metric);
        search_text.push(text);
    }
    let aspect = dominant_aspect(&page_metrics);

    let mut toc = Vec::new();
    if let Ok(bookmarks) = doc.bookmarks() {
        for bookmark in &bookmarks {
            flatten_bookmark(bookmark, 1, None, page_count, &mut toc);
        }
    }
    let title = title.unwrap_or_else(|| super::display_title_from_path(path));
    let author = author.unwrap_or_default();

    Ok(Document {
        title,
        author,
        format: Format::Djvu,
        content: Content::Fixed(FixedDoc {
            kind: FixedKind::Djvu,
            page_count,
            aspect,
            page_metrics,
            slides: Vec::new(),
            source: None,
            pdf_session: None,
        }),
        toc,
        search_text,
    })
}

fn dominant_aspect(metrics: &[PageMetrics]) -> f32 {
    let mut aspects: Vec<f32> = metrics
        .iter()
        .map(PageMetrics::aspect)
        .filter(|a| a.is_finite() && *a > 0.05 && *a < 20.0)
        .collect();
    if aspects.is_empty() {
        return 1.414;
    }
    aspects.sort_by(|a, b| a.total_cmp(b));
    aspects[aspects.len() / 2]
}

fn first_bookmark_descendant_page(bookmark: &djvu_rs::DjVuBookmark) -> Option<usize> {
    if let Some(page) = bookmark_page(&bookmark.url) {
        return Some(page);
    }
    for child in &bookmark.children {
        if let Some(page) = first_bookmark_descendant_page(child) {
            return Some(page);
        }
    }
    None
}

fn flatten_bookmark(
    bookmark: &djvu_rs::DjVuBookmark,
    level: u8,
    inherited_page: Option<usize>,
    page_count: usize,
    out: &mut Vec<TocItem>,
) {
    let max_page = page_count.saturating_sub(1);
    let page = bookmark_page(&bookmark.url)
        .or_else(|| first_bookmark_descendant_page(bookmark))
        .or(inherited_page)
        .map(|page| page.min(max_page));
    let next_level = if let Some(page) = page
        && !bookmark.title.trim().is_empty()
    {
        out.push(TocItem {
            title: bookmark.title.trim().to_string(),
            level: level.clamp(1, 6),
            section: page,
        });
        (level + 1).min(6)
    } else {
        level
    };
    for child in &bookmark.children {
        flatten_bookmark(child, next_level, page, page_count, out);
    }
}

fn bookmark_page(url: &str) -> Option<usize> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some((_, rest)) = trimmed.split_once("page=") {
        let len = rest
            .bytes()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        if len > 0
            && let Ok(page) = rest[..len].parse::<usize>()
        {
            return page.checked_sub(1);
        }
    }
    let start = trimmed
        .bytes()
        .rposition(|byte| !byte.is_ascii_digit())
        .map_or(0, |index| index + 1);
    if start >= trimmed.len() {
        return None;
    }
    trimmed[start..].parse::<usize>().ok()?.checked_sub(1)
}

/// Extracts clickable link regions from DjVu annotations.
pub fn page_links(path: &Path, page: usize) -> Result<Vec<PageLink>, String> {
    let doc = open_document(path)?;
    let page_count = doc.page_count();
    let page_ref = doc
        .page(page)
        .map_err(|err| format!("Ошибка страницы DjVu: {err}"))?;
    let links = doc
        .inner()
        .page(page)
        .ok()
        .and_then(|underlying| underlying.hyperlinks().ok())
        .unwrap_or_default();
    let page_w = page_ref.width().max(1) as f32;
    let page_h = page_ref.height().max(1) as f32;
    let rotation = page_ref.rotation();
    let mut out = Vec::new();
    for area in links {
        let url = area.url.trim();
        if url.is_empty() {
            continue;
        }
        let Some(rect) = link_rect(&area.shape, rotation, page_w, page_h) else {
            continue;
        };
        let target = if url.starts_with('#') {
            bookmark_page(url)
                .filter(|index| *index < page_count)
                .map(LinkTarget::Page)
                .unwrap_or_else(|| LinkTarget::Url(url.to_string()))
        } else {
            LinkTarget::Url(url.to_string())
        };
        out.push(PageLink { rect, target });
    }
    Ok(out)
}

fn link_rect(
    shape: &djvu_rs::annotation::Shape,
    rotation: djvu_rs::Rotation,
    page_w: f32,
    page_h: f32,
) -> Option<PageRect> {
    let (x, y, w, h) = shape_bbox(shape)?;
    let u0 = x as f32 / page_w;
    let u1 = (x + w) as f32 / page_w;
    let v0 = y as f32 / page_h;
    let v1 = (y + h) as f32 / page_h;
    let (x0, x1, y0, y1) = match rotation {
        djvu_rs::Rotation::None => (u0, u1, 1.0 - v1, 1.0 - v0),
        djvu_rs::Rotation::Rot180 => (1.0 - u1, 1.0 - u0, v0, v1),
        djvu_rs::Rotation::Cw90 => (v0, v1, u0, u1),
        djvu_rs::Rotation::Ccw90 => (1.0 - v1, 1.0 - v0, 1.0 - u1, 1.0 - u0),
    };
    let x0 = x0.clamp(0.0, 1.0);
    let x1 = x1.clamp(0.0, 1.0);
    let y0 = y0.clamp(0.0, 1.0);
    let y1 = y1.clamp(0.0, 1.0);
    let rect_w = x1 - x0;
    let rect_h = y1 - y0;
    if rect_w <= 0.001 || rect_h <= 0.001 {
        return None;
    }
    Some(PageRect {
        x: x0,
        y: y0,
        w: rect_w,
        h: rect_h,
    })
}

fn shape_bbox(shape: &djvu_rs::annotation::Shape) -> Option<(u32, u32, u32, u32)> {
    use djvu_rs::annotation::Shape;
    let (x, y, width, height) = match shape {
        Shape::Rect(rect) | Shape::Oval(rect) | Shape::Text(rect) => {
            (rect.x, rect.y, rect.width, rect.height)
        }
        Shape::Poly(points) => {
            let (&(first_x, first_y), rest) = points.split_first()?;
            let (min_x, min_y, max_x, max_y) = rest.iter().fold(
                (first_x, first_y, first_x, first_y),
                |(min_x, min_y, max_x, max_y), &(px, py)| {
                    (min_x.min(px), min_y.min(py), max_x.max(px), max_y.max(py))
                },
            );
            (min_x, min_y, max_x - min_x, max_y - min_y)
        }
        Shape::Line(x1, y1, x2, y2) => {
            let min_x = (*x1).min(*x2);
            let min_y = (*y1).min(*y2);
            let max_x = (*x1).max(*x2);
            let max_y = (*y1).max(*y2);
            (min_x, min_y, max_x - min_x, max_y - min_y)
        }
    };
    (width > 0 && height > 0).then_some((x, y, width, height))
}

/// Extracts normalized word boxes from the DjVu text layer.
pub fn page_words(path: &Path, page: usize, render_width: u32) -> Result<Vec<PageWord>, String> {
    let doc = open_document(path)?;
    let page_ref = doc
        .page(page)
        .map_err(|err| format!("Ошибка страницы DjVu: {err}"))?;
    let page_width = page_ref.display_width().max(1) as f32;
    let page_height = page_ref.display_height().max(1) as f32;
    let render_width = render_width.max(320);
    let render_height = ((render_width as f32 * page_height / page_width).round() as u32).max(1);
    let Some(layer) = page_ref
        .text_layer()
        .map_err(|err| format!("Не удалось прочитать текст DjVu: {err}"))?
        .map(|layer| {
            layer.transform(
                page_ref.width(),
                page_ref.height(),
                page_ref.rotation(),
                render_width,
                render_height,
            )
        })
    else {
        return Ok(Vec::new());
    };

    let mut words = Vec::new();
    let mut next_line = 1u32;
    let mut next_paragraph = 1u32;
    for zone in &layer.zones {
        walk_text_zone(
            zone,
            render_width as f32,
            render_height as f32,
            &mut next_line,
            &mut next_paragraph,
            0,
            0,
            &mut words,
        );
    }
    if words.is_empty() {
        for zone in &layer.zones {
            collect_line_words(
                zone,
                render_width as f32,
                render_height as f32,
                &mut next_line,
                &mut next_paragraph,
                &mut words,
            );
        }
    }
    Ok(words)
}

#[allow(clippy::too_many_arguments)]
fn walk_text_zone(
    zone: &TextZone,
    render_w: f32,
    render_h: f32,
    next_line: &mut u32,
    next_paragraph: &mut u32,
    mut line: u32,
    mut paragraph: u32,
    words: &mut Vec<PageWord>,
) {
    if zone.kind == TextZoneKind::Line {
        line = *next_line;
        *next_line += 1;
    }
    if matches!(
        zone.kind,
        TextZoneKind::Page | TextZoneKind::Column | TextZoneKind::Region | TextZoneKind::Para
    ) {
        paragraph = *next_paragraph;
        *next_paragraph += 1;
    }
    if zone.kind == TextZoneKind::Word && !zone.text.trim().is_empty() {
        words.push(PageWord {
            text: zone.text.trim().to_string(),
            rect: PageRect {
                x: zone.rect.x as f32 / render_w.max(1.0),
                y: zone.rect.y as f32 / render_h.max(1.0),
                w: zone.rect.width as f32 / render_w.max(1.0),
                h: zone.rect.height as f32 / render_h.max(1.0),
            },
            line,
            paragraph,
        });
    }
    for child in &zone.children {
        walk_text_zone(
            child,
            render_w,
            render_h,
            next_line,
            next_paragraph,
            line,
            paragraph,
            words,
        );
    }
}

fn collect_line_words(
    zone: &TextZone,
    render_w: f32,
    render_h: f32,
    next_line: &mut u32,
    next_paragraph: &mut u32,
    words: &mut Vec<PageWord>,
) {
    if zone.kind == TextZoneKind::Line && !zone.text.trim().is_empty() {
        words.push(PageWord {
            text: zone.text.trim().to_string(),
            rect: PageRect {
                x: zone.rect.x as f32 / render_w.max(1.0),
                y: zone.rect.y as f32 / render_h.max(1.0),
                w: zone.rect.width as f32 / render_w.max(1.0),
                h: zone.rect.height as f32 / render_h.max(1.0),
            },
            line: *next_line,
            paragraph: *next_paragraph,
        });
        *next_line += 1;
        *next_paragraph += 1;
    }
    for child in &zone.children {
        collect_line_words(child, render_w, render_h, next_line, next_paragraph, words);
    }
}

pub fn cover_cache_path(path: &Path) -> PathBuf {
    data_root()
        .join("cache/covers")
        .join(format!("djvu-{:016x}.png", stable_id(path)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RenderPlan {
    width: u32,
    height: u32,
    use_lanczos3: bool,
}

/// Plans DjVu rasterization dimensions and resampling strategy.
///
/// `djvu-rs`'s default bilinear compositor uses 4-bit fractional stepping
/// (`FRACBITS = 4`), which truncates the step and crops right/bottom edges
/// while causing sawtooth scale jumps during zoom, and switches to a 4×4
/// binary `sub4_mask` at low scales (jagged draft-like text in two-page mode).
///
/// Using exact 1:1 native dimensions when `target_width >= page_width` avoids
/// both defects and skips pointless CPU upscaling; downscales and oversized
/// clamps use `Resampling::Lanczos3`, which composites at 1:1 native and
/// resamples cleanly in floating point.
fn render_plan(
    target_width: u32,
    page_width: u32,
    page_height: u32,
    max_width: u32,
    max_height: u32,
) -> RenderPlan {
    let page_w = page_width.max(1);
    let page_h = page_height.max(1);
    let max_w = max_width.max(1);
    let max_h = max_height.max(1);
    let fits_native = page_w <= max_w && page_h <= max_h;
    if target_width >= page_w && fits_native {
        return RenderPlan {
            width: page_w,
            height: page_h,
            use_lanczos3: false,
        };
    }
    let desired_w = if fits_native {
        target_width.min(page_w)
    } else {
        target_width.min(max_w)
    }
    .max(1);
    let mut render_width = desired_w;
    let mut render_height =
        ((render_width as f32 * page_h as f32 / page_w as f32).round() as u32).max(1);
    if render_height > max_h {
        render_height = max_h;
        render_width =
            ((render_height as f32 * page_w as f32 / page_h as f32).round() as u32).max(1);
    }
    let is_native = render_width == page_w && render_height == page_h;
    RenderPlan {
        width: render_width,
        height: render_height,
        use_lanczos3: !is_native,
    }
}

fn render_page_pixmap(
    page_ref: &djvu_rs::Page<'_>,
    plan: RenderPlan,
    context: &str,
) -> Result<djvu_rs::Pixmap, String> {
    let mut opts = page_ref.options_for_size(plan.width, plan.height);
    if plan.use_lanczos3 {
        opts = opts.with_resampling(Resampling::Lanczos3);
    }
    page_ref
        .render_with(&opts)
        .map_err(|err| format!("{context}: {err}"))
}

/// Renders a DjVu page directly into a GPUI `RenderImage` in memory without PNG round-trips.
pub fn render_page_image(
    path: &Path,
    page: usize,
    target_width: u32,
) -> Result<Arc<RenderImage>, String> {
    let width = target_width.clamp(MIN_RENDER_WIDTH, MAX_RENDER_WIDTH);
    let doc = open_document(path)?;
    let page_ref = doc
        .page(page)
        .map_err(|err| format!("Ошибка страницы DjVu: {err}"))?;
    let plan = render_plan(
        width,
        page_ref.display_width(),
        page_ref.display_height(),
        MAX_RENDER_WIDTH,
        MAX_TEXTURE_DIM,
    );
    let pixmap = render_page_pixmap(&page_ref, plan, "Не удалось отрисовать страницу DjVu")?;
    super::pdfium::rgba_in_place_to_render_image(pixmap.width, pixmap.height, pixmap.data)
}

pub fn render_cover(path: &Path) -> Result<PathBuf, String> {
    let out = cover_cache_path(path);
    if out.exists() {
        let _ = super::pdf::downscale_cover_if_oversized(&out, super::pdf::COVER_MAX_DIM);
        return Ok(out);
    }
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("Не удалось создать кэш обложек: {err}"))?;
    }
    let doc = open_document(path)?;
    let page = doc
        .page(0)
        .map_err(|err| format!("Ошибка страницы DjVu: {err}"))?;
    let plan = render_plan(
        320,
        page.display_width(),
        page.display_height(),
        320,
        super::pdf::COVER_MAX_DIM,
    );
    let pixmap = render_page_pixmap(&page, plan, "Не удалось отрисовать обложку DjVu")?;
    let tmp = out.with_extension(format!("{}.tmp", super::temp_suffix()));
    let result = (|| -> Result<(), String> {
        image::save_buffer_with_format(
            &tmp,
            &pixmap.data,
            pixmap.width,
            pixmap.height,
            image::ColorType::Rgba8,
            image::ImageFormat::Png,
        )
        .map_err(|err| format!("Не удалось сохранить обложку DjVu: {err}"))?;
        fs::rename(&tmp, &out)
            .map_err(|err| format!("Не удалось сохранить обложку DjVu: {err}"))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use djvu_rs::annotation::{Rect, Shape};

    #[test]
    fn dominant_aspect_prefers_body_pages_over_outlier_cover() {
        let metrics = vec![
            PageMetrics {
                width_pt: 1200.0,
                height_pt: 1200.0,
                rotation: 0,
            },
            PageMetrics {
                width_pt: 1000.0,
                height_pt: 1450.0,
                rotation: 0,
            },
            PageMetrics {
                width_pt: 1000.0,
                height_pt: 1450.0,
                rotation: 0,
            },
        ];
        assert!((dominant_aspect(&metrics) - 1.45).abs() < 1e-4);
        assert!((dominant_aspect(&[]) - 1.414).abs() < 1e-4);
    }

    #[test]
    fn render_plan_uses_lanczos3_on_downscale_and_native_at_or_above_1x() {
        let down = render_plan(735, 1708, 2597, MAX_RENDER_WIDTH, MAX_TEXTURE_DIM);
        assert_eq!(
            down,
            RenderPlan {
                width: 735,
                height: 1118,
                use_lanczos3: true,
            }
        );

        let exact = render_plan(1708, 1708, 2597, MAX_RENDER_WIDTH, MAX_TEXTURE_DIM);
        assert_eq!(
            exact,
            RenderPlan {
                width: 1708,
                height: 2597,
                use_lanczos3: false,
            }
        );

        let upscale = render_plan(2500, 1708, 2597, MAX_RENDER_WIDTH, MAX_TEXTURE_DIM);
        assert_eq!(
            upscale,
            RenderPlan {
                width: 1708,
                height: 2597,
                use_lanczos3: false,
            }
        );

        let oversized = render_plan(4096, 5000, 7500, MAX_RENDER_WIDTH, MAX_TEXTURE_DIM);
        assert_eq!(
            oversized,
            RenderPlan {
                width: 4096,
                height: 6144,
                use_lanczos3: true,
            }
        );

        let cover = render_plan(320, 1960, 2821, 320, super::super::pdf::COVER_MAX_DIM);
        assert!(cover.use_lanczos3);
        assert!(cover.width <= 320);
        assert!(cover.height <= super::super::pdf::COVER_MAX_DIM);
    }

    #[test]
    fn link_rect_normalizes_bbox_and_rotation() {
        let shape = Shape::Rect(Rect {
            x: 0,
            y: 50,
            width: 100,
            height: 50,
        });
        let none = link_rect(&shape, djvu_rs::Rotation::None, 200.0, 200.0).unwrap();
        assert!((none.x - 0.0).abs() < 0.001);
        assert!((none.y - 0.5).abs() < 0.001);
        assert!((none.w - 0.5).abs() < 0.001);
        assert!((none.h - 0.25).abs() < 0.001);

        let cw = link_rect(&shape, djvu_rs::Rotation::Cw90, 200.0, 200.0).unwrap();
        assert!((cw.x - 0.25).abs() < 0.001);
        assert!((cw.y - 0.0).abs() < 0.001);
        assert!((cw.w - 0.25).abs() < 0.001);
        assert!((cw.h - 0.5).abs() < 0.001);

        let ccw = link_rect(&shape, djvu_rs::Rotation::Ccw90, 200.0, 200.0).unwrap();
        assert!((ccw.x - 0.5).abs() < 0.001);
        assert!((ccw.y - 0.5).abs() < 0.001);
        assert!((ccw.w - 0.25).abs() < 0.001);
        assert!((ccw.h - 0.5).abs() < 0.001);

        let rot = link_rect(&shape, djvu_rs::Rotation::Rot180, 200.0, 200.0).unwrap();
        assert!((rot.x - 0.5).abs() < 0.001);
        assert!((rot.y - 0.25).abs() < 0.001);

        let poly = Shape::Poly(vec![(10, 20), (30, 10), (20, 40)]);
        let bbox = shape_bbox(&poly).unwrap();
        assert_eq!(bbox, (10, 10, 20, 30));
        assert!(shape_bbox(&Shape::Line(1, 2, 2, 2)).is_none());
    }

    #[test]
    fn bookmark_page_parses_page_fragments_without_allocating() {
        assert_eq!(bookmark_page("#page=2"), Some(1));
        assert_eq!(bookmark_page("#page=12abc"), Some(11));
        assert_eq!(bookmark_page("#3"), Some(2));
        assert_eq!(bookmark_page("#page=0"), None);
        assert_eq!(bookmark_page("chapter"), None);
    }
}
