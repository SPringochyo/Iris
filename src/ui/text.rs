//! Rich text, code blocks, tables and images for flow documents, plus the
//! `SelectableText` element used by reader selection.

use std::ops::Range;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, ClipboardItem, CursorStyle, DispatchPhase, Div, Element, ElementId,
    FontStyle, FontWeight, GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId,
    LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, ObjectFit, Pixels, Point, ScrollHandle,
    SharedString, StrikethroughStyle, StyledImage, StyledText, TextLayout, TextRun, UnderlineStyle,
    Window, div, font, img, px, relative, rgb,
};

use crate::doc::{Span, SyntaxKind};
use crate::i18n::tr;
use crate::search::SearchMatcher;
use crate::theme::{MONO, Palette};

#[derive(Clone, Copy)]
pub struct RichStyle<'a> {
    pub palette: &'a Palette,
    pub family: &'a str,
    pub size: f32,
    pub line: f32,
    pub color: Hsla,
    pub matcher: Option<&'a SearchMatcher>,
    pub selection: Option<(usize, usize)>,
    pub bold_all: bool,
}

impl<'a> RichStyle<'a> {
    pub fn body(palette: &'a Palette, family: &'a str, size: f32, line: f32) -> Self {
        Self {
            palette,
            family,
            size,
            line,
            color: palette.reading_text,
            matcher: None,
            selection: None,
            bold_all: false,
        }
    }

    pub fn with_color(mut self, color: Hsla) -> Self {
        self.color = color;
        self
    }

    pub fn with_matcher(mut self, matcher: Option<&'a SearchMatcher>) -> Self {
        self.matcher = matcher;
        self
    }

    pub fn with_selection(mut self, selection: Option<Range<usize>>) -> Self {
        self.selection = selection.map(|range| (range.start, range.end));
        self
    }
}

pub fn rich_text(spans: &[Span], style: RichStyle<'_>) -> Div {
    let (text, runs) = runs_for_spans(spans, style);
    if text.is_empty() {
        return div();
    }
    div()
        .w_full()
        .font_family(style.family)
        .text_size(px(style.size))
        .line_height(px(style.line))
        .text_color(style.color)
        .child(StyledText::new(text).with_runs(runs))
}

fn runs_for_spans(spans: &[Span], style: RichStyle<'_>) -> (String, Vec<TextRun>) {
    let mut text = String::new();
    let mut runs = Vec::new();
    for span in spans {
        let span_color = if span.link.is_some() {
            style.palette.accent
        } else if span.syntax != SyntaxKind::Plain {
            syntax_color(span.syntax, style.palette)
        } else if span.code {
            style.palette.reading_text
        } else {
            style.color
        };
        let family = if span.code || span.syntax != SyntaxKind::Plain {
            MONO
        } else {
            style.family
        };
        let mut font = font(family);
        font.weight = if style.bold_all || span.bold {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        };
        font.style = if span.italic {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        };
        let background = if span.code {
            Some(style.palette.code_bg)
        } else {
            None
        };
        let deco_thickness = (style.size / 19.0).clamp(0.75, 4.0);
        let underline = (span.underline || span.link.is_some()).then_some(UnderlineStyle {
            thickness: px(deco_thickness),
            color: Some(span_color),
            wavy: false,
        });
        let strike = span.strike.then_some(StrikethroughStyle {
            thickness: px(deco_thickness),
            color: Some(span_color),
        });
        push_run(
            &mut text, &mut runs, &span.text, font, span_color, background, underline, strike,
        );
    }
    if let Some(matcher) = style.matcher {
        let ranges = matcher.find_all(&text);
        if !ranges.is_empty() {
            split_runs_for_ranges(&mut runs, &ranges, style.palette.warning.opacity(0.28));
        }
    }
    if let Some((start, end)) = style.selection {
        split_runs_for_ranges(&mut runs, &[(start, end)], style.palette.selection);
    }
    (text, runs)
}

fn split_runs_for_ranges(runs: &mut Vec<TextRun>, ranges: &[(usize, usize)], color: Hsla) {
    let mut out = Vec::with_capacity(runs.len() + ranges.len() * 2);
    let mut offset = 0usize;
    let mut range_idx = 0usize;
    for run in runs.drain(..) {
        let run_end = offset + run.len;
        let mut cursor = offset;
        while range_idx < ranges.len() && ranges[range_idx].1 <= offset {
            range_idx += 1;
        }
        let mut idx = range_idx;
        while idx < ranges.len() && ranges[idx].0 < run_end {
            let (r_start, r_end) = ranges[idx];
            let start = r_start.max(cursor);
            let end = r_end.min(run_end);
            if start > cursor {
                let mut before = run.clone();
                before.len = start - cursor;
                out.push(before);
            }
            if end > start {
                let mut highlighted = run.clone();
                highlighted.len = end - start;
                highlighted.background_color = Some(color);
                out.push(highlighted);
                cursor = end;
            }
            if r_end <= run_end {
                idx += 1;
                range_idx = idx;
            } else {
                break;
            }
        }
        if cursor < run_end {
            let mut rest = run;
            rest.len = run_end - cursor;
            out.push(rest);
        }
        offset = run_end;
    }
    *runs = out;
}

#[allow(clippy::too_many_arguments)]
fn push_run(
    text: &mut String,
    runs: &mut Vec<TextRun>,
    segment: &str,
    font: gpui::Font,
    color: Hsla,
    background: Option<Hsla>,
    underline: Option<UnderlineStyle>,
    strike: Option<StrikethroughStyle>,
) {
    if segment.is_empty() {
        return;
    }
    text.push_str(segment);
    runs.push(TextRun {
        len: segment.len(),
        font,
        color,
        background_color: background,
        underline,
        strikethrough: strike,
    });
}

struct SelectableText {
    id: ElementId,
    text: StyledText,
    allow_margin_drag: bool,
    on_down: Rc<dyn Fn(usize, &mut Window, &mut App)>,
    on_move: Rc<dyn Fn(usize, &mut Window, &mut App)>,
}

fn text_index_at(layout: &TextLayout, position: Point<Pixels>) -> usize {
    let raw = match layout.index_for_position(position) {
        Ok(index) | Err(index) => index,
    };
    let text = layout.text();
    let mut index = raw.min(text.len());
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

impl Element for SelectableText {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.text.request_layout(None, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Hitbox {
        self.text
            .prepaint(None, inspector_id, bounds, state, window, cx);
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        window.set_cursor_style(CursorStyle::IBeam, &hitbox);
        hitbox
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        hitbox: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.text
            .paint(None, inspector_id, bounds, state, &mut (), window, cx);
        let text_layout = self.text.layout().clone();

        {
            let hitbox = hitbox.clone();
            let text_layout = text_layout.clone();
            let on_down = self.on_down.clone();
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble
                    && event.button == MouseButton::Left
                    && hitbox.is_hovered(window)
                {
                    let index = text_index_at(&text_layout, event.position);
                    on_down(index, window, cx);
                    cx.stop_propagation();
                }
            });
        }

        {
            let hitbox = hitbox.clone();
            let on_move = self.on_move.clone();
            let allow_margin_drag = self.allow_margin_drag;
            let clipped = hitbox.bounds.intersect(&hitbox.content_mask.bounds);
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble
                    && event.pressed_button == Some(MouseButton::Left)
                    && (hitbox.is_hovered(window)
                        || (allow_margin_drag
                            && clipped.size.height > px(0.)
                            && event.position.y >= clipped.top()
                            && event.position.y <= clipped.bottom()
                            && event.position.x >= hitbox.content_mask.bounds.left()
                            && event.position.x <= hitbox.content_mask.bounds.right()))
                {
                    let index = text_index_at(&text_layout, event.position);
                    on_move(index, window, cx);
                }
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn selectable_rich_text(
    id: impl Into<ElementId>,
    spans: &[Span],
    style: RichStyle<'_>,
    on_down: impl Fn(usize, &mut Window, &mut App) + 'static,
    on_move: impl Fn(usize, &mut Window, &mut App) + 'static,
    _on_up: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    selectable_rich_text_with(id, spans, style, true, on_down, on_move)
}

#[allow(clippy::too_many_arguments)]
pub fn selectable_rich_text_with(
    id: impl Into<ElementId>,
    spans: &[Span],
    style: RichStyle<'_>,
    allow_margin_drag: bool,
    on_down: impl Fn(usize, &mut Window, &mut App) + 'static,
    on_move: impl Fn(usize, &mut Window, &mut App) + 'static,
) -> AnyElement {
    selectable_rich_text_impl(id, spans, style, allow_margin_drag, true, on_down, on_move)
}

pub fn selectable_rich_text_intrinsic(
    id: impl Into<ElementId>,
    spans: &[Span],
    style: RichStyle<'_>,
    on_down: impl Fn(usize, &mut Window, &mut App) + 'static,
    on_move: impl Fn(usize, &mut Window, &mut App) + 'static,
) -> AnyElement {
    selectable_rich_text_impl(id, spans, style, true, false, on_down, on_move)
}

#[allow(clippy::too_many_arguments)]
fn selectable_rich_text_impl(
    id: impl Into<ElementId>,
    spans: &[Span],
    style: RichStyle<'_>,
    allow_margin_drag: bool,
    full_width: bool,
    on_down: impl Fn(usize, &mut Window, &mut App) + 'static,
    on_move: impl Fn(usize, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let (text, runs) = runs_for_spans(spans, style);
    if text.is_empty() {
        return div().into_any_element();
    }
    let id: ElementId = id.into();
    let wrap_id = SharedString::from(format!("{id:?}-wrap"));
    let element = SelectableText {
        id,
        text: StyledText::new(text).with_runs(runs),
        allow_margin_drag,
        on_down: Rc::new(on_down),
        on_move: Rc::new(on_move),
    };
    let mut wrap = div()
        .id(wrap_id)
        .font_family(style.family)
        .text_size(px(style.size))
        .line_height(px(style.line))
        .text_color(style.color);
    wrap = if full_width {
        wrap.w_full()
    } else {
        wrap.whitespace_nowrap()
    };
    wrap.child(element).into_any_element()
}

pub fn syntax_color(kind: SyntaxKind, palette: &Palette) -> Hsla {
    let dark = palette.reading_bg.l < 0.4;
    match (kind, dark) {
        (SyntaxKind::Comment, _) => {
            if dark {
                rgb(0x7E8A84).into()
            } else {
                rgb(0x8A8379).into()
            }
        }
        (SyntaxKind::Keyword, true) => rgb(0xDCA3C7).into(),
        (SyntaxKind::Keyword, false) => rgb(0x9C417B).into(),
        (SyntaxKind::String, true) => rgb(0x9ED4A8).into(),
        (SyntaxKind::String, false) => rgb(0x2F7D50).into(),
        (SyntaxKind::Number, true) => rgb(0xE9C184).into(),
        (SyntaxKind::Number, false) => rgb(0xA8642D).into(),
        (SyntaxKind::Function, true) => rgb(0x91C3ED).into(),
        (SyntaxKind::Function, false) => rgb(0x2D6399).into(),
        (SyntaxKind::Type, true) => rgb(0xE1C491).into(),
        (SyntaxKind::Type, false) => rgb(0x8A5E2D).into(),
        (SyntaxKind::Macro, true) => rgb(0xC8A9E8).into(),
        (SyntaxKind::Macro, false) => rgb(0x6F57A2).into(),
        (SyntaxKind::Attribute, true) => rgb(0x82D5C1).into(),
        (SyntaxKind::Attribute, false) => rgb(0x1E7B68).into(),
        (SyntaxKind::Punctuation, _) => {
            if dark {
                rgb(0xAAA69E).into()
            } else {
                rgb(0x6F6960).into()
            }
        }
        (SyntaxKind::Plain, _) => palette.reading_text,
    }
}

pub struct CodeSelection {
    pub selected: Option<Range<usize>>,
    pub on_down: Rc<dyn Fn(usize, &mut Window, &mut App)>,
    pub on_move: Rc<dyn Fn(usize, &mut Window, &mut App)>,
}

#[derive(Clone)]
pub struct CodeBlockOptions {
    pub scale: f32,
    pub scroll_handle: Option<ScrollHandle>,
}

impl Default for CodeBlockOptions {
    fn default() -> Self {
        Self {
            scale: 1.0,
            scroll_handle: None,
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn code_block(
    id: SharedString,
    lang: Option<&str>,
    code: &str,
    spans: &[Span],
    font_size: f32,
    palette: &Palette,
    matcher: Option<&SearchMatcher>,
    selection: Option<CodeSelection>,
    options: CodeBlockOptions,
) -> Div {
    let scale = options.scale.max(0.25);
    let line_height = (font_size * 1.58).max(14.0 * scale);
    let selected = selection
        .as_ref()
        .and_then(|selection| selection.selected.clone());
    let style = RichStyle {
        palette,
        family: MONO,
        size: font_size,
        line: line_height,
        color: palette.reading_text,
        matcher,
        selection: None,
        bold_all: false,
    };
    let (text, runs) = runs_for_spans(spans, style.with_selection(selected.clone()));
    let lines = code.lines().count().max(1);
    let width = format!("{}", lines).len().max(2);
    let gutter = (1..=lines)
        .map(|line| format!("{line:>width$}"))
        .collect::<Vec<_>>()
        .join("\n");
    let language = language_label(lang);
    let copy_text = text.clone();
    let scroll_id = SharedString::from(format!("code-scroll-{id}"));

    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .h(px(32. * scale))
        .px(px(12. * scale))
        .border_b_1()
        .border_color(palette.border)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8. * scale))
                .text_size(px(11. * scale))
                .font_family(MONO)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.muted)
                .child(language)
                .child(
                    div()
                        .text_size(px(10.5 * scale))
                        .text_color(palette.muted.opacity(0.75))
                        .child(format!("{lines} {}", tr("стр.", "lines"))),
                ),
        )
        .child(
            div()
                .id(SharedString::from(format!("copy-code-{id}")))
                .flex()
                .items_center()
                .gap(px(4. * scale))
                .h(px(22. * scale))
                .px(px(8. * scale))
                .rounded(px(3. * scale))
                .cursor_pointer()
                .text_size(px(11. * scale))
                .text_color(palette.muted)
                .hover(|style| style.bg(palette.hover).text_color(palette.text))
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
                })
                .child(tr("Копировать", "Copy")),
        );

    let mut scroll_area = div()
        .id(scroll_id)
        .w_full()
        .flex()
        .flex_row()
        .items_start()
        .overflow_x_scroll();
    if let Some(handle) = options.scroll_handle.as_ref() {
        scroll_area = scroll_area.track_scroll(handle);
    }

    div()
        .w_full()
        .mb(px(14. * scale))
        .rounded(px(6. * scale))
        .bg(palette.code_bg)
        .border_1()
        .border_color(palette.border)
        .overflow_hidden()
        .child(header)
        .child(
            scroll_area.child(
                div()
                    .flex()
                    .flex_row()
                    .flex_none()
                    .items_start()
                    .min_w(relative(1.0))
                    .p(px(12. * scale))
                    .font_family(MONO)
                    .text_size(px(font_size))
                    .line_height(px(line_height))
                    .text_color(palette.reading_text)
                    .child(
                        div()
                            .flex_none()
                            .pr(px(14. * scale))
                            .mr(px(12. * scale))
                            .border_r_1()
                            .border_color(palette.border)
                            .text_color(palette.muted.opacity(0.65))
                            .whitespace_nowrap()
                            .child(gutter),
                    )
                    .child({
                        let rendered: AnyElement = if let Some(selection) = selection {
                            let down = selection.on_down;
                            let moved = selection.on_move;
                            selectable_rich_text_intrinsic(
                                SharedString::from(format!("code-select-{id}")),
                                spans,
                                style.with_selection(selected),
                                move |index, window, cx| down(index, window, cx),
                                move |index, window, cx| moved(index, window, cx),
                            )
                        } else {
                            div()
                                .child(StyledText::new(text).with_runs(runs))
                                .into_any_element()
                        };
                        div().flex_none().whitespace_nowrap().child(rendered)
                    }),
            ),
        )
}

fn language_label(lang: Option<&str>) -> String {
    let Some(lang) = lang else {
        return tr("КОД", "CODE").to_string();
    };
    match lang.to_lowercase().as_str() {
        "rs" | "rust" => "RUST".to_string(),
        "py" | "python" => "PYTHON".to_string(),
        "js" | "mjs" | "cjs" | "javascript" => "JAVASCRIPT".to_string(),
        "ts" | "mts" | "cts" | "typescript" => "TYPESCRIPT".to_string(),
        "tsx" => "TSX".to_string(),
        "jsx" => "JSX".to_string(),
        "cpp" | "cxx" | "cc" | "hpp" => "C++".to_string(),
        "cs" | "csharp" => "C#".to_string(),
        "kt" | "kts" | "kotlin" => "KOTLIN".to_string(),
        "go" | "golang" => "GO".to_string(),
        "rb" | "ruby" => "RUBY".to_string(),
        "sh" | "bash" | "zsh" | "shell" => "SHELL".to_string(),
        "md" | "markdown" => "MARKDOWN".to_string(),
        "html" | "htm" => "HTML".to_string(),
        "css" => "CSS".to_string(),
        "json" => "JSON".to_string(),
        "yaml" | "yml" => "YAML".to_string(),
        "toml" => "TOML".to_string(),
        "xml" => "XML".to_string(),
        other => other.to_uppercase(),
    }
}

/// Renders a table with plain, non-selectable cells.
#[allow(dead_code)]
pub fn table_block(
    header: &[String],
    rows: &[Vec<String>],
    palette: &Palette,
    width: f32,
) -> gpui::Stateful<Div> {
    table_block_with(header, rows, palette, width, 1.0, |_, _, text, _| {
        div().child(text.to_string()).into_any_element()
    })
}

pub fn table_block_with<F>(
    header: &[String],
    rows: &[Vec<String>],
    palette: &Palette,
    width: f32,
    doc_scale: f32,
    mut render_cell: F,
) -> gpui::Stateful<Div>
where
    F: FnMut(usize, usize, &str, bool) -> AnyElement,
{
    let doc_scale = doc_scale.max(0.25);
    let columns = rows
        .iter()
        .map(Vec::len)
        .chain(std::iter::once(header.len()))
        .max()
        .unwrap_or(0)
        .max(1);
    let cell_width =
        ((width - 4.0 * doc_scale) / columns as f32).clamp(110.0 * doc_scale, 580.0 * doc_scale);
    let table_width = cell_width * columns as f32;
    let mut table = div()
        .flex()
        .flex_col()
        .w(px(table_width))
        .flex_none()
        .rounded(px(6. * doc_scale))
        .border_1()
        .border_color(palette.border)
        .overflow_hidden();
    if !header.is_empty() {
        table = table.child(table_row_with(
            header,
            0,
            columns,
            palette,
            true,
            cell_width,
            doc_scale,
            &mut render_cell,
        ));
    }
    for (row_index, row) in rows.iter().enumerate() {
        table = table.child(table_row_with(
            row,
            row_index + 1,
            columns,
            palette,
            false,
            cell_width,
            doc_scale,
            &mut render_cell,
        ));
    }
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    header.hash(&mut hasher);
    rows.len().hash(&mut hasher);
    let id = format!("table-scroll-{:x}", hasher.finish());
    div()
        .id(id)
        .w_full()
        .mb(px(15. * doc_scale))
        .overflow_x_scroll()
        .child(table)
}

#[allow(clippy::too_many_arguments)]
fn table_row_with<F>(
    cells: &[String],
    row_index: usize,
    columns: usize,
    palette: &Palette,
    header: bool,
    cell_width: f32,
    doc_scale: f32,
    render_cell: &mut F,
) -> Div
where
    F: FnMut(usize, usize, &str, bool) -> AnyElement,
{
    let mut row = div().flex().items_stretch().bg(if header {
        palette.surface_soft
    } else {
        palette.reading_bg
    });
    for column in 0..columns {
        let text = cells.get(column).cloned().unwrap_or_default();
        let content = render_cell(row_index, column, &text, header);
        row = row.child(
            div()
                .flex_none()
                .w(px(cell_width))
                .px(px(10. * doc_scale))
                .py(px(8. * doc_scale))
                .border_r_1()
                .border_b_1()
                .border_color(palette.border)
                .text_size(px(13.5 * doc_scale))
                .line_height(px(19. * doc_scale))
                .text_color(if header {
                    palette.text
                } else {
                    palette.reading_text
                })
                .font_weight(if header {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .child(content),
        );
    }
    row
}

pub fn image_block(
    path: &std::path::Path,
    caption: Option<&str>,
    width: Option<u32>,
    height: Option<u32>,
    palette: &Palette,
    max_width: f32,
    doc_scale: f32,
) -> Div {
    let doc_scale = doc_scale.max(0.25);
    let (source_w, source_h) = width
        .zip(height)
        .or_else(|| image::image_dimensions(path).ok())
        .unwrap_or((800, 450));
    let base_max_w = (max_width / doc_scale).min(960.0);
    let base_max_h = 540.0;
    let base_fit = (base_max_w / source_w.max(1) as f32)
        .min(base_max_h / source_h.max(1) as f32)
        .min(1.0);
    let display_w = (source_w.max(1) as f32 * base_fit * doc_scale).max(80.0 * doc_scale);
    let display_h = (source_h.max(1) as f32 * base_fit * doc_scale).max(60.0 * doc_scale);
    let max_w = max_width.min(960.0 * doc_scale);
    let mut block = div()
        .w_full()
        .mb(px(18. * doc_scale))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(7. * doc_scale))
        .child(
            img(path.to_path_buf())
                .w(px(display_w))
                .h(px(display_h))
                .object_fit(ObjectFit::Contain)
                .rounded(px(6. * doc_scale))
                .border_1()
                .border_color(palette.border),
        );
    if let Some(caption) = caption.filter(|caption| !caption.trim().is_empty()) {
        block = block.child(
            div()
                .max_w(px(max_w))
                .text_center()
                .text_size(px(12.5 * doc_scale))
                .line_height(px(17.5 * doc_scale))
                .text_color(palette.muted)
                .child(caption.to_string()),
        );
    }
    block
}
