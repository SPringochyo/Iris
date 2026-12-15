//! Markdown parser producing the shared flow-document blocks, inline spans,
//! tables, images, code highlighting and heading-based TOC.

use super::{
    Block, BookProbe, Content, Document, Section, Span, finish_flow, make_search_text_flow,
    spans_text, start_section, syntax,
};
use crate::model::Format;
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use std::path::{Path, PathBuf};

pub fn load(path: &Path) -> Result<Document, String> {
    let raw = super::text::read_text_file(path)?;
    let (meta, body) = split_frontmatter(&raw);
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_HEADING_ATTRIBUTES;
    let parser = Parser::new_ext(&body, options);
    let mut builder = Builder::new(path);
    for event in parser {
        builder.event(event);
    }
    builder.finish(path, meta)
}

pub fn probe(path: &Path) -> BookProbe {
    let Ok(raw) = super::text::read_text_file(path) else {
        return BookProbe::default();
    };
    let (meta, body) = split_frontmatter(&raw);
    let title = meta.title.or_else(|| {
        body.lines().find_map(|line| {
            line.trim()
                .strip_prefix("# ")
                .map(str::trim)
                .filter(|title| !title.is_empty())
                .map(ToString::to_string)
        })
    });
    BookProbe {
        title,
        author: meta.author,
        pages: None,
    }
}

struct FrontMatter {
    title: Option<String>,
    author: Option<String>,
}

fn split_frontmatter(input: &str) -> (FrontMatter, String) {
    let mut meta = FrontMatter {
        title: None,
        author: None,
    };
    let normalized = input.strip_prefix('\u{feff}').unwrap_or(input);
    if !normalized.starts_with("---\n") && !normalized.starts_with("---\r\n") {
        return (meta, normalized.to_string());
    }
    let mut lines = normalized.lines();
    let _ = lines.next();
    let mut consumed = 1usize;
    let mut found_end = false;
    let mut skip = Vec::new();
    for (offset, line) in lines.enumerate() {
        let trimmed = line.trim();
        if trimmed == "---" {
            found_end = true;
            consumed += offset + 2;
            break;
        }
        if let Some((key, value)) = trimmed.split_once(':') {
            let value = value
                .trim()
                .trim_matches('"')
                .trim_matches('\'')
                .to_string();
            if !value.is_empty() {
                match key.trim().to_lowercase().as_str() {
                    "title" | "название" => meta.title = Some(value),
                    "author" | "автор" | "creator" => meta.author = Some(value),
                    _ => {}
                }
            }
        }
        skip.push(line);
    }
    if !found_end {
        return (
            FrontMatter {
                title: None,
                author: None,
            },
            normalized.to_string(),
        );
    }
    let body: String = normalized
        .lines()
        .skip(consumed)
        .collect::<Vec<_>>()
        .join("\n");
    (meta, body)
}

#[derive(Clone)]
struct ListState {
    ordered: bool,
    next: u64,
}

#[derive(Clone)]
struct ItemState {
    depth: u8,
    marker: String,
    marker_used: bool,
}

#[derive(Default)]
struct TableState {
    header: Vec<String>,
    rows: Vec<Vec<String>>,
    row: Vec<String>,
    cell: String,
    in_header: bool,
    in_cell: bool,
}

struct CodeState {
    lang: Option<String>,
    text: String,
}

#[derive(Default)]
struct InlineStyle {
    bold: usize,
    italic: usize,
    strike: usize,
    link: usize,
}

struct Builder {
    sections: Vec<Section>,
    current: Section,
    spans: Vec<Span>,
    style: InlineStyle,
    link_targets: Vec<String>,
    lists: Vec<ListState>,
    items: Vec<ItemState>,
    quote_depth: usize,
    table: Option<TableState>,
    code: Option<CodeState>,
    image: Option<(String, String)>,
    first_h1: Option<String>,
    base_dir: PathBuf,
}

impl Builder {
    fn new(path: &Path) -> Self {
        Self {
            sections: Vec::new(),
            current: Section::default(),
            spans: Vec::new(),
            style: InlineStyle::default(),
            link_targets: Vec::new(),
            lists: Vec::new(),
            items: Vec::new(),
            quote_depth: 0,
            table: None,
            code: None,
            image: None,
            first_h1: None,
            base_dir: path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from(".")),
        }
    }

    fn event(&mut self, event: Event<'_>) {
        if let Some(code) = &mut self.code {
            match event {
                Event::Text(text) => {
                    code.text.push_str(&text);
                }
                Event::End(TagEnd::CodeBlock) => {
                    let code = self.code.take().expect("code block");
                    let spans = syntax::highlight(&code.text, code.lang.as_deref());
                    self.current.blocks.push(Block::Code {
                        lang: code.lang,
                        text: code.text,
                        spans,
                    });
                }
                _ => {}
            }
            return;
        }

        if let Some((_, alt)) = &mut self.image {
            match event {
                Event::Text(text) | Event::Code(text) => alt.push_str(&text),
                Event::End(TagEnd::Image) => {
                    let (dest, alt) = self.image.take().unwrap_or_default();
                    self.finish_inline_block();
                    self.add_image(&dest, &alt);
                }
                _ => {}
            }
            return;
        }

        if let Some(table) = &mut self.table {
            match &event {
                Event::Text(text) | Event::Code(text) | Event::Html(text) => {
                    if table.in_cell {
                        table.cell.push_str(text);
                    }
                }
                Event::SoftBreak | Event::HardBreak => {
                    if table.in_cell && !table.cell.ends_with(' ') {
                        table.cell.push(' ');
                    }
                }
                Event::Start(Tag::TableHead) => {
                    table.in_header = true;
                }
                Event::End(TagEnd::TableHead) => {
                    table.in_header = false;
                    let header = std::mem::take(&mut table.row);
                    table.header = header;
                }
                Event::Start(Tag::TableRow) => {
                    table.row.clear();
                }
                Event::End(TagEnd::TableRow) => {
                    if !table.in_header {
                        let row = std::mem::take(&mut table.row);
                        if !row.iter().all(|cell| cell.trim().is_empty()) {
                            table.rows.push(row);
                        }
                    }
                }
                Event::Start(Tag::TableCell) => {
                    table.in_cell = true;
                    table.cell.clear();
                }
                Event::End(TagEnd::TableCell) => {
                    table.in_cell = false;
                    let cell = table.cell.trim().to_string();
                    table.row.push(cell);
                }
                Event::End(TagEnd::Table) => {
                    let table = self.table.take().expect("table");
                    let used_first_row = table.header.is_empty() && !table.rows.is_empty();
                    let header = if table.header.is_empty() {
                        table.rows.first().cloned().unwrap_or_default()
                    } else {
                        table.header.clone()
                    };
                    let rows = if used_first_row {
                        table.rows.into_iter().skip(1).collect()
                    } else {
                        table.rows
                    };
                    self.current.blocks.push(Block::Table { header, rows });
                }
                _ => {}
            }
            return;
        }

        match event {
            Event::Start(tag) => self.start_tag(tag),
            Event::End(tag) => self.end_tag(tag),
            Event::Text(text) => self.push_text(&text, false),
            Event::Code(text) => self.push_text(&text, true),
            Event::Html(text) => {
                if text.contains("<br") {
                    self.push_text("\n", false);
                }
            }
            Event::InlineHtml(text) => {
                if text.contains("<br") {
                    self.push_text("\n", false);
                }
            }
            Event::SoftBreak => self.push_text(" ", false),
            Event::HardBreak => self.push_text("\n", false),
            Event::Rule => {
                self.finish_inline_block();
                self.current.blocks.push(Block::Rule);
            }
            Event::TaskListMarker(checked) => {
                self.push_text(if checked { "☑ " } else { "☐ " }, false);
            }
            Event::FootnoteReference(_) | Event::InlineMath(_) | Event::DisplayMath(_) => {}
        }
    }

    fn start_tag(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph => {}
            Tag::Heading { level, .. } => {
                self.finish_inline_block();
                if level == HeadingLevel::H1 && self.first_h1.is_none() {
                    // Filled at the end of the heading, after inline parsing.
                }
            }
            Tag::BlockQuote(_) => self.quote_depth += 1,
            Tag::CodeBlock(kind) => {
                self.finish_inline_block();
                let lang = match kind {
                    CodeBlockKind::Fenced(info) => info
                        .split_whitespace()
                        .next()
                        .map(|s| s.to_string())
                        .filter(|s| !s.is_empty()),
                    CodeBlockKind::Indented => None,
                };
                self.code = Some(CodeState {
                    lang,
                    text: String::new(),
                });
            }
            Tag::List(start) => self.lists.push(ListState {
                ordered: start.is_some(),
                next: start.unwrap_or(1),
            }),
            Tag::Item => {
                let depth = (self.lists.len().saturating_sub(1)) as u8;
                if let Some(list) = self.lists.last_mut() {
                    let marker = if list.ordered {
                        let marker = format!("{}.", list.next);
                        list.next += 1;
                        marker
                    } else {
                        "•".to_string()
                    };
                    self.items.push(ItemState {
                        depth,
                        marker,
                        marker_used: false,
                    });
                }
            }
            Tag::Table(_) => {
                self.table = Some(TableState::default());
            }
            Tag::Image { dest_url, .. } => {
                self.image = Some((dest_url.to_string(), String::new()));
            }
            Tag::Strong => self.style.bold += 1,
            Tag::Emphasis => self.style.italic += 1,
            Tag::Strikethrough => self.style.strike += 1,
            Tag::Link { dest_url, .. } => {
                self.style.link += 1;
                self.link_targets.push(dest_url.to_string());
            }
            Tag::FootnoteDefinition(_) => {}
            Tag::HtmlBlock => {}
            Tag::DefinitionList
            | Tag::DefinitionListTitle
            | Tag::DefinitionListDefinition
            | Tag::MetadataBlock(_) => {}
            _ => {}
        }
    }

    fn end_tag(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph => self.finish_inline_block(),
            TagEnd::Heading(level) => {
                let text = spans_text(&self.spans).trim().to_string();
                let spans = std::mem::take(&mut self.spans);
                if text.is_empty() {
                    return;
                }
                let level_num = match level {
                    HeadingLevel::H1 => 1,
                    HeadingLevel::H2 => 2,
                    HeadingLevel::H3 => 3,
                    HeadingLevel::H4 => 4,
                    HeadingLevel::H5 => 5,
                    HeadingLevel::H6 => 6,
                };
                if level_num == 1 && self.first_h1.is_none() {
                    self.first_h1 = Some(text.clone());
                }
                if level_num <= 6 {
                    start_section(&mut self.sections, &mut self.current, Some(text), level_num);
                }
                self.current.blocks.push(Block::Heading {
                    level: level_num,
                    spans,
                });
            }
            TagEnd::BlockQuote(_) => self.quote_depth = self.quote_depth.saturating_sub(1),
            TagEnd::CodeBlock => {}
            TagEnd::List(_) => {
                self.finish_inline_block();
                self.lists.pop();
            }
            TagEnd::Item => {
                self.finish_inline_block();
                self.items.pop();
            }
            TagEnd::Table => {}
            TagEnd::Image => {}
            TagEnd::Strong => self.style.bold = self.style.bold.saturating_sub(1),
            TagEnd::Emphasis => self.style.italic = self.style.italic.saturating_sub(1),
            TagEnd::Strikethrough => self.style.strike = self.style.strike.saturating_sub(1),
            TagEnd::Link => {
                self.style.link = self.style.link.saturating_sub(1);
                self.link_targets.pop();
            }
            TagEnd::FootnoteDefinition
            | TagEnd::HtmlBlock
            | TagEnd::DefinitionList
            | TagEnd::DefinitionListTitle
            | TagEnd::DefinitionListDefinition
            | TagEnd::MetadataBlock(_) => {}
            _ => {}
        }
    }

    fn push_text(&mut self, text: &str, code: bool) {
        if text.is_empty() {
            return;
        }
        let style = &self.style;
        let span = Span {
            text: text.to_string(),
            bold: style.bold > 0,
            italic: style.italic > 0,
            code,
            underline: false,
            strike: style.strike > 0,
            link: if style.link > 0 && !code {
                self.link_targets.last().cloned()
            } else {
                None
            },
            syntax: super::SyntaxKind::Plain,
        };
        if let Some(last) = self.spans.last_mut()
            && last.bold == span.bold
            && last.italic == span.italic
            && last.code == span.code
            && last.underline == span.underline
            && last.strike == span.strike
            && last.link == span.link
        {
            last.text.push_str(&span.text);
        } else {
            self.spans.push(span);
        }
    }

    fn finish_inline_block(&mut self) {
        if self.spans.is_empty() {
            return;
        }
        let spans = std::mem::take(&mut self.spans);
        if spans_text(&spans).trim().is_empty() {
            return;
        }
        if let Some(item) = self.items.last_mut() {
            let marker = if item.marker_used {
                String::new()
            } else {
                item.marker_used = true;
                item.marker.clone()
            };
            let depth = item.depth;
            self.current.blocks.push(Block::ListItem {
                depth,
                marker,
                spans,
            });
        } else if self.quote_depth > 0 {
            self.current.blocks.push(Block::Quote { spans });
        } else {
            self.current.blocks.push(Block::Paragraph { spans });
        }
    }

    fn add_image(&mut self, dest: &str, alt: &str) {
        let local = !dest.starts_with("http://")
            && !dest.starts_with("https://")
            && !dest.starts_with("data:");
        let path = local.then(|| {
            let clean = dest
                .split(['#', '?'])
                .next()
                .unwrap_or(dest)
                .trim_start_matches("file://");
            let decoded = super::links::decode_percent(clean);
            let candidate = PathBuf::from(decoded);
            if candidate.is_absolute() {
                candidate
            } else {
                self.base_dir.join(candidate)
            }
        });
        if let Some(path) = path.filter(|path| path.exists()) {
            let (width, height) = image::image_dimensions(&path)
                .map(|(w, h)| (Some(w), Some(h)))
                .unwrap_or((None, None));
            self.current.blocks.push(Block::Image {
                path,
                caption: (!alt.trim().is_empty()).then(|| alt.trim().to_string()),
                width,
                height,
            });
        } else if !alt.trim().is_empty() {
            self.current.blocks.push(Block::Paragraph {
                spans: vec![Span {
                    text: alt.trim().to_string(),
                    italic: true,
                    ..Span::default()
                }],
            });
        }
    }

    fn finish(mut self, path: &Path, meta: FrontMatter) -> Result<Document, String> {
        self.finish_inline_block();
        // Flush any unterminated code block.
        if let Some(code) = self.code.take() {
            let spans = syntax::highlight(&code.text, code.lang.as_deref());
            self.current.blocks.push(Block::Code {
                lang: code.lang,
                text: code.text,
                spans,
            });
        }
        if self.table.is_some() {
            self.table = None;
        }
        let mut flow = finish_flow(self.sections, self.current);
        super::links::annotate_flow_bare_urls(&mut flow);
        let toc = flow.toc.clone();
        let search_text = make_search_text_flow(&flow);
        let title = meta
            .title
            .or(self.first_h1.clone())
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| super::display_title_from_path(path));
        let author = meta.author.unwrap_or_default();
        Ok(Document {
            title,
            author,
            format: Format::Markdown,
            content: Content::Flow(flow),
            toc,
            search_text,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_extracts_link_targets_and_bare_urls() {
        let path = std::env::temp_dir().join(format!(
            "iris-markdown-links-{}-{}.md",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(
            &path,
            "# Intro\n\n[site](https://example.com/a) and [go](#intro)\n\nSee https://example.com/x.\n",
        )
        .unwrap();
        let doc = load(&path).expect("markdown should load");
        let _ = std::fs::remove_file(&path);
        let Content::Flow(flow) = doc.content else {
            panic!("expected flow document");
        };
        let mut links = Vec::new();
        for section in &flow.sections {
            for block in &section.blocks {
                if let Block::Paragraph { spans } = block {
                    for span in spans {
                        if let Some(link) = &span.link {
                            links.push(link.clone());
                        }
                    }
                }
            }
        }
        assert!(links.contains(&"https://example.com/a".to_string()));
        assert!(links.contains(&"#intro".to_string()));
        assert!(links.contains(&"https://example.com/x".to_string()));
        assert!(!links.iter().any(|link| link.ends_with('.')));
    }
}
