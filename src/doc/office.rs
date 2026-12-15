//! DOCX/PPTX/XLSX ingestion.
//!
//! DOCX/PPTX are converted once by headless LibreOffice into a cached PDF so the
//! reader gets real pagination, styles and word-box selection. XLSX is parsed
//! directly into sheets/cells. The old OOXML flow/text-slide parsers remain as
//! fallbacks when LibreOffice is unavailable or conversion fails.

use super::xml::{self, XmlNode};
use super::{
    Block, BookProbe, Content, Document, FixedDoc, FixedKind, FlowDoc, Section, Sheet, SheetCell,
    SheetDoc, Slide, Span, TocItem, finish_flow, make_search_text_flow, spans_text, start_section,
};
use crate::model::{Format, data_root, stable_id};
use std::collections::HashMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use zip::ZipArchive;

const MAX_SHEET_ROWS: usize = 4000;
const MAX_SHEET_COLS: usize = 80;
const MAX_DOCX_IMAGE_SIDE: u32 = 1600;

pub fn probe(path: &Path) -> BookProbe {
    let Ok(mut archive) = open_zip(path) else {
        return BookProbe::default();
    };
    let (title, author) = xml::core_properties(&mut archive);
    let format = Format::from_path(path);
    let mut pages = None;
    match format {
        Format::Pptx => {
            pages = Some(
                archive
                    .file_names()
                    .filter(|name| name.starts_with("ppt/slides/slide") && name.ends_with(".xml"))
                    .count(),
            );
        }
        Format::Xlsx => {
            if let Ok(Some(workbook)) = xml::read_zip_text(&mut archive, "xl/workbook.xml")
                && let Ok(root) = xml::parse(&workbook)
            {
                pages = Some(root.descendants("sheet").len());
            }
        }
        Format::Docx => {
            if let Ok(Some(app)) = xml::read_zip_text(&mut archive, "docProps/app.xml")
                && let Ok(root) = xml::parse(&app)
            {
                pages = root
                    .descendants("Pages")
                    .first()
                    .and_then(|pages| pages.all_text().trim().parse().ok());
            }
        }
        _ => {}
    }
    BookProbe {
        title: title.filter(|title| !title.trim().is_empty()),
        author: author.filter(|author| !author.trim().is_empty()),
        pages: pages.filter(|pages| *pages > 0),
    }
}

pub fn load_docx(path: &Path) -> Result<Document, String> {
    let mut archive = open_zip(path)?;
    let (core_title, core_author) = xml::core_properties(&mut archive);
    drop(archive);

    let fallback_title = core_title
        .clone()
        .filter(|title| !title.trim().is_empty())
        .unwrap_or_else(|| super::display_title_from_path(path));
    let author = core_author.clone().unwrap_or_default();

    // Try cached/converted LibreOffice PDF before parsing full XML or extracting images.
    if let Some(document) = converted_document(
        path,
        Format::Docx,
        fallback_title,
        author.clone(),
        Vec::new(),
    ) {
        return Ok(document);
    }

    let mut archive = open_zip(path)?;
    let document_xml = xml::read_zip_text(&mut archive, "word/document.xml")?
        .ok_or_else(|| "В файле DOCX нет word/document.xml".to_string())?;
    let styles_xml = xml::read_zip_text(&mut archive, "word/styles.xml")?.unwrap_or_default();
    let rels_xml =
        xml::read_zip_text(&mut archive, "word/_rels/document.xml.rels")?.unwrap_or_default();
    let root = xml::parse(&document_xml)?;
    let styles = parse_docx_styles(&styles_xml);
    let rels = parse_relationships(&rels_xml);
    let media_dir = media_dir(path);
    fs::create_dir_all(&media_dir).map_err(|err| format!("Не удалось создать кэш: {err}"))?;

    let body = root
        .child("body")
        .ok_or_else(|| "Повреждённый DOCX: нет body".to_string())?;
    let mut assembler = FlowAssembler::default();
    let mut ctx = DocxContext {
        archive: &mut archive,
        rels: &rels,
        media_dir: &media_dir,
    };

    for node in &body.children {
        walk_docx_node(node, &styles, &mut assembler, &mut ctx);
    }

    let (mut flow, first_h1, style_title) = assembler.finish();
    super::links::annotate_flow_bare_urls(&mut flow);
    let toc = flow.toc.clone();
    let search_text = make_search_text_flow(&flow);
    let title = core_title
        .or(style_title)
        .or(first_h1)
        .filter(|title| !title.trim().is_empty())
        .unwrap_or_else(|| super::display_title_from_path(path));

    Ok(Document {
        title,
        author,
        format: Format::Docx,
        content: Content::Flow(flow),
        toc,
        search_text,
    })
}

struct DocxContext<'a> {
    archive: &'a mut ZipArchive<File>,
    rels: &'a HashMap<String, String>,
    media_dir: &'a Path,
}

#[derive(Default)]
struct FlowAssembler {
    sections: Vec<Section>,
    current: Section,
    first_h1: Option<String>,
    style_title: Option<String>,
}

impl FlowAssembler {
    fn push_heading(&mut self, level: u8, spans: Vec<Span>) {
        let text = spans_text(&spans).trim().to_string();
        if text.is_empty() {
            return;
        }
        if level <= 6 {
            start_section(
                &mut self.sections,
                &mut self.current,
                Some(text.clone()),
                level,
            );
        }
        self.current.blocks.push(Block::Heading { level, spans });
        if level == 1 && self.first_h1.is_none() {
            self.first_h1 = Some(text);
        }
    }

    fn push_paragraph(&mut self, spans: Vec<Span>) {
        if spans_text(&spans).trim().is_empty() {
            return;
        }
        self.current.blocks.push(Block::Paragraph { spans });
    }

    fn push_quote(&mut self, spans: Vec<Span>) {
        if spans_text(&spans).trim().is_empty() {
            return;
        }
        self.current.blocks.push(Block::Quote { spans });
    }

    fn push_list(&mut self, depth: u8, marker: String, spans: Vec<Span>) {
        if spans_text(&spans).trim().is_empty() {
            return;
        }
        self.current.blocks.push(Block::ListItem {
            depth,
            marker,
            spans,
        });
    }

    fn push_block(&mut self, block: Block) {
        self.current.blocks.push(block);
    }

    fn finish(self) -> (FlowDoc, Option<String>, Option<String>) {
        (
            finish_flow(self.sections, self.current),
            self.first_h1,
            self.style_title,
        )
    }
}

#[derive(Clone, Debug, Default)]
struct StyleMeta {
    name: String,
    heading: Option<u8>,
    list: bool,
    quote: bool,
    title: bool,
}

fn parse_docx_styles(xml_text: &str) -> HashMap<String, StyleMeta> {
    let mut map = HashMap::new();
    let Ok(root) = xml::parse(xml_text) else {
        return map;
    };
    for style in root.descendants("style") {
        let Some(id) = style.attr("styleId") else {
            continue;
        };
        let name = style
            .child("name")
            .and_then(|name| name.attr("val"))
            .unwrap_or(id)
            .to_string();
        let lower = name.to_lowercase();
        let heading = heading_from_name(&lower);
        let list = lower.contains("list") || lower.contains("список");
        let quote = lower.contains("quote") || lower.contains("цитат");
        let title = lower == "title" || lower == "заголовок";
        map.insert(
            id.to_string(),
            StyleMeta {
                name,
                heading,
                list,
                quote,
                title,
            },
        );
    }
    map
}

fn heading_from_name(name: &str) -> Option<u8> {
    let lower = name.to_lowercase();
    if lower.contains("subtitle") || lower.contains("подзаголов") {
        return None;
    }
    let has_heading = lower.contains("heading")
        || lower.contains("заголов")
        || lower == "title"
        || lower == "заголовок";
    if !has_heading {
        return None;
    }
    for ch in lower.chars().rev() {
        if let Some(level) = ch.to_digit(10) {
            if (1..=6).contains(&level) {
                return Some(level as u8);
            }
        }
    }
    if lower.contains("title") || lower == "заголовок" {
        Some(1)
    } else {
        Some(1)
    }
}

fn direct_heading(style_id: &str) -> Option<u8> {
    let lower = style_id.to_lowercase().replace(' ', "");
    if let Some(rest) = lower.strip_prefix("heading") {
        if let Ok(level) = rest.parse::<u8>() {
            if (1..=6).contains(&level) {
                return Some(level);
            }
        }
    }
    if lower == "title" {
        return Some(1);
    }
    None
}

fn walk_docx_node(
    node: &XmlNode,
    styles: &HashMap<String, StyleMeta>,
    assembler: &mut FlowAssembler,
    ctx: &mut DocxContext<'_>,
) {
    match node.name.as_str() {
        "p" => parse_docx_paragraph(node, styles, assembler, ctx),
        "tbl" => {
            if let Some(table) = parse_docx_table(node) {
                assembler.push_block(table);
            }
        }
        "sectPr" | "del" | "moveFrom" => {}
        _ => {
            for child in &node.children {
                walk_docx_node(child, styles, assembler, ctx);
            }
        }
    }
}

fn parse_docx_paragraph(
    paragraph: &XmlNode,
    styles: &HashMap<String, StyleMeta>,
    assembler: &mut FlowAssembler,
    ctx: &mut DocxContext<'_>,
) {
    let ppr = paragraph.child("pPr");
    let style_id = ppr
        .and_then(|ppr| ppr.child("pStyle"))
        .and_then(|style| style.attr("val"))
        .unwrap_or_default()
        .to_string();
    let meta = styles.get(&style_id);
    let style_id_lower = style_id.to_lowercase();
    let style_name_lower = meta
        .map(|meta| meta.name.to_lowercase())
        .unwrap_or_default();
    let is_title_style = meta.is_some_and(|meta| meta.title)
        || matches!(style_id_lower.as_str(), "title" | "subtitle")
        || matches!(style_name_lower.as_str(), "title" | "subtitle");
    let is_author_style = matches!(style_id_lower.as_str(), "author")
        || matches!(style_name_lower.as_str(), "author")
        || style_name_lower.starts_with("author");
    let heading = meta
        .and_then(|meta| meta.heading)
        .or_else(|| direct_heading(&style_id));
    let is_list =
        meta.is_some_and(|meta| meta.list) || ppr.is_some_and(|ppr| ppr.child("numPr").is_some());
    let is_quote = meta.is_some_and(|meta| meta.quote)
        || style_id_lower.contains("quote")
        || style_name_lower.contains("quote")
        || style_name_lower.contains("цитат")
        || style_name_lower.contains("block text")
        || style_name_lower.contains("blocktext")
        || style_name_lower.contains("выдерж");
    let depth = ppr
        .and_then(|ppr| ppr.child("numPr"))
        .and_then(|num| num.child("ilvl"))
        .and_then(|level| level.attr("val"))
        .and_then(|level| level.parse::<u8>().ok())
        .unwrap_or(0)
        .min(6);

    let mut spans = Vec::new();
    let mut images = Vec::new();
    let mut list_marker = false;
    let base = RunStyle::default();
    for child in &paragraph.children {
        if child.name == "pPr" {
            continue;
        }
        collect_docx_runs(child, &base, &mut spans, &mut images, ctx);
        if is_list {
            list_marker = true;
        }
    }

    let text = spans_text(&spans);
    if is_title_style || is_author_style {
        if is_title_style
            && !is_author_style
            && assembler.style_title.is_none()
            && !text.trim().is_empty()
        {
            assembler.style_title = Some(text.trim().to_string());
        }
        return;
    }
    if !text.trim().is_empty() {
        if let Some(level) = heading {
            assembler.push_heading(level, spans);
        } else if is_list || list_marker {
            assembler.push_list(
                depth,
                if is_list {
                    "•".to_string()
                } else {
                    String::new()
                },
                spans,
            );
        } else if is_quote {
            assembler.push_quote(spans);
        } else {
            assembler.push_paragraph(spans);
        }
    }

    for image in images {
        assembler.push_block(image);
    }
}

#[derive(Clone, Default)]
struct RunStyle {
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    link: Option<String>,
}

fn collect_docx_runs(
    node: &XmlNode,
    inherited: &RunStyle,
    spans: &mut Vec<Span>,
    images: &mut Vec<Block>,
    ctx: &mut DocxContext<'_>,
) {
    match node.name.as_str() {
        "r" => {
            let mut style = inherited.clone();
            if let Some(rpr) = node.child("rPr") {
                if let Some(value) = rpr.child("b") {
                    style.bold = property_on(value);
                }
                if let Some(value) = rpr.child("i") {
                    style.italic = property_on(value);
                }
                if let Some(value) = rpr.child("u") {
                    style.underline = value.attr("val") != Some("none");
                }
                if let Some(value) = rpr.child("strike").or_else(|| rpr.child("dstrike")) {
                    style.strike = property_on(value);
                }
            }
            for child in &node.children {
                match child.name.as_str() {
                    "rPr" => {}
                    "t" => push_styled(spans, &child.all_text(), &style),
                    "tab" => push_styled(spans, "\u{00a0}\u{00a0}\u{00a0}\u{00a0}", &style),
                    "br" | "cr" => push_styled(spans, "\n", &style),
                    "noBreakHyphen" => push_styled(spans, "‑", &style),
                    "drawing" | "pict" => collect_docx_images(child, &mut Vec::new(), images, ctx),
                    "object" => collect_docx_images(child, &mut Vec::new(), images, ctx),
                    "instrText" | "delText" | "softHyphen" | "fldChar" => {}
                    _ => {}
                }
            }
        }
        "hyperlink" => {
            let mut style = inherited.clone();
            style.link = node
                .attr("id")
                .and_then(|id| ctx.rels.get(id).cloned())
                .or_else(|| {
                    node.attr("anchor")
                        .filter(|anchor| !anchor.trim().is_empty())
                        .map(|anchor| format!("#{anchor}"))
                });
            for child in &node.children {
                collect_docx_runs(child, &style, spans, images, ctx);
            }
        }
        "smartTag" | "ins" | "moveTo" | "sdt" | "sdtContent" | "fldSimple" | "customXml" => {
            for child in &node.children {
                collect_docx_runs(child, inherited, spans, images, ctx);
            }
        }
        "drawing" | "pict" => collect_docx_images(node, &mut Vec::new(), images, ctx),
        "t" => push_styled(spans, &node.all_text(), inherited),
        "pPr" | "rPr" | "sectPr" | "bookmarkStart" | "bookmarkEnd" => {}
        _ => {
            for child in &node.children {
                collect_docx_runs(child, inherited, spans, images, ctx);
            }
        }
    }
}

fn property_on(node: &XmlNode) -> bool {
    !matches!(node.attr("val"), Some("0") | Some("false") | Some("off"))
}

fn push_styled(spans: &mut Vec<Span>, text: &str, style: &RunStyle) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut()
        && last.bold == style.bold
        && last.italic == style.italic
        && last.underline == style.underline
        && last.strike == style.strike
        && last.link == style.link
        && last.code == false
        && last.syntax == super::SyntaxKind::Plain
    {
        last.text.push_str(text);
    } else {
        spans.push(Span {
            text: text.to_string(),
            bold: style.bold,
            italic: style.italic,
            underline: style.underline,
            strike: style.strike,
            code: false,
            link: style.link.clone(),
            syntax: super::SyntaxKind::Plain,
        });
    }
}

fn collect_docx_images(
    node: &XmlNode,
    _unused: &mut Vec<String>,
    images: &mut Vec<Block>,
    ctx: &mut DocxContext<'_>,
) {
    if node.name == "blip" {
        if let Some(id) = node.attr("embed").or_else(|| node.attr("link")) {
            if let Some(target) = ctx.rels.get(id) {
                if let Some(block) = extract_docx_image(target, ctx) {
                    images.push(block);
                }
            }
        }
    }
    for child in &node.children {
        collect_docx_images(child, _unused, images, ctx);
    }
}

fn write_docx_image(out: &Path, bytes: &[u8]) -> Option<()> {
    let format = image::ImageFormat::from_path(out).ok();
    let supports_resize = matches!(
        format,
        Some(image::ImageFormat::Png | image::ImageFormat::Jpeg)
    );
    if supports_resize
        && let Ok(reader) =
            image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()
        && let Ok((w, h)) = reader.into_dimensions()
        && (w > MAX_DOCX_IMAGE_SIDE || h > MAX_DOCX_IMAGE_SIDE)
        && let Ok(reader) =
            image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()
        && let Ok(decoded) = reader.decode()
    {
        let resized = decoded.resize(
            MAX_DOCX_IMAGE_SIDE,
            MAX_DOCX_IMAGE_SIDE,
            image::imageops::FilterType::Triangle,
        );
        let saved = match format {
            Some(image::ImageFormat::Jpeg) => resized
                .to_rgb8()
                .save_with_format(out, image::ImageFormat::Jpeg),
            Some(image::ImageFormat::Png) => resized.save_with_format(out, image::ImageFormat::Png),
            _ => unreachable!(),
        };
        if saved.is_ok() {
            return Some(());
        }
    }
    fs::write(out, bytes).ok()
}

fn extract_docx_image(target: &str, ctx: &mut DocxContext<'_>) -> Option<Block> {
    let target = target.trim_start_matches('/');
    let entry = if let Some(rest) = target.strip_prefix("word/") {
        format!("word/{rest}")
    } else if target.starts_with("media/") {
        format!("word/{target}")
    } else if target.starts_with("../") {
        target.trim_start_matches("../").to_string()
    } else {
        target.to_string()
    };
    let bytes = xml::read_zip_bytes(ctx.archive, &entry).ok().flatten()?;
    let file_name = Path::new(&entry).file_name()?.to_string_lossy().to_string();
    let out = ctx.media_dir.join(&file_name);
    write_docx_image(&out, &bytes)?;
    let (width, height) = image::image_dimensions(&out)
        .map(|(w, h)| (Some(w), Some(h)))
        .unwrap_or((None, None));
    let caption = None;
    Some(Block::Image {
        path: out,
        caption,
        width,
        height,
    })
}

fn parse_docx_table(table: &XmlNode) -> Option<Block> {
    let mut rows = Vec::new();
    for row in table.children_named("tr") {
        let mut cells = Vec::new();
        for cell in row.children_named("tc") {
            let mut paragraphs = Vec::new();
            collect_table_paragraphs(cell, &mut paragraphs);
            let text = paragraphs
                .into_iter()
                .map(|text| text.trim().to_string())
                .filter(|text| !text.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            cells.push(text);
        }
        if !cells.is_empty() {
            rows.push(cells);
        }
    }
    if rows.is_empty() {
        return None;
    }
    let header = rows.remove(0);
    Some(Block::Table { header, rows })
}

fn collect_table_paragraphs(node: &XmlNode, out: &mut Vec<String>) {
    if node.name == "p" {
        let text = node
            .descendants("t")
            .into_iter()
            .map(XmlNode::all_text)
            .collect::<Vec<_>>()
            .join("");
        if !text.trim().is_empty() {
            out.push(text);
        }
        return;
    }
    for child in &node.children {
        collect_table_paragraphs(child, out);
    }
}

fn parse_relationships(xml_text: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Ok(root) = xml::parse(xml_text) else {
        return map;
    };
    for rel in root.descendants("Relationship") {
        let id = rel
            .attr("Id")
            .or_else(|| rel.attr("id"))
            .unwrap_or_default();
        let target = rel.attr("Target").unwrap_or_default();
        if !id.is_empty() && !target.is_empty() {
            map.insert(id.to_string(), target.to_string());
        }
    }
    map
}

fn media_dir(path: &Path) -> PathBuf {
    data_root()
        .join("cache/media")
        .join(format!("{:016x}", stable_id(path)))
}

/// Cache path for the PDF representation of a DOCX/PPTX file.
///
/// The source modification time and size are embedded in the name, so a changed
/// document can never reuse a stale conversion.
pub fn office_pdf_cache_path(source: &Path) -> PathBuf {
    let metadata = fs::metadata(source).ok();
    let modified = metadata
        .as_ref()
        .and_then(|metadata| metadata.modified().ok())
        .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let size = metadata.map(|metadata| metadata.len()).unwrap_or(0);
    data_root().join("cache/office").join(format!(
        "{:016x}-{modified:x}-{size:x}.pdf",
        stable_id(source)
    ))
}

/// Converts DOCX/PPTX through headless LibreOffice and returns a cached PDF.
///
/// This function is intended to run on a background executor. It isolates the
/// LibreOffice profile per invocation, enforces a 90-second timeout and relies
/// on the cache path to invalidate conversions when the source changes.
fn soffice_program() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        for env_key in ["ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(base) = std::env::var_os(env_key) {
                let candidate = PathBuf::from(base)
                    .join("LibreOffice")
                    .join("program")
                    .join("soffice.exe");
                if candidate.is_file() {
                    return candidate;
                }
            }
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let candidate = PathBuf::from(local)
                .join("Programs")
                .join("LibreOffice")
                .join("program")
                .join("soffice.exe");
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    PathBuf::from("soffice")
}

fn profile_file_uri(profile: &Path) -> String {
    let raw = profile.to_string_lossy().replace('\\', "/");
    if raw.starts_with('/') {
        format!("file://{raw}")
    } else {
        format!("file:///{raw}")
    }
}

pub fn ensure_office_pdf(source: &Path) -> Result<PathBuf, String> {
    let output = office_pdf_cache_path(source);
    if output.exists() {
        return Ok(output);
    }
    if let Some(parent) = output.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("Не удалось создать кэш Office: {err}"))?;
    }

    let work = data_root().join("cache/office").join(format!(
        "tmp-{}-{}",
        std::process::id(),
        stable_id(source)
    ));
    let profile = work.join("profile");
    let out_dir = work.join("out");
    fs::create_dir_all(&profile).map_err(|err| format!("Не удалось создать профиль: {err}"))?;
    fs::create_dir_all(&out_dir).map_err(|err| format!("Не удалось создать каталог: {err}"))?;
    let profile_uri = format!("-env:UserInstallation={}", profile_file_uri(&profile));

    let mut cmd = Command::new(soffice_program());
    super::pdf::configure_background_command(&mut cmd);
    let mut child = cmd
        .arg("--headless")
        .arg("--norestore")
        .arg(profile_uri)
        .arg("--convert-to")
        .arg("pdf")
        .arg("--outdir")
        .arg(&out_dir)
        .arg(source)
        .spawn()
        .map_err(|err| format!("Не найден LibreOffice (soffice): {err}"))?;

    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < Duration::from_secs(90) => {
                std::thread::sleep(Duration::from_millis(100));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = fs::remove_dir_all(&work);
                return Err("LibreOffice не завершил конвертацию за 90 секунд".to_string());
            }
            Err(err) => {
                let _ = fs::remove_dir_all(&work);
                return Err(format!("Ошибка ожидания LibreOffice: {err}"));
            }
        }
    };

    if !status.success() {
        let _ = fs::remove_dir_all(&work);
        return Err("LibreOffice не смог преобразовать документ в PDF".to_string());
    }

    let produced = fs::read_dir(&out_dir)
        .ok()
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| path.extension().is_some_and(|ext| ext == "pdf"));
    let Some(produced) = produced else {
        let _ = fs::remove_dir_all(&work);
        return Err("LibreOffice не создал PDF".to_string());
    };

    if let Err(err) = fs::rename(&produced, &output) {
        if !output.exists() {
            let _ = fs::remove_dir_all(&work);
            return Err(format!("Не удалось сохранить PDF Office: {err}"));
        }
    }
    let _ = fs::remove_dir_all(&work);
    Ok(output)
}

fn converted_document(
    source: &Path,
    format: Format,
    title: String,
    author: String,
    toc: Vec<TocItem>,
) -> Option<Document> {
    let pdf_path = ensure_office_pdf(source).ok()?;
    let pdf = super::pdf::load(&pdf_path).ok()?;
    let Document {
        content,
        toc: pdf_toc,
        search_text,
        ..
    } = pdf;
    let crate::doc::Content::Fixed(mut fixed) = content else {
        return None;
    };
    fixed.source = Some(pdf_path);
    let toc = if !pdf_toc.is_empty() { pdf_toc } else { toc };
    Some(Document {
        title,
        author,
        format,
        content: crate::doc::Content::Fixed(fixed),
        toc,
        search_text,
    })
}

fn open_zip(path: &Path) -> Result<ZipArchive<File>, String> {
    let file = File::open(path).map_err(|err| format!("Не удалось открыть файл: {err}"))?;
    ZipArchive::new(file).map_err(|err| {
        format!("Файл не похож на современный Office-документ: {err}. Пересохраните его в формате DOCX/PPTX/XLSX.")
    })
}

pub fn load_pptx(path: &Path) -> Result<Document, String> {
    let mut archive = open_zip(path)?;
    let (core_title, core_author) = xml::core_properties(&mut archive);
    let mut slide_names: Vec<String> = archive
        .file_names()
        .filter(|name| name.starts_with("ppt/slides/slide") && name.ends_with(".xml"))
        .map(ToString::to_string)
        .collect();
    slide_names.sort_by_key(|name| slide_number(name));
    if slide_names.is_empty() {
        return Err("В презентации не найдено слайдов".to_string());
    }

    let mut slides = Vec::new();
    let mut search_text = Vec::new();
    for (index, name) in slide_names.iter().enumerate() {
        let xml_text = xml::read_zip_text(&mut archive, name)?.unwrap_or_default();
        let mut shape_title: Option<String> = None;
        let mut shape_subtitle: Option<String> = None;
        let mut shape_lines: Vec<String> = Vec::new();
        let mut all_paragraphs: Vec<String> = Vec::new();
        let mut saw_shape_text = false;
        if let Ok(root) = xml::parse(&xml_text) {
            for p in root.descendants("p") {
                let text = p
                    .descendants("t")
                    .into_iter()
                    .map(XmlNode::all_text)
                    .collect::<Vec<_>>()
                    .join("");
                let text = text.trim();
                if !text.is_empty() {
                    all_paragraphs.push(text.to_string());
                }
            }
            for shape in root.descendants("sp") {
                let placeholder = shape
                    .descendants("ph")
                    .first()
                    .and_then(|ph| ph.attr("type"))
                    .unwrap_or_default()
                    .to_string();
                if matches!(placeholder.as_str(), "sldNum" | "ftr" | "dt" | "hdr") {
                    continue;
                }
                let mut paragraphs = Vec::new();
                for p in shape.descendants("p") {
                    let text = p
                        .descendants("t")
                        .into_iter()
                        .map(XmlNode::all_text)
                        .collect::<Vec<_>>()
                        .join("");
                    let text = text.trim();
                    if !text.is_empty() {
                        paragraphs.push(text.to_string());
                    }
                }
                if paragraphs.is_empty() {
                    continue;
                }
                saw_shape_text = true;
                match placeholder.as_str() {
                    "title" | "ctrTitle" => {
                        let text = paragraphs.join(" ");
                        if shape_title.is_none() {
                            shape_title = Some(text);
                        }
                    }
                    "subTitle" => {
                        let text = paragraphs.join(" ");
                        if shape_subtitle.is_none() {
                            shape_subtitle = Some(text);
                        }
                    }
                    _ => shape_lines.extend(paragraphs),
                }
            }
        }
        if !saw_shape_text {
            shape_title = all_paragraphs.first().cloned();
            shape_lines = all_paragraphs.into_iter().skip(1).collect();
        }
        let title = shape_title
            .unwrap_or_else(|| format!("{} {}", crate::i18n::tr("Слайд", "Slide"), index + 1));
        let subtitle = shape_subtitle.filter(|subtitle| !subtitle.trim().is_empty());
        let lines = shape_lines;
        let mut text = title.clone();
        if let Some(subtitle) = &subtitle {
            text.push('\n');
            text.push_str(subtitle);
        }
        if !lines.is_empty() {
            text.push('\n');
            text.push_str(&lines.join("\n"));
        }
        search_text.push(text);
        slides.push(Slide {
            title,
            subtitle,
            lines,
        });
    }

    let page_count = slides.len();
    let toc: Vec<TocItem> = slides
        .iter()
        .enumerate()
        .map(|(index, slide)| TocItem {
            title: slide.title.clone(),
            level: 1,
            section: index,
        })
        .collect();
    let title = core_title
        .or_else(|| slides.first().map(|slide| slide.title.clone()))
        .unwrap_or_else(|| super::display_title_from_path(path));
    let author = core_author.unwrap_or_default();

    if let Some(document) = converted_document(
        path,
        Format::Pptx,
        title.clone(),
        author.clone(),
        toc.clone(),
    ) {
        return Ok(document);
    }

    Ok(Document {
        title,
        author,
        format: Format::Pptx,
        content: Content::Fixed(FixedDoc {
            kind: FixedKind::Slides,
            page_count,
            aspect: 16.0 / 9.0,
            slides,
            source: None,
            pdf_session: None,
        }),
        toc,
        search_text,
    })
}

fn slide_number(name: &str) -> u64 {
    name.trim_end_matches(".xml")
        .rsplit('/')
        .next()
        .and_then(|name| name.strip_prefix("slide"))
        .and_then(|number| number.parse().ok())
        .unwrap_or(0)
}

pub fn load_xlsx(path: &Path) -> Result<Document, String> {
    let mut archive = open_zip(path)?;
    let (core_title, core_author) = xml::core_properties(&mut archive);
    let workbook_xml = xml::read_zip_text(&mut archive, "xl/workbook.xml")?
        .ok_or_else(|| "В файле XLSX нет xl/workbook.xml".to_string())?;
    let rels_xml =
        xml::read_zip_text(&mut archive, "xl/_rels/workbook.xml.rels")?.unwrap_or_default();
    let workbook = xml::parse(&workbook_xml)?;
    let rels = parse_relationships(&rels_xml);
    let shared = match xml::read_zip_text(&mut archive, "xl/sharedStrings.xml")? {
        Some(shared) => parse_shared_strings(&shared),
        None => Vec::new(),
    };

    let mut sheet_refs = Vec::new();
    for sheet in workbook.descendants("sheet") {
        let name = sheet.attr("name").unwrap_or("Лист").to_string();
        let rel_id = sheet.attr("id").unwrap_or_default();
        if let Some(target) = rels.get(rel_id) {
            sheet_refs.push((name, target.clone()));
        }
    }
    if sheet_refs.is_empty() {
        return Err("В книге не найдено листов".to_string());
    }

    let mut sheets = Vec::new();
    for (name, target) in sheet_refs.into_iter().take(50) {
        let entry = if target.starts_with('/') {
            target.trim_start_matches('/').to_string()
        } else if target.starts_with("xl/") {
            target
        } else {
            format!("xl/{}", target.trim_start_matches('/'))
        };
        let Some(xml_text) = xml::read_zip_text(&mut archive, &entry)? else {
            continue;
        };
        let rels_entry = entry
            .rsplit_once('/')
            .map(|(dir, file)| format!("{dir}/_rels/{file}.rels"))
            .unwrap_or_default();
        let sheet_rels = match xml::read_zip_text(&mut archive, &rels_entry)? {
            Some(rels) => parse_relationships(&rels),
            None => HashMap::new(),
        };
        if let Some(sheet) = parse_sheet(&name, &xml_text, &shared, &sheet_rels) {
            sheets.push(sheet);
        }
    }
    if sheets.is_empty() {
        return Err("Не удалось прочитать ни один лист".to_string());
    }

    let toc = sheets
        .iter()
        .enumerate()
        .map(|(index, sheet)| TocItem {
            title: sheet.name.clone(),
            level: 1,
            section: index,
        })
        .collect();
    let search_text = sheets
        .iter()
        .map(|sheet| {
            sheet
                .rows
                .iter()
                .map(|row| {
                    row.iter()
                        .map(|cell| cell.text.as_str())
                        .collect::<Vec<_>>()
                        .join("\t")
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .collect();
    let title = core_title.unwrap_or_else(|| super::display_title_from_path(path));
    let author = core_author.unwrap_or_default();

    Ok(Document {
        title,
        author,
        format: Format::Xlsx,
        content: Content::Sheets(SheetDoc { sheets }),
        toc,
        search_text,
    })
}

fn parse_shared_strings(xml_text: &str) -> Vec<String> {
    let Ok(root) = xml::parse(xml_text) else {
        return Vec::new();
    };
    root.descendants("si")
        .into_iter()
        .map(|si| si.all_text())
        .collect()
}

fn parse_sheet(
    name: &str,
    xml_text: &str,
    shared: &[String],
    sheet_rels: &HashMap<String, String>,
) -> Option<Sheet> {
    let root = xml::parse(xml_text).ok()?;
    let sheet_data = root.child("sheetData")?;
    let mut rows: Vec<Vec<SheetCell>> = Vec::new();
    let mut max_cols = 0usize;

    for row in sheet_data.children_named("row") {
        if rows.len() >= MAX_SHEET_ROWS {
            break;
        }
        let row_index = row
            .attr("r")
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(rows.len() + 1);
        while rows.len() + 1 < row_index && rows.len() < MAX_SHEET_ROWS {
            rows.push(Vec::new());
        }
        let mut cells_in_row: Vec<(usize, SheetCell)> = Vec::new();
        for cell in row.children_named("c") {
            let reference = cell.attr("r").unwrap_or_default();
            let col = column_index(reference).unwrap_or(cells_in_row.len());
            if col >= MAX_SHEET_COLS {
                continue;
            }
            let cell_type = cell.attr("t").unwrap_or_default();
            let value = if cell_type == "inlineStr" {
                cell.child("is").map(XmlNode::all_text).unwrap_or_default()
            } else {
                cell.child("v").map(XmlNode::all_text).unwrap_or_default()
            };
            let (text, numeric) = match cell_type {
                "s" => {
                    let index = value.trim().parse::<usize>().ok();
                    (
                        index
                            .and_then(|index| shared.get(index).cloned())
                            .unwrap_or_default(),
                        false,
                    )
                }
                "b" => (
                    if value.trim() == "1" { "TRUE" } else { "FALSE" }.to_string(),
                    false,
                ),
                "str" | "e" | "inlineStr" => (value, false),
                _ => {
                    let trimmed = value.trim();
                    if trimmed.is_empty() {
                        (String::new(), false)
                    } else {
                        let numeric = trimmed.parse::<f64>().is_ok();
                        let text = if let Ok(number) = trimmed.parse::<f64>() {
                            if number.fract() == 0.0 && number.abs() < 1e15 {
                                format!("{}", number as i64)
                            } else {
                                trimmed.to_string()
                            }
                        } else {
                            trimmed.to_string()
                        };
                        (text, numeric)
                    }
                }
            };
            max_cols = max_cols.max(col + 1);
            cells_in_row.push((
                col,
                SheetCell {
                    text,
                    numeric,
                    link: None,
                },
            ));
        }
        let mut cells = vec![SheetCell::default(); max_cols];
        for (col, cell) in cells_in_row {
            if col >= cells.len() {
                cells.resize(col + 1, SheetCell::default());
                max_cols = cells.len();
            }
            cells[col] = cell;
        }
        rows.push(cells);
    }

    for link in root.descendants("hyperlink") {
        let reference = link.attr("ref").unwrap_or_default().replace('$', "");
        let Some(col) = column_index(&reference) else {
            continue;
        };
        let row_digits: String = reference
            .chars()
            .skip_while(|ch| ch.is_ascii_alphabetic())
            .take_while(|ch| ch.is_ascii_digit())
            .collect();
        let Some(row_idx) = row_digits
            .parse::<usize>()
            .ok()
            .and_then(|row| row.checked_sub(1))
        else {
            continue;
        };
        let target = link
            .attr("location")
            .filter(|location| !location.trim().is_empty())
            .map(|location| format!("#{location}"))
            .or_else(|| link.attr("id").and_then(|id| sheet_rels.get(id).cloned()));
        let Some(target) = target.filter(|target| !target.trim().is_empty()) else {
            continue;
        };
        if let Some(cell) = rows.get_mut(row_idx).and_then(|row| row.get_mut(col)) {
            cell.link = Some(target);
        }
    }

    if rows.is_empty() {
        rows.push(Vec::new());
    }
    Some(Sheet {
        name: name.to_string(),
        rows,
    })
}

fn column_index(reference: &str) -> Option<usize> {
    let mut value = 0usize;
    let mut saw_letter = false;
    for ch in reference.chars() {
        if ch.is_ascii_alphabetic() {
            saw_letter = true;
            value = value.checked_mul(26)? + (ch.to_ascii_uppercase() as usize - 'A' as usize + 1);
        } else {
            break;
        }
    }
    saw_letter.then_some(value.saturating_sub(1))
}

#[allow(dead_code)]
fn column_name(mut index: usize) -> String {
    index += 1;
    let mut name = String::new();
    while index > 0 {
        let rem = (index - 1) % 26;
        name.insert(0, (b'A' + rem as u8) as char);
        index = (index - 1) / 26;
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_docx_image_downscales_oversized_png_and_preserves_small_png() {
        let tmp = std::env::temp_dir().join(format!("iris-docx-img-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let big = image::RgbaImage::new(2400, 1200);
        let mut big_bytes = Vec::new();
        image::DynamicImage::ImageRgba8(big)
            .write_to(
                &mut std::io::Cursor::new(&mut big_bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        let big_out = tmp.join("big.png");
        write_docx_image(&big_out, &big_bytes).unwrap();
        let (bw, bh) = image::image_dimensions(&big_out).unwrap();
        assert_eq!((bw, bh), (1600, 800));

        let small = image::RgbaImage::new(400, 300);
        let mut small_bytes = Vec::new();
        image::DynamicImage::ImageRgba8(small)
            .write_to(
                &mut std::io::Cursor::new(&mut small_bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        let small_out = tmp.join("small.png");
        write_docx_image(&small_out, &small_bytes).unwrap();
        assert_eq!(fs::read(&small_out).unwrap(), small_bytes);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn xlsx_parses_external_and_internal_hyperlinks() {
        use std::io::Write;
        let tmp = std::env::temp_dir().join(format!(
            "iris-xlsx-link-test-{}-{}.xlsx",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let file = File::create(&tmp).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        writer.start_file("xl/workbook.xml", options).unwrap();
        write!(
            writer,
            r#"<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets></workbook>"#
        )
        .unwrap();
        writer
            .start_file("xl/_rels/workbook.xml.rels", options)
            .unwrap();
        write!(
            writer,
            r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#
        )
        .unwrap();
        writer
            .start_file("xl/worksheets/sheet1.xml", options)
            .unwrap();
        write!(
            writer,
            r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>External</t></is></c><c r="B1" t="inlineStr"><is><t>Internal</t></is></c></row></sheetData><hyperlinks><hyperlink ref="A1" r:id="rId1"/><hyperlink ref="B1" location="Sheet1!A1"/></hyperlinks></worksheet>"#
        )
        .unwrap();
        writer
            .start_file("xl/worksheets/_rels/sheet1.xml.rels", options)
            .unwrap();
        write!(
            writer,
            r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.com" TargetMode="External"/></Relationships>"#
        )
        .unwrap();
        writer.finish().unwrap();

        let doc = load_xlsx(&tmp).expect("xlsx should load");
        let _ = fs::remove_file(&tmp);
        let Content::Sheets(sheets) = doc.content else {
            panic!("expected sheets");
        };
        let row = &sheets.sheets[0].rows[0];
        assert_eq!(row[0].link.as_deref(), Some("https://example.com"));
        assert_eq!(row[1].link.as_deref(), Some("#Sheet1!A1"));
    }

    #[test]
    fn profile_file_uri_handles_unix_and_windows_paths() {
        assert_eq!(
            profile_file_uri(Path::new("/tmp/iris/profile")),
            "file:///tmp/iris/profile"
        );
        assert_eq!(
            profile_file_uri(Path::new(r"C:\Users\Alice\profile")),
            "file:///C:/Users/Alice/profile"
        );
    }
}
