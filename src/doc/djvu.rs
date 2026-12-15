//! DjVu ingestion and page rendering through the pure-Rust `djvu-rs` crate.
//!
//! Page text layers are transformed into normalized word boxes for selection;
//! rendered pages are persisted as PNGs in the shared page cache.

use super::{
    Content, Document, FixedDoc, FixedKind, LinkTarget, PageLink, PageRect, PageWord, TocItem,
};
use crate::model::{Format, data_root, stable_id};
use djvu_rs::Document as DjvuHandle;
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
    let aspect = doc
        .page(0)
        .map(|page| {
            let width = page.display_width().max(1) as f32;
            let height = page.display_height().max(1) as f32;
            height / width
        })
        .unwrap_or(1.414);

    let mut search_text = Vec::with_capacity(page_count);
    for index in 0..page_count {
        let text = doc
            .page(index)
            .ok()
            .and_then(|page| page.text().ok().flatten())
            .unwrap_or_default();
        search_text.push(text);
    }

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
            slides: Vec::new(),
            source: None,
            pdf_session: None,
        }),
        toc,
        search_text,
    })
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
        let digits: String = rest.chars().take_while(|ch| ch.is_ascii_digit()).collect();
        if let Ok(page) = digits.parse::<usize>() {
            return page.checked_sub(1);
        }
    }
    let digits: String = trimmed
        .chars()
        .rev()
        .take_while(|ch| ch.is_ascii_digit())
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    let page = digits.parse::<usize>().ok()?;
    page.checked_sub(1)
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

pub fn page_cache_path(path: &Path, page: usize, width: u32) -> PathBuf {
    data_root()
        .join("cache/pages")
        .join(format!("{:016x}", stable_id(path)))
        .join(format!("djvu-{:05}-{width}.png", page + 1))
}

pub fn cover_cache_path(path: &Path) -> PathBuf {
    data_root()
        .join("cache/covers")
        .join(format!("djvu-{:016x}.png", stable_id(path)))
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
    let page_width = page_ref.display_width().max(1) as f32;
    let page_height = page_ref.display_height().max(1) as f32;
    let mut render_width = width;
    let mut render_height =
        ((render_width as f32 * page_height / page_width).round() as u32).max(1);
    if render_height > MAX_TEXTURE_DIM {
        render_height = MAX_TEXTURE_DIM;
        render_width = ((render_height as f32 * page_width / page_height).round() as u32).max(1);
    }
    let pixmap = page_ref
        .render_to_size(render_width, render_height)
        .map_err(|err| format!("Не удалось отрисовать страницу DjVu: {err}"))?;
    super::pdfium::rgba_in_place_to_render_image(pixmap.width, pixmap.height, pixmap.data)
}

#[allow(dead_code)]
pub fn render_page(path: &Path, page: usize, target_width: u32) -> Result<PathBuf, String> {
    let width = target_width.clamp(MIN_RENDER_WIDTH, MAX_RENDER_WIDTH);
    let out = page_cache_path(path, page, width);
    if out.exists() {
        return Ok(out);
    }
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("Не удалось создать кэш страниц: {err}"))?;
    }
    let doc = open_document(path)?;
    let page_ref = doc
        .page(page)
        .map_err(|err| format!("Ошибка страницы DjVu: {err}"))?;
    let page_width = page_ref.display_width().max(1) as f32;
    let page_height = page_ref.display_height().max(1) as f32;
    let mut render_width = width;
    let mut render_height =
        ((render_width as f32 * page_height / page_width).round() as u32).max(1);
    if render_height > MAX_TEXTURE_DIM {
        render_height = MAX_TEXTURE_DIM;
        render_width = ((render_height as f32 * page_width / page_height).round() as u32).max(1);
    }
    let pixmap = page_ref
        .render_to_size(render_width, render_height)
        .map_err(|err| format!("Не удалось отрисовать страницу DjVu: {err}"))?;
    let tmp = out.with_extension("png.tmp");
    image::save_buffer_with_format(
        &tmp,
        &pixmap.data,
        pixmap.width,
        pixmap.height,
        image::ColorType::Rgba8,
        image::ImageFormat::Png,
    )
    .map_err(|err| format!("Не удалось сохранить страницу DjVu: {err}"))?;
    fs::rename(&tmp, &out).map_err(|err| format!("Не удалось сохранить страницу DjVu: {err}"))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use djvu_rs::annotation::{Rect, Shape};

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
    let page_width = page.display_width().max(1) as f32;
    let page_height = page.display_height().max(1) as f32;
    let mut width = 320u32;
    let mut height = ((width as f32 * page_height / page_width).round() as u32).max(1);
    if height > super::pdf::COVER_MAX_DIM {
        height = super::pdf::COVER_MAX_DIM;
        width = ((height as f32 * page_width / page_height).round() as u32).max(1);
    }
    let pixmap = page
        .render_to_size(width, height)
        .map_err(|err| format!("Не удалось отрисовать обложку DjVu: {err}"))?;
    let tmp = out.with_extension("png.tmp");
    image::save_buffer_with_format(
        &tmp,
        &pixmap.data,
        pixmap.width,
        pixmap.height,
        image::ColorType::Rgba8,
        image::ImageFormat::Png,
    )
    .map_err(|err| format!("Не удалось сохранить обложку DjVu: {err}"))?;
    fs::rename(&tmp, &out).map_err(|err| format!("Не удалось сохранить обложку DjVu: {err}"))?;
    Ok(out)
}
