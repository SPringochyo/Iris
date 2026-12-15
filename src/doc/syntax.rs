//! Syntax highlighting through `syntect`; converts highlighted byte ranges
//! into the reader's format-neutral `Span` runs.

use super::{Span, SyntaxKind};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::LazyLock;
use syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxSet};

static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(SyntaxSet::load_defaults_newlines);

thread_local! {
    static SCOPE_KIND_CACHE: RefCell<HashMap<Scope, Option<SyntaxKind>>> =
        RefCell::new(HashMap::new());
}

pub fn highlight(code: &str, hint: Option<&str>) -> Vec<Span> {
    let syntax = hint
        .and_then(|ext| SYNTAXES.find_syntax_by_extension(ext))
        .or_else(|| hint.and_then(|name| SYNTAXES.find_syntax_by_name(name)))
        .unwrap_or_else(|| SYNTAXES.find_syntax_plain_text());

    let mut parser = ParseState::new(syntax);
    let mut stack = ScopeStack::new();
    let mut spans: Vec<Span> = Vec::new();

    for line in syntect::util::LinesWithEndings::from(code) {
        let ops = match parser.parse_line(line, &SYNTAXES) {
            Ok(ops) => ops,
            Err(_) => {
                push_span(&mut spans, line, SyntaxKind::Plain);
                continue;
            }
        };
        let mut last = 0;
        for (offset, op) in ops {
            let offset = offset.min(line.len());
            if offset > last {
                let text = &line[last..offset];
                let kind = classify(&stack);
                push_span(&mut spans, text, kind);
            }
            stack.apply(&op).ok();
            last = last.max(offset);
        }
        if last < line.len() {
            let text = &line[last..];
            let kind = classify(&stack);
            push_span(&mut spans, text, kind);
        }
    }

    if spans.is_empty() {
        push_span(&mut spans, code, SyntaxKind::Plain);
    }
    spans
}

fn push_span(spans: &mut Vec<Span>, text: &str, kind: SyntaxKind) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut()
        && last.syntax == kind
    {
        last.text.push_str(text);
        return;
    }
    spans.push(Span {
        text: text.to_string(),
        syntax: kind,
        ..Span::default()
    });
}

fn classify(stack: &ScopeStack) -> SyntaxKind {
    for &scope in stack.as_slice().iter().rev() {
        if let Some(kind) = classify_scope(scope) {
            return kind;
        }
    }
    SyntaxKind::Plain
}

fn classify_scope(scope: Scope) -> Option<SyntaxKind> {
    SCOPE_KIND_CACHE.with(|cache| {
        if let Some(cached) = cache.borrow().get(&scope).copied() {
            return cached;
        }
        let name = scope.build_string();
        let kind = classify_scope_name(&name);
        cache.borrow_mut().insert(scope, kind);
        kind
    })
}

fn classify_scope_name(name: &str) -> Option<SyntaxKind> {
    if name.contains("comment") {
        return Some(SyntaxKind::Comment);
    }
    if name.contains("string") || name.contains("regexp") {
        return Some(SyntaxKind::String);
    }
    if name.contains("constant.numeric") {
        return Some(SyntaxKind::Number);
    }
    if name.contains("constant.character")
        || name.contains("constant.language")
        || name.contains("constant.other")
    {
        return Some(SyntaxKind::Macro);
    }
    if name.contains("entity.name.function")
        || name.contains("support.function")
        || name.contains("entity.name.method")
    {
        return Some(SyntaxKind::Function);
    }
    if name.contains("entity.name.type")
        || name.contains("entity.name.class")
        || name.contains("support.type")
        || name.contains("support.class")
        || name.contains("entity.other.inherited-class")
    {
        return Some(SyntaxKind::Type);
    }
    if name.contains("meta.preprocessor")
        || name.contains("entity.name.macro")
        || name.contains("keyword.other.unit")
    {
        return Some(SyntaxKind::Macro);
    }
    if name.contains("entity.other.attribute")
        || name.contains("entity.name.tag")
        || name.contains("support.attribute")
    {
        return Some(SyntaxKind::Attribute);
    }
    if name.contains("keyword")
        || name.contains("storage.modifier")
        || name.contains("storage.type")
    {
        return Some(SyntaxKind::Keyword);
    }
    if name.contains("variable") {
        return Some(SyntaxKind::Plain);
    }
    if name.contains("punctuation") {
        return Some(SyntaxKind::Punctuation);
    }
    None
}
