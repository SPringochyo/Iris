//! PDF ingestion through Poppler utilities.
//!
//! `pdfinfo` supplies metadata/page count/aspect, `pdftotext` supplies search
//! text and per-word boxes, `pdftohtml` supplies the nested document outline,
//! and `pdftoppm` renders cached page PNGs. Rendering and word extraction are
//! safe to call from GPUI background executors.

use super::{Content, Document, FixedDoc, FixedKind, PageRect, PageWord, TocItem};
use crate::model::{Format, data_root, stable_id};
use gpui::RenderImage;
use quick_xml::Reader;
use quick_xml::events::Event;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

pub const MIN_RENDER_DPI: u32 = 36;
pub const MAX_RENDER_DPI: u32 = 500;
pub const COVER_MAX_DIM: u32 = 480;
const MAX_TEXTURE_DIM: u32 = 6144;

pub(crate) fn configure_background_command(cmd: &mut Command) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(target_os = "windows"))]
    let _ = cmd;
}

fn run_command_output(mut cmd: Command) -> std::io::Result<std::process::Output> {
    configure_background_command(&mut cmd);
    cmd.output()
}

#[derive(Clone, Debug)]
pub struct PdfProbe {
    pub title: Option<String>,
    pub author: Option<String>,
    pub pages: usize,
    pub aspect: f32,
}

pub fn probe(path: &Path) -> Result<PdfProbe, String> {
    match probe_poppler(path) {
        Ok(probe) => Ok(probe),
        Err(probe_err) => {
            let session = super::pdfium::PdfSession::open(path).map_err(|_| probe_err)?;
            let (title, author) = session.metadata();
            Ok(PdfProbe {
                title,
                author,
                pages: session.page_count(),
                aspect: session.aspect(),
            })
        }
    }
}

fn probe_poppler(path: &Path) -> Result<PdfProbe, String> {
    let mut cmd = Command::new("pdfinfo");
    cmd.arg(path).env("LC_ALL", "C");
    let output = run_command_output(cmd)
        .map_err(|err| format!("Не найден pdfinfo (пакет poppler): {err}"))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(format!("PDF не открывается: {}", err.trim()));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut title = None;
    let mut author = None;
    let mut pages = 0usize;
    let mut aspect = 842.0 / 595.0;

    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        match key {
            "Title" => {
                if !value.is_empty() {
                    title = Some(value.to_string());
                }
            }
            "Author" => {
                if !value.is_empty() {
                    author = Some(value.to_string());
                }
            }
            "Pages" => {
                pages = value.parse().unwrap_or(0);
            }
            "Page size" => {
                if let Some((width, height)) = parse_page_size(value)
                    && width > 0.0
                    && height > 0.0
                {
                    aspect = height / width;
                }
            }
            _ => {}
        }
    }
    if pages == 0 {
        return Err("Не удалось определить количество страниц PDF".to_string());
    }
    Ok(PdfProbe {
        title,
        author,
        pages,
        aspect,
    })
}

fn parse_page_size(value: &str) -> Option<(f32, f32)> {
    let numbers: Vec<f32> = value
        .split_whitespace()
        .filter_map(|part| part.parse::<f32>().ok())
        .collect();
    if numbers.len() >= 2 {
        Some((numbers[0], numbers[1]))
    } else {
        None
    }
}

pub fn load(path: &Path) -> Result<Document, String> {
    let (info, pdf_session, toc) = match probe_poppler(path) {
        Ok(info) => {
            let session = super::pdfium::PdfSession::open(path).ok();
            let mut toc = extract_outline(path, info.pages);
            if toc.is_empty()
                && let Some(session) = session.as_ref()
            {
                toc = session.extract_outline();
            }
            (info, session, toc)
        }
        Err(probe_err) => {
            let session = super::pdfium::PdfSession::open(path).map_err(|_| probe_err)?;
            let (title, author) = session.metadata();
            let info = PdfProbe {
                title,
                author,
                pages: session.page_count(),
                aspect: session.aspect(),
            };
            let toc = session.extract_outline();
            (info, Some(session), toc)
        }
    };
    let search_text = Vec::new();
    let title = info
        .title
        .filter(|title| !title.trim().is_empty())
        .unwrap_or_else(|| super::display_title_from_path(path));
    let author = info.author.unwrap_or_default();

    Ok(Document {
        title,
        author,
        format: Format::Pdf,
        content: Content::Fixed(FixedDoc {
            kind: FixedKind::Pdf,
            page_count: info.pages,
            aspect: info.aspect,
            slides: Vec::new(),
            source: None,
            pdf_session,
        }),
        toc,
        search_text,
    })
}

/// Renders a PDF page (or clipped viewport tile) directly into a GPUI `RenderImage`
/// in BGRA format using memory-mapped PDFium when available, falling back to `pdftoppm`.
pub fn render_page_image(
    path: &Path,
    session: Option<&Arc<super::pdfium::PdfSession>>,
    page: usize,
    full_w: u32,
    full_h: u32,
    clip: Option<(i32, i32, i32, i32)>,
    lcd_text: bool,
) -> Result<Arc<RenderImage>, String> {
    if let Some(session) = session {
        return session.render_region_with_options(
            page,
            full_w as i32,
            full_h as i32,
            clip,
            lcd_text,
        );
    }
    let dpi = ((full_w as f32 / 8.27) * 1.0)
        .round()
        .clamp(MIN_RENDER_DPI as f32, MAX_RENDER_DPI as f32) as u32;
    let png_path = render_page(path, page, dpi)?;
    let rgba = image::open(&png_path)
        .map_err(|err| format!("Не удалось декодировать страницу PDF: {err}"))?
        .into_rgba8();
    let (w, h) = rgba.dimensions();
    super::pdfium::rgba_in_place_to_render_image(w, h, rgba.into_raw())
}

fn extract_outline(path: &Path, page_count: usize) -> Vec<TocItem> {
    let mut cmd = Command::new("pdftohtml");
    cmd.args([
        "-xml",
        "-i",
        "-noframes",
        "-f",
        "1",
        "-l",
        "1",
        "-stdout",
        "-enc",
        "UTF-8",
    ])
    .arg(path)
    .env("LC_ALL", "C");
    let output = run_command_output(cmd);
    let Ok(output) = output else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let xml = String::from_utf8_lossy(&output.stdout);
    parse_outline_xml(&xml, page_count)
}

#[derive(Clone, Debug)]
struct OutlineNode {
    title: String,
    page: Option<usize>,
    children: Vec<OutlineNode>,
}

fn parse_outline_xml(xml: &str, page_count: usize) -> Vec<TocItem> {
    let Some(start) = xml.find("<outline>") else {
        return Vec::new();
    };
    let slice = &xml[start..];
    let mut reader = Reader::from_str(slice);
    reader.config_mut().trim_text(false);

    let mut stack: Vec<Vec<OutlineNode>> = Vec::new();
    let mut current_item: Option<(Option<usize>, String)> = None;
    let mut roots: Vec<OutlineNode> = Vec::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(event)) => {
                let local = event.local_name();
                if local.as_ref() == b"outline" {
                    stack.push(Vec::new());
                } else if local.as_ref() == b"item" && !stack.is_empty() {
                    let page = parse_item_page(&event);
                    current_item = Some((page, String::new()));
                }
            }
            Ok(Event::Empty(event)) => {
                if event.local_name().as_ref() == b"outline" && stack.is_empty() {
                    break;
                }
            }
            Ok(Event::Text(event)) => {
                if let Some((_, buf)) = current_item.as_mut() {
                    let raw = event.decode().unwrap_or_default();
                    let decoded = quick_xml::escape::unescape(&raw)
                        .map(|text| text.into_owned())
                        .unwrap_or_else(|_| raw.into_owned());
                    buf.push_str(&decoded);
                }
            }
            Ok(Event::CData(event)) => {
                if let Some((_, buf)) = current_item.as_mut() {
                    buf.push_str(&String::from_utf8_lossy(event.as_ref()));
                }
            }
            Ok(Event::GeneralRef(event)) => {
                if let Some((_, buf)) = current_item.as_mut() {
                    if let Ok(Some(ch)) = event.resolve_char_ref() {
                        buf.push(ch);
                    } else {
                        let name = event.decode().unwrap_or_default();
                        if let Some(resolved) = quick_xml::escape::resolve_predefined_entity(&name)
                        {
                            buf.push_str(resolved);
                        } else {
                            buf.push('&');
                            buf.push_str(&name);
                            buf.push(';');
                        }
                    }
                }
            }
            Ok(Event::End(event)) => {
                let local = event.local_name();
                if local.as_ref() == b"item" {
                    if let Some((page, raw_title)) = current_item.take()
                        && let Some(frame) = stack.last_mut()
                    {
                        let title = collapse_whitespace(&raw_title);
                        frame.push(OutlineNode {
                            title,
                            page,
                            children: Vec::new(),
                        });
                    }
                } else if local.as_ref() == b"outline"
                    && let Some(children) = stack.pop()
                {
                    if let Some(parent_frame) = stack.last_mut() {
                        if let Some(parent_node) = parent_frame.last_mut() {
                            parent_node.children.extend(children);
                        } else {
                            parent_frame.extend(children);
                        }
                    } else {
                        roots.extend(children);
                        break;
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            Ok(_) => {}
        }
    }

    while let Some(children) = stack.pop() {
        if let Some(parent_frame) = stack.last_mut() {
            if let Some(parent_node) = parent_frame.last_mut() {
                parent_node.children.extend(children);
            } else {
                parent_frame.extend(children);
            }
        } else {
            roots.extend(children);
        }
    }

    let mut out = Vec::new();
    flatten_outline(&roots, 1, page_count, &mut out);
    out
}

fn parse_item_page(event: &quick_xml::events::BytesStart<'_>) -> Option<usize> {
    for attr in event.attributes().flatten() {
        if attr.key.local_name().as_ref() == b"page" {
            let value = attr
                .unescape_value()
                .ok()
                .map(|value| value.into_owned())
                .unwrap_or_else(|| String::from_utf8_lossy(&attr.value).into_owned());
            return value.trim().parse::<usize>().ok();
        }
    }
    None
}

fn collapse_whitespace(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn first_descendant_page(nodes: &[OutlineNode], max_page: usize) -> Option<usize> {
    for node in nodes {
        if let Some(page) = node
            .page
            .and_then(|page| page.checked_sub(1))
            .map(|page| page.min(max_page))
        {
            return Some(page);
        }
        if let Some(page) = first_descendant_page(&node.children, max_page) {
            return Some(page);
        }
    }
    None
}

fn flatten_outline(nodes: &[OutlineNode], level: u8, page_count: usize, out: &mut Vec<TocItem>) {
    let max_page = page_count.saturating_sub(1);
    for node in nodes {
        let page = node
            .page
            .and_then(|page| page.checked_sub(1))
            .map(|page| page.min(max_page))
            .or_else(|| first_descendant_page(&node.children, max_page));
        let next_level = if !node.title.is_empty()
            && let Some(page) = page
        {
            out.push(TocItem {
                title: node.title.clone(),
                level: level.clamp(1, 6),
                section: page,
            });
            (level + 1).min(6)
        } else {
            level
        };
        flatten_outline(&node.children, next_level, page_count, out);
    }
}

#[allow(dead_code)]
pub fn extract_text_pages(path: &Path, page_count: usize) -> Vec<String> {
    extract_text_pages_with_session(path, page_count, None)
}

pub fn extract_text_pages_with_session(
    path: &Path,
    page_count: usize,
    session: Option<&Arc<super::pdfium::PdfSession>>,
) -> Vec<String> {
    let mut cmd = Command::new("pdftotext");
    cmd.args(["-layout", "-enc", "UTF-8"])
        .arg(path)
        .arg("-")
        .env("LC_ALL", "C");
    let output = run_command_output(cmd);
    let mut pages = match output {
        Ok(output) if output.status.success() => {
            let text = String::from_utf8_lossy(&output.stdout);
            text.split('\u{000c}')
                .map(|page| page.trim().to_string())
                .collect::<Vec<_>>()
        }
        _ => {
            if let Some(session) = session {
                session.extract_text_pages()
            } else if let Ok(session) = super::pdfium::PdfSession::open(path) {
                session.extract_text_pages()
            } else {
                Vec::new()
            }
        }
    };
    if pages.len() > page_count {
        pages.truncate(page_count);
    }
    while pages.len() < page_count {
        pages.push(String::new());
    }
    pages
}

/// Extracts normalized word boxes for a single PDF page with `pdftotext -tsv`,
/// falling back to PDFium (`FPDFText_*`) when Poppler is unavailable.
#[allow(dead_code)]
pub fn page_words(path: &Path, page: usize) -> Result<Vec<PageWord>, String> {
    page_words_with_session(path, None, page)
}

pub fn page_words_with_session(
    path: &Path,
    session: Option<&Arc<super::pdfium::PdfSession>>,
    page: usize,
) -> Result<Vec<PageWord>, String> {
    let mut cmd = Command::new("pdftotext");
    cmd.args([
        "-tsv",
        "-f",
        &(page + 1).to_string(),
        "-l",
        &(page + 1).to_string(),
        "-enc",
        "UTF-8",
    ])
    .arg(path)
    .arg("-")
    .env("LC_ALL", "C");
    match run_command_output(cmd) {
        Ok(output) if output.status.success() => {
            Ok(parse_tsv_words(&String::from_utf8_lossy(&output.stdout)))
        }
        Ok(output) => {
            if let Some(session) = session
                && let Ok(words) = session.page_words(page)
            {
                return Ok(words);
            }
            let err = String::from_utf8_lossy(&output.stderr);
            Err(format!("Не удалось извлечь слова PDF: {}", err.trim()))
        }
        Err(err) => {
            if let Some(session) = session {
                return session.page_words(page);
            }
            if let Ok(opened) = super::pdfium::PdfSession::open(path) {
                return opened.page_words(page);
            }
            Err(format!("Не найден pdftotext (пакет poppler): {err}"))
        }
    }
}

fn parse_tsv_words(tsv: &str) -> Vec<PageWord> {
    let mut page_width = 0.0f32;
    let mut page_height = 0.0f32;
    let mut words = Vec::new();
    let mut lines: HashMap<(u32, u32), u32> = HashMap::new();
    let mut next_line = 1u32;

    for (row, line) in tsv.lines().enumerate() {
        let columns: Vec<&str> = line.split('\t').collect();
        if row == 0 || columns.len() < 12 {
            continue;
        }
        let level = columns[0].trim().parse::<u32>().unwrap_or(0);
        if level == 1 {
            page_width = columns[8].trim().parse().unwrap_or(0.0);
            page_height = columns[9].trim().parse().unwrap_or(0.0);
            continue;
        }
        if level != 5 {
            continue;
        }
        let text = columns[11].trim();
        if text.is_empty() || page_width <= 0.0 || page_height <= 0.0 {
            continue;
        }
        let paragraph = columns[2].trim().parse::<u32>().unwrap_or(0);
        let line_number = columns[4].trim().parse::<u32>().unwrap_or(0);
        let line_key = (paragraph, line_number);
        let group = *lines.entry(line_key).or_insert_with(|| {
            let value = next_line;
            next_line += 1;
            value
        });
        let left = columns[6].trim().parse::<f32>().unwrap_or(0.0);
        let top = columns[7].trim().parse::<f32>().unwrap_or(0.0);
        let width = columns[8].trim().parse::<f32>().unwrap_or(0.0);
        let height = columns[9].trim().parse::<f32>().unwrap_or(0.0);
        words.push(PageWord {
            text: text.to_string(),
            rect: PageRect {
                x: left / page_width,
                y: top / page_height,
                w: width / page_width,
                h: height / page_height,
            },
            line: group,
            paragraph,
        });
    }
    words
}

pub fn page_cache_path(path: &Path, page: usize, dpi: u32) -> PathBuf {
    data_root()
        .join("cache/pages")
        .join(format!("{:016x}", stable_id(path)))
        .join(format!("pdf-{:05}-{dpi}.png", page + 1))
}

pub fn cover_cache_path(path: &Path) -> PathBuf {
    data_root()
        .join("cache/covers")
        .join(format!("pdf-{:016x}.png", stable_id(path)))
}

pub fn render_page(path: &Path, page: usize, dpi: u32) -> Result<PathBuf, String> {
    let dpi = dpi.clamp(MIN_RENDER_DPI, MAX_RENDER_DPI);
    let out = page_cache_path(path, page, dpi);
    if out.exists() {
        return Ok(out);
    }
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("Не удалось создать кэш страниц: {err}"))?;
    }
    render_to(path, page, dpi, &out)?;
    Ok(out)
}

pub fn render_cover(path: &Path) -> Result<PathBuf, String> {
    let out = cover_cache_path(path);
    if out.exists() {
        let _ = downscale_cover_if_oversized(&out, COVER_MAX_DIM);
        return Ok(out);
    }
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("Не удалось создать кэш обложек: {err}"))?;
    }
    if let Err(err) = render_scaled_to(path, 0, COVER_MAX_DIM, &out) {
        let session = super::pdfium::PdfSession::open(path).map_err(|_| err)?;
        session.render_cover_png(COVER_MAX_DIM, &out)?;
    }
    Ok(out)
}

/// Shrinks an already-cached cover PNG in place when either edge exceeds `max_dim` pixels.
/// Returns `true` if the file on disk was replaced.
pub(crate) fn downscale_cover_if_oversized(path: &Path, max_dim: u32) -> bool {
    let Ok((w, h)) = image::image_dimensions(path) else {
        return false;
    };
    if w <= max_dim && h <= max_dim {
        return false;
    }
    let Ok(img) = image::open(path) else {
        return false;
    };
    let resized = img.resize(max_dim, max_dim, image::imageops::FilterType::Triangle);
    let tmp = path.with_extension("png.tmp");
    if resized
        .save_with_format(&tmp, image::ImageFormat::Png)
        .is_err()
    {
        let _ = fs::remove_file(&tmp);
        return false;
    }
    if fs::rename(&tmp, path).is_err() {
        let _ = fs::remove_file(&tmp);
        return false;
    }
    true
}

fn render_scaled_to(path: &Path, page: usize, max_dim: u32, out: &Path) -> Result<(), String> {
    let parent = out
        .parent()
        .ok_or_else(|| "Неверный путь кэша".to_string())?;
    let stem = format!(
        ".iris-cover-{}-{}-{}",
        page + 1,
        max_dim,
        std::process::id()
    );
    let prefix = parent.join(stem);
    let mut cmd = Command::new("pdftoppm");
    cmd.args([
        "-f",
        &(page + 1).to_string(),
        "-l",
        &(page + 1).to_string(),
        "-scale-to",
        &max_dim.to_string(),
        "-png",
        "-singlefile",
    ])
    .arg(path)
    .arg(&prefix)
    .env("LC_ALL", "C");
    let output = run_command_output(cmd)
        .map_err(|err| format!("Не найден pdftoppm (пакет poppler): {err}"))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(format!("Не удалось отрисовать обложку PDF: {}", err.trim()));
    }
    let produced = prefix.with_extension("png");
    fs::rename(&produced, out).map_err(|err| format!("Не удалось сохранить обложку PDF: {err}"))?;
    Ok(())
}

fn render_to(path: &Path, page: usize, dpi: u32, out: &Path) -> Result<(), String> {
    let parent = out
        .parent()
        .ok_or_else(|| "Неверный путь кэша".to_string())?;
    let stem = format!(".iris-render-{}-{}-{}", page + 1, dpi, std::process::id());
    let prefix = parent.join(stem);
    let mut cmd = Command::new("pdftoppm");
    cmd.args([
        "-f",
        &(page + 1).to_string(),
        "-l",
        &(page + 1).to_string(),
        "-r",
        &dpi.to_string(),
        "-png",
        "-singlefile",
    ])
    .arg(path)
    .arg(&prefix)
    .env("LC_ALL", "C");
    let output = run_command_output(cmd)
        .map_err(|err| format!("Не найден pdftoppm (пакет poppler): {err}"))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "Не удалось отрисовать страницу PDF: {}",
            err.trim()
        ));
    }
    let produced = prefix.with_extension("png");
    if let Ok((width, height)) = image::image_dimensions(&produced)
        && (width > MAX_TEXTURE_DIM || height > MAX_TEXTURE_DIM)
    {
        let _ = fs::remove_file(&produced);
        let mut scaled_cmd = Command::new("pdftoppm");
        scaled_cmd
            .args([
                "-f",
                &(page + 1).to_string(),
                "-l",
                &(page + 1).to_string(),
                "-scale-to",
                &MAX_TEXTURE_DIM.to_string(),
                "-png",
                "-singlefile",
            ])
            .arg(path)
            .arg(&prefix)
            .env("LC_ALL", "C");
        let scaled = run_command_output(scaled_cmd)
            .map_err(|err| format!("Не найден pdftoppm (пакет poppler): {err}"))?;
        if !scaled.status.success() {
            let err = String::from_utf8_lossy(&scaled.stderr);
            return Err(format!(
                "Не удалось отрисовать страницу PDF: {}",
                err.trim()
            ));
        }
    }
    fs::rename(&produced, out)
        .map_err(|err| format!("Не удалось сохранить страницу PDF: {err}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tsv_words_are_normalized_and_grouped() {
        let tsv = concat!(
            "level\tpage_num\tpar_num\tblock_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n",
            "1\t1\t0\t0\t0\t0\t0\t0\t960\t540\t-1\t###PAGE###\n",
            "5\t1\t0\t0\t0\t0\t96\t54\t96\t54\t100\tИрис\n",
            "5\t1\t0\t0\t0\t1\t240\t54\t96\t54\t100\tчиталка\n",
            "5\t1\t1\t0\t0\t0\t96\t216\t480\t108\t100\tВторая\n",
        );
        let words = parse_tsv_words(tsv);
        assert_eq!(words.len(), 3);
        assert_eq!(words[0].text, "Ирис");
        assert!((words[0].rect.x - 0.1).abs() < f32::EPSILON);
        assert!((words[0].rect.y - 0.1).abs() < f32::EPSILON);
        assert_eq!(words[0].line, words[1].line);
        assert_ne!(words[1].line, words[2].line);
        assert_eq!(words[2].paragraph, 1);
    }

    #[test]
    fn outline_xml_parses_nested_chapters_and_entities() {
        let xml = r#"
<pdf2xml>
<page number="1"><text>body</text></page>
<outline>
  <item page="1">Часть I &amp; Введение</item>
  <outline>
    <item page="1">Глава 1 &#x2014; Начало</item>
    <item page="2">Глава 2</item>
    <outline>
      <item page="2">Раздел   2.1</item>
    </outline>
  </outline>
  <item>Раздел без страницы</item>
  <outline>
    <item page="4">Подраздел 4</item>
  </outline>
  <item page="99">За пределами</item>
</outline>
</pdf2xml>
"#;
        let toc = parse_outline_xml(xml, 10);
        assert_eq!(toc.len(), 7);
        assert_eq!(toc[0].title, "Часть I & Введение");
        assert_eq!(toc[0].level, 1);
        assert_eq!(toc[0].section, 0);

        assert_eq!(toc[1].title, "Глава 1 — Начало");
        assert_eq!(toc[1].level, 2);
        assert_eq!(toc[1].section, 0);

        assert_eq!(toc[2].title, "Глава 2");
        assert_eq!(toc[2].level, 2);
        assert_eq!(toc[2].section, 1);

        assert_eq!(toc[3].title, "Раздел 2.1");
        assert_eq!(toc[3].level, 3);
        assert_eq!(toc[3].section, 1);

        assert_eq!(toc[4].title, "Раздел без страницы");
        assert_eq!(toc[4].level, 1);
        assert_eq!(toc[4].section, 3);

        assert_eq!(toc[5].title, "Подраздел 4");
        assert_eq!(toc[5].level, 2);
        assert_eq!(toc[5].section, 3);

        assert_eq!(toc[6].title, "За пределами");
        assert_eq!(toc[6].level, 1);
        assert_eq!(toc[6].section, 9);
    }

    #[test]
    fn outline_xml_without_outline_is_empty() {
        let xml = r#"<pdf2xml><page number="1"><text>Hello</text></page></pdf2xml>"#;
        assert!(parse_outline_xml(xml, 5).is_empty());
    }

    fn poppler_tool_available(bin: &str) -> bool {
        let mut cmd = Command::new(bin);
        cmd.arg("-v");
        !matches!(
            run_command_output(cmd),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound
        )
    }

    #[test]
    fn sample_pdf_extracts_nested_outline() {
        let sample = Path::new("samples/iris-demo.pdf");
        if !sample.exists() {
            return;
        }
        if !poppler_tool_available("pdfinfo") || !poppler_tool_available("pdftohtml") {
            eprintln!("skipping sample_pdf_extracts_nested_outline: poppler tools not installed");
            return;
        }
        let doc = load(sample).expect("sample pdf should load");
        assert!(
            doc.toc.len() >= 5,
            "expected nested outline in sample pdf, got {:?}",
            doc.toc
        );
        assert!(doc.toc.iter().any(|item| item.level >= 2));
        assert!(doc.toc.iter().any(|item| item.level >= 3));
    }

    #[test]
    fn downscale_cover_if_oversized_shrinks_large_png_and_skips_small() {
        let dir = std::env::temp_dir().join(format!(
            "iris-pdf-cover-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let big = dir.join("big.png");
        let img = image::RgbaImage::new(1200, 1600);
        img.save_with_format(&big, image::ImageFormat::Png).unwrap();

        assert!(downscale_cover_if_oversized(&big, COVER_MAX_DIM));
        let (w, h) = image::image_dimensions(&big).unwrap();
        assert!(w <= COVER_MAX_DIM && h <= COVER_MAX_DIM, "got {w}x{h}");
        assert_eq!(h, COVER_MAX_DIM);
        assert_eq!(w, 360);

        // Already bounded: second pass should be a no-op.
        assert!(!downscale_cover_if_oversized(&big, COVER_MAX_DIM));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sample_pdf_cover_stays_within_cover_max_dim() {
        let sample = Path::new("samples/iris-demo.pdf");
        if !sample.exists() {
            return;
        }
        if !poppler_tool_available("pdftoppm") {
            eprintln!(
                "skipping sample_pdf_cover_stays_within_cover_max_dim: pdftoppm not installed"
            );
            return;
        }
        let dir = std::env::temp_dir().join(format!(
            "iris-sample-cover-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let out = dir.join("cover.png");
        render_scaled_to(sample, 0, COVER_MAX_DIM, &out).expect("render cover");
        let (w, h) = image::image_dimensions(&out).expect("cover dimensions");
        assert!(w <= COVER_MAX_DIM && h <= COVER_MAX_DIM, "got {w}x{h}");
        assert!(
            w.max(h) == COVER_MAX_DIM,
            "expected longest edge {COVER_MAX_DIM}, got {w}x{h}"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
