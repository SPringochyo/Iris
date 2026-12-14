//! DjVu ingestion and page rendering through the pure-Rust `djvu-rs` crate.
//!
//! Page text layers are transformed into normalized word boxes for selection;
//! rendered pages are persisted as PNGs in the shared page cache.

use super::{Content, Document, FixedDoc, FixedKind, PageRect, PageWord, TocItem};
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
