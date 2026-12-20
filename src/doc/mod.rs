//! Format-neutral document model shared by every parser and reader view.
//!
//! A document is either reflowable `Flow`, paginated `Fixed`, or a spreadsheet
//! `Sheets`. Fixed documents may point at a cached PDF (`FixedDoc::source`),
//! which is how DOCX/PPTX reuse the PDF page renderer and word-box selection.

pub mod djvu;
pub mod links;
pub mod markdown;
pub mod office;
pub mod pdf;
pub mod pdfium;
pub mod plain;
pub mod syntax;
pub mod text;
pub mod xml;

use crate::model::Format;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) fn temp_suffix() -> String {
    format!(
        "{}-{}",
        std::process::id(),
        TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FixedKind {
    Pdf,
    Djvu,
    Slides,
}

#[derive(Clone, Debug)]
pub struct Document {
    pub title: String,
    pub author: String,
    pub format: Format,
    pub content: Content,
    pub toc: Vec<TocItem>,
    pub search_text: Vec<String>,
}

#[derive(Clone, Debug)]
pub enum Content {
    Flow(FlowDoc),
    Fixed(FixedDoc),
    Sheets(SheetDoc),
}

#[derive(Clone, Debug, Default)]
pub struct FlowDoc {
    pub sections: Vec<Section>,
    pub toc: Vec<TocItem>,
}

#[derive(Clone, Debug, Default)]
pub struct Section {
    pub title: Option<String>,
    pub level: u8,
    pub blocks: Vec<Block>,
}

impl Section {
    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    pub fn push_plain_text(&self, out: &mut String) {
        for block in &self.blocks {
            match block {
                Block::Heading { spans, .. }
                | Block::Paragraph { spans, .. }
                | Block::Quote { spans }
                | Block::ListItem { spans, .. } => {
                    push_spans_text(out, spans);
                    out.push('\n');
                }
                Block::Code { text, .. } => {
                    out.push_str(text);
                    out.push('\n');
                }
                Block::Table { header, rows } => {
                    for cell in header {
                        out.push_str(cell);
                        out.push('\t');
                    }
                    out.push('\n');
                    for row in rows {
                        for cell in row {
                            out.push_str(cell);
                            out.push('\t');
                        }
                        out.push('\n');
                    }
                }
                Block::Image { caption, .. } => {
                    if let Some(caption) = caption {
                        out.push_str(caption);
                        out.push('\n');
                    }
                }
                Block::Rule => {}
            }
        }
    }
}

#[derive(Clone, Debug)]
pub enum Block {
    Heading {
        level: u8,
        spans: Vec<Span>,
    },
    Paragraph {
        spans: Vec<Span>,
    },
    Quote {
        spans: Vec<Span>,
    },
    ListItem {
        depth: u8,
        marker: String,
        spans: Vec<Span>,
    },
    Code {
        lang: Option<String>,
        text: String,
        spans: Vec<Span>,
    },
    Table {
        header: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    Image {
        path: PathBuf,
        caption: Option<String>,
        width: Option<u32>,
        height: Option<u32>,
    },
    Rule,
}

#[derive(Clone, Debug, Default)]
pub struct Span {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    pub underline: bool,
    pub strike: bool,
    pub link: Option<String>,
    pub syntax: SyntaxKind,
}

impl Span {
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }

    pub fn push_to(&self, out: &mut String) {
        out.push_str(&self.text);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SyntaxKind {
    #[default]
    Plain,
    Comment,
    Keyword,
    String,
    Number,
    Function,
    Type,
    Macro,
    Attribute,
    Punctuation,
}

#[derive(Clone, Debug, Default)]
pub struct TocItem {
    pub title: String,
    pub level: u8,
    pub section: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PageRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum LinkTarget {
    Url(String),
    Page(usize),
}

#[derive(Clone, Debug, PartialEq)]
pub struct PageLink {
    pub rect: PageRect,
    pub target: LinkTarget,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PageWord {
    pub text: String,
    pub rect: PageRect,
    pub line: u32,
    pub paragraph: u32,
}

pub use pdfium::PageMetrics;

#[derive(Clone, Debug)]
pub struct FixedDoc {
    pub kind: FixedKind,
    pub page_count: usize,
    pub aspect: f32,
    pub page_metrics: Vec<PageMetrics>,
    pub slides: Vec<Slide>,
    /// PDF backing this fixed document. `None` means the book's original path.
    pub source: Option<PathBuf>,
    /// Open memory-mapped PDFium session for zero-copy in-memory rendering.
    pub pdf_session: Option<std::sync::Arc<pdfium::PdfSession>>,
}

impl FixedDoc {
    #[allow(dead_code)]
    pub fn page_aspect(&self, page: usize) -> f32 {
        self.page_metrics
            .get(page)
            .map(|m| m.aspect())
            .unwrap_or(self.aspect)
            .max(0.1)
    }
}

/// Extracts selectable word boxes for one fixed-document page.
pub fn load_page_words(
    book_path: &Path,
    fixed: &FixedDoc,
    page: usize,
) -> Result<Vec<PageWord>, String> {
    match fixed.kind {
        FixedKind::Pdf => {
            let path = fixed.source.as_deref().unwrap_or(book_path);
            pdf::page_words_with_session(path, fixed.pdf_session.as_ref(), page)
        }
        FixedKind::Djvu => djvu::page_words(book_path, page, 1600),
        FixedKind::Slides => Ok(Vec::new()),
    }
}

/// Extracts clickable link regions for one fixed-document page.
pub fn load_page_links(
    book_path: &Path,
    fixed: &FixedDoc,
    page: usize,
) -> Result<Vec<PageLink>, String> {
    match fixed.kind {
        FixedKind::Pdf => {
            let path = fixed.source.as_deref().unwrap_or(book_path);
            pdf::page_links_with_session(path, fixed.pdf_session.as_ref(), page)
        }
        FixedKind::Djvu => djvu::page_links(book_path, page),
        FixedKind::Slides => Ok(Vec::new()),
    }
}

#[derive(Clone, Debug, Default)]
pub struct Slide {
    pub title: String,
    pub subtitle: Option<String>,
    pub lines: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct SheetDoc {
    pub sheets: Vec<Sheet>,
}

#[derive(Clone, Debug, Default)]
pub struct Sheet {
    pub name: String,
    pub rows: Vec<Vec<SheetCell>>,
}

#[derive(Clone, Debug, Default)]
pub struct SheetCell {
    pub text: String,
    pub numeric: bool,
    pub link: Option<String>,
}

pub fn push_spans_text(out: &mut String, spans: &[Span]) {
    for span in spans {
        span.push_to(out);
    }
}

pub fn spans_text(spans: &[Span]) -> String {
    let mut out = String::new();
    push_spans_text(&mut out, spans);
    out
}

pub fn spans_have_text(spans: &[Span]) -> bool {
    spans
        .iter()
        .any(|span| span.text.chars().any(|ch| !ch.is_whitespace()))
}

#[derive(Clone, Debug, Default)]
pub struct BookProbe {
    pub title: Option<String>,
    pub author: Option<String>,
    pub pages: Option<usize>,
}

pub fn probe_book(path: &Path) -> BookProbe {
    match Format::from_path(path) {
        Format::Pdf => match pdf::probe(path) {
            Ok(probe) => BookProbe {
                title: probe.title,
                author: probe.author,
                pages: Some(probe.pages),
            },
            Err(_) => BookProbe::default(),
        },
        Format::Djvu => match djvu::probe(path) {
            Ok(probe) => BookProbe {
                title: probe.title,
                author: probe.author,
                pages: Some(probe.pages),
            },
            Err(_) => BookProbe::default(),
        },
        Format::Markdown => markdown::probe(path),
        Format::Docx | Format::Pptx | Format::Xlsx => office::probe(path),
        Format::Txt | Format::Source | Format::Unknown => {
            plain::probe(path, Format::from_path(path))
        }
    }
}

pub fn parse_document(path: &Path) -> Result<Document, String> {
    let format = Format::from_path(path);
    match format {
        Format::Pdf => pdf::load(path),
        Format::Djvu => djvu::load(path),
        Format::Docx => office::load_docx(path),
        Format::Pptx => office::load_pptx(path),
        Format::Xlsx => office::load_xlsx(path),
        Format::Markdown => markdown::load(path),
        Format::Txt | Format::Source | Format::Unknown => {
            let text = text::read_text_file(path)?;
            plain::load(path, &text, format)
        }
    }
}

pub fn display_title_from_path(path: &Path) -> String {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .map(|stem| {
            let cleaned = stem.replace(['_', '-'], " ");
            let cleaned = cleaned.trim();
            if cleaned.is_empty() {
                stem.to_string()
            } else {
                let mut chars = cleaned.chars();
                match chars.next() {
                    Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                    None => cleaned.to_string(),
                }
            }
        })
        .unwrap_or_else(|| "Без названия".to_string())
}

pub fn start_section(
    sections: &mut Vec<Section>,
    current: &mut Section,
    title: Option<String>,
    level: u8,
) {
    if !current.is_empty() {
        sections.push(std::mem::take(current));
    }
    current.title = title;
    current.level = level;
}

pub fn finish_flow(mut sections: Vec<Section>, current: Section) -> FlowDoc {
    if !current.is_empty() {
        sections.push(current);
    }
    if sections.is_empty() {
        sections.push(Section {
            title: None,
            level: 0,
            blocks: vec![Block::Paragraph {
                spans: vec![Span::text("Документ пуст.")],
            }],
        });
    }
    let toc = sections
        .iter()
        .enumerate()
        .filter_map(|(section, item)| {
            let title = item.title.as_ref()?;
            if item.level <= 6 {
                Some(TocItem {
                    title: title.clone(),
                    level: item.level.max(1),
                    section,
                })
            } else {
                None
            }
        })
        .collect();
    FlowDoc { sections, toc }
}
