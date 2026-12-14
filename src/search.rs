//! Document search matching (plain text and regular expressions) and snippet extraction.

use regex::RegexBuilder;

use crate::app::{SearchHit, SearchLocation};
use crate::doc::{Content, Document};
use crate::i18n::tr;

pub const MAX_SEARCH_HITS: usize = 350;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SearchOptions {
    pub regex: bool,
    pub case_sensitive: bool,
}

#[derive(Clone, Debug)]
pub enum SearchMatcher {
    Plain {
        needle: String,
        case_sensitive: bool,
    },
    Regex(regex::Regex),
}

impl SearchMatcher {
    pub fn compile(query: &str, options: SearchOptions) -> Result<Option<Self>, String> {
        if query.trim().is_empty() {
            return Ok(None);
        }
        if options.regex {
            let re = RegexBuilder::new(query)
                .case_insensitive(!options.case_sensitive)
                .size_limit(2 * 1024 * 1024)
                .build()
                .map_err(|err| format_regex_error(&err))?;
            Ok(Some(Self::Regex(re)))
        } else {
            let trimmed = query.trim();
            let needle = if options.case_sensitive {
                trimmed.to_string()
            } else {
                trimmed.to_lowercase()
            };
            Ok(Some(Self::Plain {
                needle,
                case_sensitive: options.case_sensitive,
            }))
        }
    }

    pub fn is_match(&self, text: &str) -> bool {
        self.find_first(text).is_some()
    }

    pub fn find_first(&self, text: &str) -> Option<(usize, usize)> {
        match self {
            Self::Plain {
                needle,
                case_sensitive: true,
            } => text.find(needle).map(|start| (start, start + needle.len())),
            Self::Plain {
                needle,
                case_sensitive: false,
            } => find_ci(text, needle),
            Self::Regex(re) => re
                .find_iter(text)
                .find(|m| m.start() < m.end())
                .map(|m| (m.start(), m.end())),
        }
    }

    pub fn find_all(&self, text: &str) -> Vec<(usize, usize)> {
        match self {
            Self::Plain {
                needle,
                case_sensitive: true,
            } => {
                if needle.is_empty() {
                    return Vec::new();
                }
                text.match_indices(needle)
                    .map(|(start, matched)| (start, start + matched.len()))
                    .collect()
            }
            Self::Plain {
                needle,
                case_sensitive: false,
            } => find_all_ci(text, needle),
            Self::Regex(re) => re
                .find_iter(text)
                .filter(|m| m.start() < m.end())
                .map(|m| (m.start(), m.end()))
                .collect(),
        }
    }
}

fn format_regex_error(err: &regex::Error) -> String {
    let raw = err.to_string();
    for line in raw.lines().rev() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("error:") {
            return rest.trim().to_string();
        }
    }
    raw.lines()
        .find(|line| !line.trim().is_empty())
        .map(|line| line.trim().to_string())
        .unwrap_or(raw)
}

pub fn search_document_with(doc: &Document, matcher: &SearchMatcher) -> Vec<SearchHit> {
    let mut hits = Vec::new();

    match &doc.content {
        Content::Flow(flow) => {
            let push_section_hits = |section: usize, text: &str, hits: &mut Vec<SearchHit>| {
                for line in text.lines() {
                    if hits.len() >= MAX_SEARCH_HITS {
                        return true;
                    }
                    if let Some(range) = matcher.find_first(line)
                        && let Some(snippet) = make_snippet(line, range)
                    {
                        let title = flow
                            .sections
                            .get(section)
                            .and_then(|section| section.title.clone())
                            .or_else(|| {
                                doc.toc
                                    .iter()
                                    .find(|item| item.section == section)
                                    .map(|item| item.title.clone())
                            })
                            .unwrap_or_else(|| {
                                format!("{} {}", tr("Фрагмент", "Section"), section + 1)
                            });
                        hits.push(SearchHit {
                            title,
                            snippet,
                            location: SearchLocation::Section(section),
                        });
                    }
                }
                false
            };

            if !doc.search_text.is_empty() {
                for (section, text) in doc.search_text.iter().enumerate() {
                    if push_section_hits(section, text, &mut hits) {
                        return hits;
                    }
                }
            } else {
                let mut buf = String::new();
                for (section, sec) in flow.sections.iter().enumerate() {
                    buf.clear();
                    sec.push_plain_text(&mut buf);
                    if push_section_hits(section, &buf, &mut hits) {
                        return hits;
                    }
                }
            }
        }
        Content::Fixed(fixed) => {
            for (page, text) in doc.search_text.iter().enumerate() {
                if hits.len() >= MAX_SEARCH_HITS {
                    return hits;
                }
                let Some((line, range)) = text
                    .lines()
                    .find_map(|line| matcher.find_first(line).map(|range| (line, range)))
                else {
                    continue;
                };
                if let Some(snippet) = make_snippet(line, range) {
                    let title = fixed
                        .slides
                        .get(page)
                        .map(|slide| slide.title.clone())
                        .unwrap_or_else(|| format!("{} {}", tr("Страница", "Page"), page + 1));
                    hits.push(SearchHit {
                        title,
                        snippet,
                        location: SearchLocation::Page(page),
                    });
                }
            }
        }
        Content::Sheets(sheets) => {
            for (index, sheet) in sheets.sheets.iter().enumerate() {
                if hits.len() >= MAX_SEARCH_HITS {
                    return hits;
                }
                let Some(text) = doc.search_text.get(index) else {
                    continue;
                };
                let Some((line, range)) = text
                    .lines()
                    .find_map(|line| matcher.find_first(line).map(|range| (line, range)))
                else {
                    continue;
                };
                if let Some(snippet) = make_snippet(line, range) {
                    hits.push(SearchHit {
                        title: format!("{} «{}»", tr("Лист", "Sheet"), sheet.name),
                        snippet,
                        location: SearchLocation::Sheet(index),
                    });
                }
            }
        }
    }
    hits
}

pub fn find_ci(haystack: &str, query_lower: &str) -> Option<(usize, usize)> {
    if query_lower.is_empty() {
        return None;
    }
    let lower = haystack.to_lowercase();
    let mut start = 0usize;
    while let Some(position) = lower.get(start..)?.find(query_lower) {
        let abs = start + position;
        let end = (abs + query_lower.len()).min(haystack.len());
        if haystack.is_char_boundary(abs) && haystack.is_char_boundary(end) {
            return Some((abs, end));
        }
        start = abs + 1;
        while !haystack.is_char_boundary(start) {
            start += 1;
        }
        if start >= haystack.len() {
            break;
        }
    }
    None
}

pub fn find_all_ci(text: &str, query_lower: &str) -> Vec<(usize, usize)> {
    if query_lower.is_empty() {
        return Vec::new();
    }
    let lower = text.to_lowercase();
    let mut out = Vec::new();
    let mut from = 0usize;
    while from < lower.len() {
        let Some(found) = lower[from..].find(query_lower) else {
            break;
        };
        let start = from + found;
        let end = (start + query_lower.len()).min(text.len());
        if text.is_char_boundary(start) && text.is_char_boundary(end) {
            out.push((start, end));
            from = end.max(start + 1);
        } else {
            from = start + 1;
        }
        while from < lower.len() && !lower.is_char_boundary(from) {
            from += 1;
        }
    }
    out
}

fn make_snippet(line: &str, range: (usize, usize)) -> Option<String> {
    let (start, end) = range;
    let match_len = end.saturating_sub(start);
    let before = 44usize.saturating_sub(match_len / 2);
    let after = 78usize;
    let mut snippet_start = start.saturating_sub(before);
    while snippet_start > 0 && !line.is_char_boundary(snippet_start) {
        snippet_start -= 1;
    }
    let mut snippet_end = (end + after).min(line.len());
    while snippet_end < line.len() && !line.is_char_boundary(snippet_end) {
        snippet_end += 1;
    }
    let mut snippet = String::new();
    if snippet_start > 0 {
        snippet.push('…');
    }
    snippet.push_str(line[snippet_start..snippet_end].trim());
    if snippet_end < line.len() {
        snippet.push('…');
    }
    Some(snippet)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::{Block, FlowDoc, Section, Span};
    use crate::model::Format;

    fn sample_doc(lines: &[&str]) -> Document {
        let blocks = lines
            .iter()
            .map(|line| Block::Paragraph {
                spans: vec![Span::text((*line).to_string())],
            })
            .collect();
        Document {
            title: "Test".into(),
            author: String::new(),
            format: Format::Markdown,
            toc: Vec::new(),
            content: Content::Flow(FlowDoc {
                sections: vec![Section {
                    title: Some("Chapter 1".into()),
                    level: 1,
                    blocks,
                }],
                toc: Vec::new(),
            }),
            search_text: Vec::new(),
        }
    }

    #[test]
    fn regex_search_matches_patterns_and_respects_case_option() {
        let doc = sample_doc(&[
            "Release 2026-12-13 landed cleanly.",
            "CaseCheck and casecheck differ.",
            "Empty check",
        ]);

        let date_matcher = SearchMatcher::compile(
            r"\d{4}-\d{2}-\d{2}",
            SearchOptions {
                regex: true,
                case_sensitive: false,
            },
        )
        .unwrap()
        .unwrap();
        let hits = search_document_with(&doc, &date_matcher);
        assert_eq!(hits.len(), 1);
        assert!(hits[0].snippet.contains("2026-12-13"));

        let ci_matcher = SearchMatcher::compile(
            r"\bCaseCheck\b",
            SearchOptions {
                regex: true,
                case_sensitive: false,
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            ci_matcher.find_all("CaseCheck and casecheck"),
            vec![(0, 9), (14, 23)]
        );

        let cs_matcher = SearchMatcher::compile(
            r"\bCaseCheck\b",
            SearchOptions {
                regex: true,
                case_sensitive: true,
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(cs_matcher.find_all("CaseCheck and casecheck"), vec![(0, 9)]);
    }

    #[test]
    fn regex_search_reports_invalid_syntax_and_skips_empty_matches() {
        let err = SearchMatcher::compile(
            "[unclosed",
            SearchOptions {
                regex: true,
                case_sensitive: false,
            },
        )
        .unwrap_err();
        assert!(!err.is_empty());

        let star = SearchMatcher::compile(
            "a*",
            SearchOptions {
                regex: true,
                case_sensitive: false,
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(star.find_all("bbb"), Vec::<(usize, usize)>::new());
        assert_eq!(star.find_all("aba"), vec![(0, 1), (2, 3)]);
    }

    #[test]
    fn regex_search_handles_cyrillic_and_inline_flags() {
        let doc = sample_doc(&["Глава 12: Архитектура поиска", "Простой текст без номера"]);
        let matcher = SearchMatcher::compile(
            r"^глава\s+\d+",
            SearchOptions {
                regex: true,
                case_sensitive: false,
            },
        )
        .unwrap()
        .unwrap();
        let hits = search_document_with(&doc, &matcher);
        assert_eq!(hits.len(), 1);
        assert!(hits[0].snippet.contains("Глава 12"));

        let strict_inline = SearchMatcher::compile(
            r"(?-i)^глава\s+\d+",
            SearchOptions {
                regex: true,
                case_sensitive: false,
            },
        )
        .unwrap()
        .unwrap();
        assert!(search_document_with(&doc, &strict_inline).is_empty());
    }
}
