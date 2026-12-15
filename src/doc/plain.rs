//! Plain-text and source-code parser: encoding normalization, heuristic
//! chapter detection, source-language detection and syntax spans.

use super::text::{normalize_text, source_language_hint};
use super::{
    Block, BookProbe, Document, FlowDoc, Section, Span, finish_flow, start_section, syntax,
};
use crate::model::Format;
use std::path::Path;

const CODE_CHUNK_LINES: usize = 220;

pub fn load(path: &Path, text: &str, format: Format) -> Result<Document, String> {
    let text = normalize_text(text);
    let is_source = format == Format::Source
        || (format == Format::Unknown && source_language_hint(path).is_some());
    if is_source {
        Ok(source_document(path, text.as_ref()))
    } else {
        Ok(text_document(path, text.as_ref()))
    }
}

pub fn probe(path: &Path, format: Format) -> BookProbe {
    let is_source = format == Format::Source
        || (format == Format::Unknown && source_language_hint(path).is_some());
    if is_source {
        let author = path
            .parent()
            .and_then(|parent| parent.file_name())
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .map(|name| format!("Исходный код · {name}"));
        return BookProbe {
            title: None,
            author,
            pages: None,
        };
    }
    use std::io::Read;
    let Ok(file) = std::fs::File::open(path) else {
        return BookProbe::default();
    };
    let mut sample = Vec::with_capacity(64 * 1024);
    if file.take(64 * 1024).read_to_end(&mut sample).is_err() {
        return BookProbe::default();
    }
    let decoded = super::text::decode_text(&sample);
    let text = normalize_text(&decoded);
    let author = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .take(8)
        .find_map(|line| {
            let line = line.trim();
            line.strip_prefix("Автор:")
                .or_else(|| line.strip_prefix("АВТОР:"))
                .or_else(|| line.strip_prefix("Author:"))
                .or_else(|| line.strip_prefix("author:"))
                .map(|author| author.trim().trim_start_matches('—').trim().to_string())
                .filter(|author| !author.is_empty())
        });
    BookProbe {
        title: None,
        author,
        pages: None,
    }
}

fn source_document(path: &Path, text: &str) -> Document {
    let hint = source_language_hint(path);
    let mut sections = Vec::new();
    let mut lines = text.lines();
    let mut next_line = 1usize;
    while let Some(first) = lines.next() {
        let mut chunk_lines = Vec::with_capacity(CODE_CHUNK_LINES);
        chunk_lines.push(first);
        for _ in 1..CODE_CHUNK_LINES {
            let Some(line) = lines.next() else {
                break;
            };
            chunk_lines.push(line);
        }
        let start = next_line;
        let end = start + chunk_lines.len() - 1;
        next_line = end + 1;
        let mut code = chunk_lines.join("\n");
        code.push('\n');
        let mut spans = syntax::highlight(&code, hint.as_deref());
        super::links::annotate_bare_urls(&mut spans);
        sections.push(Section {
            title: Some(format!("Строки {start}–{end}")),
            level: 99,
            blocks: vec![Block::Code {
                lang: hint.clone(),
                text: code,
                spans,
            }],
        });
    }
    if sections.is_empty() {
        sections.push(Section {
            title: None,
            level: 0,
            blocks: vec![Block::Paragraph {
                spans: vec![Span::text("Файл пуст.")],
            }],
        });
    }

    let flow = FlowDoc {
        sections,
        toc: Vec::new(),
    };
    let author = path
        .parent()
        .and_then(|parent| parent.file_name())
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .map(|name| format!("Исходный код · {name}"))
        .unwrap_or_else(|| "Исходный код".to_string());

    Document {
        title: path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("Исходный файл")
            .to_string(),
        author,
        format: Format::Source,
        toc: flow.toc.clone(),
        content: super::Content::Flow(flow),
        search_text: Vec::new(),
    }
}

fn text_document(path: &Path, text: &str) -> Document {
    let mut sections = Vec::new();
    let mut current = Section::default();
    let mut author = String::new();
    let mut saw_author = false;

    let mut paragraph = String::new();
    let mut para_count = 0usize;

    for line in text.lines() {
        if line.trim().is_empty() {
            flush_paragraph(
                &mut paragraph,
                &mut current,
                &mut sections,
                &mut author,
                &mut saw_author,
                &mut para_count,
            );
        } else {
            if !paragraph.is_empty() {
                paragraph.push('\n');
            }
            paragraph.push_str(line);
        }
    }
    flush_paragraph(
        &mut paragraph,
        &mut current,
        &mut sections,
        &mut author,
        &mut saw_author,
        &mut para_count,
    );

    let flow = finish_flow(sections, current);
    let toc = flow.toc.clone();

    Document {
        title: super::display_title_from_path(path),
        author,
        format: Format::Txt,
        toc,
        search_text: Vec::new(),
        content: super::Content::Flow(flow),
    }
}

fn flush_paragraph(
    paragraph: &mut String,
    current: &mut Section,
    sections: &mut Vec<Section>,
    author: &mut String,
    saw_author: &mut bool,
    para_count: &mut usize,
) {
    let content = paragraph.trim();
    if content.is_empty() {
        paragraph.clear();
        return;
    }

    if !*saw_author
        && *para_count < 4
        && let Some(rest) = content
            .strip_prefix("Автор:")
            .or_else(|| content.strip_prefix("АВТОР:"))
            .or_else(|| content.strip_prefix("Author:"))
            .or_else(|| content.strip_prefix("author:"))
    {
        *author = rest.trim().trim_start_matches('—').trim().to_string();
        *saw_author = true;
        paragraph.clear();
        return;
    }

    let single_line = !content.contains('\n');
    if single_line && looks_like_chapter_heading(content) {
        start_section(sections, current, Some(content.to_string()), 1);
        let mut spans = vec![Span::text(content)];
        super::links::annotate_bare_urls(&mut spans);
        current.blocks.push(Block::Heading { level: 1, spans });
    } else {
        let joined = collapse_paragraph_lines(content);
        let mut spans = vec![Span::text(joined)];
        super::links::annotate_bare_urls(&mut spans);
        current.blocks.push(Block::Paragraph { spans });
    }
    *para_count += 1;
    paragraph.clear();
}

fn collapse_paragraph_lines(content: &str) -> String {
    let mut joined = String::with_capacity(content.len());
    let mut last_space = true;
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        for ch in line.chars() {
            if ch == ' ' {
                if !last_space {
                    joined.push(' ');
                    last_space = true;
                }
            } else {
                joined.push(ch);
                last_space = false;
            }
        }
        if !joined.is_empty() && !last_space {
            joined.push(' ');
            last_space = true;
        }
    }
    if joined.ends_with(' ') {
        joined.pop();
    }
    joined
}

fn looks_like_chapter_heading(text: &str) -> bool {
    let text = text.trim();
    if text.is_empty() || text.chars().count() > 100 {
        return false;
    }
    let lower = text.to_lowercase();
    let keywords = [
        "глава ",
        "глава.",
        "часть ",
        "часть.",
        "chapter ",
        "part ",
        "prologue",
        "epilogue",
        "пролог",
        "эпилог",
        "книга ",
        "book ",
    ];
    if keywords.iter().any(|prefix| lower.starts_with(prefix)) {
        return true;
    }

    let words = text.split_whitespace().count();
    if (2..=9).contains(&words)
        && text.chars().any(|ch| ch.is_alphabetic())
        && !text.ends_with('.')
        && !text.ends_with(',')
        && !text.ends_with('!')
        && !text.ends_with('?')
    {
        let uppercase = text
            .chars()
            .filter(|ch| ch.is_alphabetic())
            .all(|ch| ch.is_uppercase());
        if uppercase {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_and_source_make_bare_urls_clickable() {
        let doc = load(
            Path::new("note.txt"),
            "See https://example.com/x.",
            Format::Txt,
        )
        .unwrap();
        let super::super::Content::Flow(flow) = doc.content else {
            panic!("expected flow document");
        };
        let mut txt_links = Vec::new();
        for section in &flow.sections {
            for block in &section.blocks {
                if let Block::Paragraph { spans } = block {
                    for span in spans {
                        if let Some(link) = &span.link {
                            txt_links.push(link.clone());
                        }
                    }
                }
            }
        }
        assert_eq!(txt_links, vec!["https://example.com/x".to_string()]);

        let doc = load(
            Path::new("main.rs"),
            "// https://example.com/z\n",
            Format::Source,
        )
        .unwrap();
        let super::super::Content::Flow(flow) = doc.content else {
            panic!("expected source flow document");
        };
        let mut source_links = Vec::new();
        for section in &flow.sections {
            for block in &section.blocks {
                if let Block::Code { spans, .. } = block {
                    for span in spans {
                        if let Some(link) = &span.link {
                            source_links.push(link.clone());
                        }
                    }
                }
            }
        }
        assert_eq!(source_links, vec!["https://example.com/z".to_string()]);
    }
}
