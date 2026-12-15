//! Link helpers shared by parsers and the reader: bare-URL annotation,
//! heading slug normalization and percent decoding.

use super::{Block, FlowDoc, Span};

pub(crate) fn annotate_bare_urls(spans: &mut Vec<Span>) {
    if spans.is_empty() {
        return;
    }
    let mut out = Vec::with_capacity(spans.len());
    for span in spans.drain(..) {
        if span.link.is_some() || span.text.is_empty() {
            out.push(span);
            continue;
        }
        if find_url_start(&span.text).is_none() {
            push_merged(&mut out, span);
            continue;
        }
        let mut template = span;
        let text = std::mem::take(&mut template.text);
        let mut rest = text.as_str();
        while !rest.is_empty() {
            let Some(start) = find_url_start(rest) else {
                if !rest.is_empty() {
                    let mut tail = template.clone();
                    tail.text = rest.to_string();
                    push_merged(&mut out, tail);
                }
                break;
            };
            if start > 0 {
                let mut prefix = template.clone();
                prefix.text = rest[..start].to_string();
                push_merged(&mut out, prefix);
            }
            let after = &rest[start..];
            let end = url_end(after);
            let raw = &after[..end];
            let trimmed = trim_url_suffix(raw);
            if trimmed.is_empty() {
                let mut tail = template.clone();
                tail.text = after[..end].to_string();
                push_merged(&mut out, tail);
            } else {
                let mut link_span = template.clone();
                link_span.text = trimmed.to_string();
                link_span.link = Some(trimmed.to_string());
                push_merged(&mut out, link_span);
                if trimmed.len() < end {
                    let mut tail = template.clone();
                    tail.text = after[trimmed.len()..end].to_string();
                    push_merged(&mut out, tail);
                }
            }
            rest = &after[end..];
        }
    }
    *spans = out;
}

pub(crate) fn annotate_flow_bare_urls(flow: &mut FlowDoc) {
    for section in &mut flow.sections {
        for block in &mut section.blocks {
            match block {
                Block::Heading { spans, .. }
                | Block::Paragraph { spans }
                | Block::Quote { spans }
                | Block::ListItem { spans, .. }
                | Block::Code { spans, .. } => annotate_bare_urls(spans),
                Block::Table { .. } | Block::Image { .. } | Block::Rule => {}
            }
        }
    }
}

fn find_url_start(text: &str) -> Option<usize> {
    let mut best: Option<usize> = None;
    for needle in ["http://", "https://", "mailto:"] {
        if let Some(index) = text.find(needle) {
            best = Some(best.map_or(index, |current| current.min(index)));
        }
    }
    best
}

fn url_end(text: &str) -> usize {
    for (index, ch) in text.char_indices() {
        if ch.is_whitespace() || matches!(ch, '<' | '>' | '"' | '\'') {
            return index;
        }
    }
    text.len()
}

fn trim_url_suffix(raw: &str) -> &str {
    let mut end = raw.len();
    while let Some(ch) = raw[..end].chars().next_back() {
        let strip = match ch {
            '.' | ',' | ';' | ':' | '!' | '?' => true,
            ')' => raw[..end].matches(')').count() > raw[..end].matches('(').count(),
            ']' => raw[..end].matches(']').count() > raw[..end].matches('[').count(),
            '}' => raw[..end].matches('}').count() > raw[..end].matches('{').count(),
            _ => false,
        };
        if !strip {
            break;
        }
        end -= ch.len_utf8();
    }
    &raw[..end]
}

fn push_merged(out: &mut Vec<Span>, span: Span) {
    if span.text.is_empty() {
        return;
    }
    if let Some(last) = out.last_mut()
        && last.bold == span.bold
        && last.italic == span.italic
        && last.code == span.code
        && last.underline == span.underline
        && last.strike == span.strike
        && last.link == span.link
        && last.syntax == span.syntax
    {
        last.text.push_str(&span.text);
    } else {
        out.push(span);
    }
}

pub(crate) fn normalize_heading_slug(text: &str) -> String {
    let mut out = String::new();
    let mut pending_dash = false;
    for ch in text.chars().flat_map(char::to_lowercase) {
        if ch.is_alphanumeric() {
            if pending_dash && !out.is_empty() {
                out.push('-');
            }
            pending_dash = false;
            out.push(ch);
        } else if ch.is_whitespace() || matches!(ch, '-' | '_') {
            pending_dash = !out.is_empty();
        }
    }
    out
}

pub(crate) fn decode_percent(input: &str) -> String {
    if !input.contains('%') {
        return input.to_string();
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).ok();
            if let Some(value) = hex.and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
                out.push(value);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn annotate_bare_urls_splits_and_preserves_style() {
        let mut spans = vec![Span {
            text: "See https://example.com/x.".to_string(),
            bold: true,
            ..Span::default()
        }];
        annotate_bare_urls(&mut spans);
        assert_eq!(spans.len(), 3);
        assert_eq!(spans[0].text, "See ");
        assert!(spans[0].link.is_none());
        assert!(spans[0].bold);
        assert_eq!(spans[1].text, "https://example.com/x");
        assert_eq!(spans[1].link.as_deref(), Some("https://example.com/x"));
        assert!(spans[1].bold);
        assert_eq!(spans[2].text, ".");
        assert!(spans[2].link.is_none());
    }

    #[test]
    fn normalize_heading_slug_handles_unicode_and_punctuation() {
        assert_eq!(normalize_heading_slug("Hello, World!"), "hello-world");
        assert_eq!(normalize_heading_slug("Раздел 2 — Итоги"), "раздел-2-итоги");
    }

    #[test]
    fn decode_percent_decodes_utf8_and_keeps_literal() {
        assert_eq!(decode_percent("a%20b"), "a b");
        assert_eq!(
            decode_percent("%D0%BF%D1%80%D0%B8%D0%B2%D0%B5%D1%82"),
            "привет"
        );
        assert_eq!(decode_percent("100% ok"), "100% ok");
    }

    #[test]
    fn bare_url_trims_only_unbalanced_closing_punctuation() {
        let mut spans = vec![Span::text("(see https://en.wikipedia.org/wiki/Foo_(bar)).")];
        annotate_bare_urls(&mut spans);
        let link = spans
            .iter()
            .find_map(|span| span.link.as_deref())
            .expect("url should be detected");
        assert_eq!(link, "https://en.wikipedia.org/wiki/Foo_(bar)");
        assert!(spans.iter().any(|span| span.text == ")."));
    }
}
