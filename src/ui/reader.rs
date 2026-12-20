//! Reader screen: fixed-page rendering and selection, flow text, slide fallback,
//! spreadsheet grids, contents/search/bookmark/settings panels, wheel zoom and
//! the UI/document pixel split.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, Bounds, ClickEvent, Context, DispatchPhase, Div, Element, ElementId, FontWeight,
    GlobalElementId, InspectorElementId, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent,
    ObjectFit, Pixels, Point, ScrollEvent, SharedString, Style, StyledImage, WeakEntity, Window,
    div, img, point, px as raw_px, relative, rgb, white,
};

use crate::ui::metrics::px as ui_px;

thread_local! {
    static DOCUMENT_PIXELS: Cell<bool> = const { Cell::new(false) };
}

struct DocumentPixelScope {
    previous: bool,
}

impl DocumentPixelScope {
    fn new() -> Self {
        let previous = DOCUMENT_PIXELS.with(|flag| {
            let previous = flag.get();
            flag.set(true);
            previous
        });
        Self { previous }
    }
}

impl Drop for DocumentPixelScope {
    fn drop(&mut self) {
        DOCUMENT_PIXELS.with(|flag| flag.set(self.previous));
    }
}

/// Chrome lengths scale with the interface preference; document lengths stay
/// fixed while a `DocumentPixelScope` is active.
fn px(value: f32) -> Pixels {
    if DOCUMENT_PIXELS.with(Cell::get) {
        raw_px(value)
    } else {
        ui_px(value)
    }
}

struct ReaderWheelCapture {
    entity: WeakEntity<IrisApp>,
    content_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    panel_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    search_open: bool,
}

impl Element for ReaderWheelCapture {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (window.request_layout(Style::default(), [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut gpui::App,
    ) -> Self::PrepaintState {
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        _cx: &mut gpui::App,
    ) {
        let entity = self.entity.clone();
        let content_bounds = self.content_bounds.clone();
        let panel_bounds = self.panel_bounds.clone();
        let search_open = self.search_open;
        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture {
                return;
            }
            if search_open {
                let in_panel = panel_bounds
                    .get()
                    .is_some_and(|bounds| bounds.contains(&event.position));
                if !in_panel {
                    cx.stop_propagation();
                }
                return;
            }
            let Some(bounds) = content_bounds.get() else {
                return;
            };
            if !bounds.contains(&event.position) {
                return;
            }
            let handled = entity
                .update(cx, |app, cx| app.on_reader_wheel(event, window, cx))
                .unwrap_or(false);
            if handled {
                cx.stop_propagation();
            }
        });
    }
}

use crate::app::{
    IrisApp, MAX_READER_ZOOM, MAX_SLIDE_LINES, MIN_READER_ZOOM, ReaderPanel, ReaderState,
    SPREAD_GAP, compute_progress, fixed_kind, fixed_page_count, flow_section_count, spread_count,
    spread_of_page, spread_pages, spread_step_page, spread_width,
};
use crate::doc::{Block, Content, FixedKind, FlowDoc, Section, Span};
use crate::i18n::{current, tr};
use crate::model::{Book, Bookmark, Format, ReaderSettings, SpreadMode};
use crate::search::SearchMatcher;
use crate::theme::{MONO, Palette, SERIF, ui_font};
use crate::ui::text::{
    CodeBlockOptions, CodeSelection, RichStyle, code_block, image_block, rich_text,
    selectable_rich_text_with, table_block_with,
};
use crate::ui::{
    ButtonKind, action_button, format_badge, icon_button, icons, quiet_icon_button, style,
};

const HEADER_HEIGHT: f32 = 62.0;
const FOOTER_HEIGHT: f32 = 48.0;
const PANEL_WIDTH: f32 = 396.0;

type PageBoundsList = Rc<RefCell<Vec<(usize, Bounds<Pixels>)>>>;

pub(crate) fn render_reader(
    app: &mut IrisApp,
    panel_progress: f32,
    window: &mut Window,
    cx: &mut Context<IrisApp>,
) -> AnyElement {
    let palette = app.palette();

    app.flush_gpu_image_drops(window);

    if app.reader.is_none() {
        return render_loading(app, &palette, cx);
    }

    if let Some(reader) = app.reader.as_mut() {
        reader.scale_factor = window.scale_factor().clamp(1.0, 4.0);
        reader.viewport_size = window.viewport_size();
    }

    app.reconcile_layout_after_resize(window, cx);
    app.sync_flow_section_heights(window.viewport_size().width.as_f32());
    app.sync_source_code_scrolls();

    if app
        .reader
        .as_ref()
        .is_some_and(|reader| fixed_kind(&reader.doc).is_some_and(|kind| kind != FixedKind::Slides))
    {
        app.ensure_page_image(cx);
        app.ensure_page_words(cx);
        app.ensure_page_links(cx);
    }

    if let Some(reader) = app.reader.as_mut()
        && !reader.restored
        && let Some(fraction) = reader.pending_scroll
    {
        let max = reader.scroll.max_offset().y;
        if max > px(0.) {
            let x = reader.scroll.offset().x;
            reader
                .scroll
                .set_offset(point(x, -max * fraction.clamp(0.0, 1.0)));
            reader.restored = true;
        }
    }

    let Some(reader) = app.reader.as_ref() else {
        return render_loading(app, &palette, cx);
    };
    let settings = &app.library.settings;
    let book = app.book_by_id(reader.book_id);
    let title = book
        .map(|book| book.title.as_str())
        .filter(|title| !title.trim().is_empty())
        .unwrap_or_else(|| tr("Без названия", "Untitled"));
    let author = book.map(|book| book.author.as_str()).unwrap_or("");
    let format = book.map(|book| book.format).unwrap_or(Format::Txt);
    let bookmarks: &[Bookmark] = book.map(|book| book.bookmarks.as_slice()).unwrap_or(&[]);
    let spread_mode = if reader.presentation {
        SpreadMode::Single
    } else {
        reader.spread
    };
    let progress = compute_progress(reader, spread_mode).0;
    let panel = reader.panel;
    let blocked = panel != ReaderPanel::None || app.settings_open || app.book_menu.is_some();

    let presentation = reader.presentation;
    let subtitle = reader_subtitle(reader, author, format);
    let header = (!presentation).then(|| {
        render_header(
            &palette, title, &subtitle, format, panel, bookmarks, reader, cx,
        )
    });

    let content_bounds = Rc::new(Cell::new(None::<Bounds<Pixels>>));
    let content: AnyElement = {
        let _document_pixels = DocumentPixelScope::new();
        match &reader.doc.content {
            Content::Flow(flow) => render_flow(
                app,
                reader,
                flow,
                settings,
                &palette,
                matcher_of(reader),
                title,
                author,
                window.viewport_size().width.as_f32(),
                blocked,
                cx,
            ),
            Content::Fixed(fixed) if settings.continuous && !presentation => {
                render_fixed_continuous(reader, fixed, &palette, window, spread_mode, cx)
            }
            Content::Fixed(fixed) => render_fixed(reader, fixed, &palette, window, spread_mode, cx),
            Content::Sheets(sheets) => render_sheets(
                reader,
                sheets,
                &palette,
                window.viewport_size().width.as_f32(),
                cx,
            ),
        }
    };

    let bounds_for_layout = content_bounds.clone();
    let content = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.))
        .w_full()
        .overflow_hidden()
        .on_children_prepainted(move |children, _, _| {
            bounds_for_layout.set(children.first().copied());
        })
        .child(content);
    let footer =
        (!presentation).then(|| render_footer(reader, &palette, progress, settings, blocked, cx));
    let pan_bounds = content_bounds.clone();

    let mut root = div()
        .relative()
        .flex()
        .flex_col()
        .size_full()
        .bg(if presentation {
            rgb(0x0B0C0E).into()
        } else {
            palette.reading_bg
        })
        .text_color(palette.reading_text)
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, _, window, cx| this.finish_all_selections(window, cx)),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                if pan_bounds
                    .get()
                    .is_some_and(|bounds| bounds.contains(&event.position))
                {
                    this.begin_reader_pan(event.position, cx);
                }
            }),
        )
        .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
            if event.pressed_button == Some(MouseButton::Right) {
                this.update_reader_pan(event.position, window, cx);
            } else if this
                .reader
                .as_ref()
                .is_some_and(|reader| reader.pan.is_some())
            {
                this.finish_reader_pan(cx);
            }
        }))
        .on_mouse_up(
            MouseButton::Right,
            cx.listener(|this, _, _, cx| this.finish_reader_pan(cx)),
        );
    if let Some(header) = header {
        root = root.child(header);
    }
    root = root.child(content);
    if let Some(footer) = footer {
        root = root.child(footer);
    }
    let panel_bounds = Rc::new(Cell::new(None::<Bounds<Pixels>>));
    root = root.child(
        ReaderWheelCapture {
            entity: cx.entity().downgrade(),
            content_bounds: content_bounds.clone(),
            panel_bounds: panel_bounds.clone(),
            search_open: !presentation && panel == ReaderPanel::Search,
        }
        .into_any_element(),
    );

    let display_panel = app.reader_panel_display;
    if !presentation && display_panel != ReaderPanel::None && panel_progress > 0.001 {
        root = root.child(render_panel(
            app,
            reader,
            display_panel,
            panel_progress,
            panel != ReaderPanel::None,
            &palette,
            bookmarks,
            panel_bounds,
            cx,
        ));
    }
    root.into_any_element()
}

fn render_loading(app: &mut IrisApp, palette: &Palette, cx: &mut Context<IrisApp>) -> AnyElement {
    let book = app.loading_book.and_then(|id| app.book_by_id(id));
    let title = book
        .map(|book| book.title.clone())
        .unwrap_or_else(|| tr("Открываю книгу", "Opening book").to_string());
    let author = book.map(|book| book.author.clone()).unwrap_or_default();
    let format = book.map(|book| book.format).unwrap_or(Format::Txt);
    let header = div()
        .flex()
        .items_center()
        .gap(px(10.))
        .h(px(HEADER_HEIGHT))
        .px(px(18.))
        .border_b(px(style::STROKE))
        .border_color(palette.border_strong)
        .bg(palette.surface)
        .child(icon_button(
            "loading-back",
            icons::ARROW_LEFT,
            18.0,
            palette.text_soft,
            palette,
            cx.listener(|this, _, window, cx| this.back_to_library(window, cx)),
        ))
        .child(
            div()
                .flex_1()
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.text)
                .truncate()
                .child(title.clone()),
        );
    div()
        .flex()
        .flex_col()
        .size_full()
        .bg(palette.reading_bg)
        .child(header)
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(14.))
                .child(format_badge(format, false, palette))
                .child(
                    div()
                        .max_w(px(520.))
                        .text_center()
                        .font_family(ui_font())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(24.))
                        .line_height(px(33.))
                        .text_color(palette.text)
                        .child(title),
                )
                .child(
                    div()
                        .font_family(MONO)
                        .text_size(px(10.5))
                        .text_color(palette.text_soft)
                        .child(if author.trim().is_empty() {
                            tr("Подготавливаю документ…", "Preparing the document…").to_string()
                        } else {
                            match current() {
                                crate::i18n::Language::Ru => {
                                    format!("{author} · подготавливаю документ…")
                                }
                                crate::i18n::Language::En => {
                                    format!("{author} · preparing the document…")
                                }
                            }
                        }),
                )
                .child(
                    div()
                        .mt(px(8.))
                        .w(px(180.))
                        .h(px(5.))
                        .rounded(px(2.))
                        .border(px(style::STROKE))
                        .border_color(palette.border_strong)
                        .bg(palette.surface_soft)
                        .child(
                            div()
                                .h_full()
                                .rounded(px(1.))
                                .w(relative(0.45))
                                .bg(palette.accent),
                        ),
                ),
        )
        .into_any_element()
}

fn matcher_of(reader: &ReaderState) -> Option<&SearchMatcher> {
    reader.search_matcher.as_ref()
}

fn percent(progress: f32) -> i32 {
    (progress.clamp(0.0, 1.0) * 100.0).round() as i32
}

fn plural_pages(count: usize) -> String {
    current().count(count, "страница", "страницы", "страниц", "page", "pages")
}

fn plural_slides(count: usize) -> String {
    current().count(count, "слайд", "слайда", "слайдов", "slide", "slides")
}

fn plural_sheets(count: usize) -> String {
    current().count(count, "лист", "листа", "листов", "sheet", "sheets")
}

fn plural_sections(count: usize) -> String {
    current().count(
        count,
        "раздел",
        "раздела",
        "разделов",
        "section",
        "sections",
    )
}

fn reader_subtitle(reader: &ReaderState, author: &str, format: Format) -> String {
    let facts = match &reader.doc.content {
        Content::Fixed(fixed) => match fixed.kind {
            FixedKind::Slides => plural_slides(fixed.page_count),
            _ => plural_pages(fixed.page_count),
        },
        Content::Sheets(sheets) => plural_sheets(sheets.sheets.len()),
        Content::Flow(flow) => plural_sections(flow.sections.len()),
    };
    if author.trim().is_empty() {
        format!("{} · {}", format.label(current()), facts)
    } else {
        format!("{author} · {}", facts)
    }
}

#[allow(clippy::too_many_arguments)]
fn render_header(
    palette: &Palette,
    title: &str,
    subtitle: &str,
    _format: Format,
    panel: ReaderPanel,
    bookmarks: &[Bookmark],
    reader: &ReaderState,
    cx: &mut Context<IrisApp>,
) -> Div {
    let current_is_bookmarked = bookmark_exists_here(reader, bookmarks);

    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .h(px(HEADER_HEIGHT))
        .flex_none()
        .px(px(18.))
        .border_b(px(style::STROKE))
        .border_color(palette.border_strong)
        .bg(palette.surface)
        .child(icon_button(
            "reader-back",
            icons::ARROW_LEFT,
            18.0,
            palette.text_soft,
            palette,
            cx.listener(|this, _, window, cx| this.back_to_library(window, cx)),
        ))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.))
                .gap(px(1.))
                .child(
                    div()
                        .text_size(px(13.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.text)
                        .truncate()
                        .child(title.to_string()),
                )
                .child(
                    div()
                        .font_family(MONO)
                        .text_size(px(10.5))
                        .text_color(palette.muted)
                        .truncate()
                        .child(subtitle.to_string()),
                ),
        )
        .when(matches!(reader.doc.content, Content::Fixed(_)), |bar| {
            bar.child(reader_action_icon(
                "reader-presentation",
                icons::PRESENTATION,
                false,
                palette,
                cx.listener(|this, _, window, cx| this.enter_presentation(window, cx)),
            ))
        })
        .child(reader_action_icon(
            "reader-search",
            icons::SEARCH,
            panel == ReaderPanel::Search,
            palette,
            cx.listener(|this, _, window, cx| this.open_panel(ReaderPanel::Search, window, cx)),
        ))
        .child(reader_action_icon(
            "reader-bookmark",
            if current_is_bookmarked {
                icons::BOOKMARK_FILLED
            } else {
                icons::BOOKMARK
            },
            panel == ReaderPanel::Bookmarks,
            palette,
            cx.listener(|this, _, window, cx| this.open_panel(ReaderPanel::Bookmarks, window, cx)),
        ))
        .child(reader_action_icon(
            "reader-contents",
            icons::LIST,
            panel == ReaderPanel::Contents,
            palette,
            cx.listener(|this, _, window, cx| this.open_panel(ReaderPanel::Contents, window, cx)),
        ))
        .when(matches!(reader.doc.content, Content::Fixed(_)), |bar| {
            bar.child(reader_action_icon(
                "reader-settings",
                icons::SETTINGS,
                panel == ReaderPanel::Settings,
                palette,
                cx.listener(|this, _, window, cx| {
                    this.open_panel(ReaderPanel::Settings, window, cx)
                }),
            ))
        })
}

fn reader_action_icon(
    id: impl Into<ElementId>,
    icon: &'static [u8],
    active: bool,
    palette: &Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<Div> {
    let (bg, fg, hover) = if active {
        (palette.accent, palette.on_accent, palette.accent_hover)
    } else {
        (palette.surface, palette.text_soft, palette.accent_soft)
    };
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(style::ICON_BUTTON_SIZE))
        .rounded(px(style::RADIUS_CONTROL))
        .border(px(style::STROKE_STRONG))
        .border_color(palette.border_strong)
        .cursor_pointer()
        .bg(bg)
        .hover(move |style| style.bg(hover))
        .on_click(on_click)
        .child(crate::ui::icon(icon, 17.0, fg))
}

fn bookmark_exists_here(reader: &ReaderState, bookmarks: &[Bookmark]) -> bool {
    match &reader.doc.content {
        Content::Fixed(_) => bookmarks
            .iter()
            .any(|bookmark| bookmark.page == reader.page),
        Content::Sheets(_) => bookmarks
            .iter()
            .any(|bookmark| bookmark.section == reader.sheet_index),
        Content::Flow(_) => {
            let section = reader
                .scroll
                .top_item()
                .min(flow_section_count(&reader.doc).saturating_sub(1));
            bookmarks.iter().any(|bookmark| bookmark.section == section)
        }
    }
}

fn bookmark_at<'a>(reader: &ReaderState, bookmarks: &'a [Bookmark]) -> Option<&'a Bookmark> {
    match &reader.doc.content {
        Content::Fixed(_) => bookmarks
            .iter()
            .find(|bookmark| bookmark.page == reader.page),
        Content::Sheets(_) => bookmarks
            .iter()
            .find(|bookmark| bookmark.section == reader.sheet_index),
        Content::Flow(_) => {
            let section = reader
                .scroll
                .top_item()
                .min(flow_section_count(&reader.doc).saturating_sub(1));
            bookmarks
                .iter()
                .find(|bookmark| bookmark.section == section)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_flow(
    app: &IrisApp,
    reader: &ReaderState,
    flow: &FlowDoc,
    settings: &ReaderSettings,
    palette: &Palette,
    matcher: Option<&SearchMatcher>,
    doc_title: &str,
    doc_author: &str,
    viewport_width: f32,
    blocked: bool,
    cx: &mut Context<IrisApp>,
) -> AnyElement {
    let doc_format = reader.doc.format;
    let doc_scale = if doc_format == Format::Markdown {
        reader.zoom.clamp(MIN_READER_ZOOM, MAX_READER_ZOOM)
    } else {
        1.0
    };
    let column_width =
        crate::app::flow_column_width(settings, doc_format, reader.zoom, viewport_width);
    let frame_w = if doc_format == Format::Markdown {
        IrisApp::snap_centered_frame_dim(
            viewport_width.max(320.0),
            column_width + 48.0 * doc_scale,
            column_width,
            reader.scale_factor,
        )
    } else {
        viewport_width.max(320.0)
    };

    let mut scroll = div()
        .id("flow-scroll")
        .flex_1()
        .min_h(px(0.))
        .flex()
        .flex_col()
        .overflow_scroll()
        .track_scroll(&reader.scroll)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, window, cx| {
                this.focus_handle.focus(window, cx);
                this.clear_text_selection(cx);
            }),
        )
        .on_scroll(cx.listener(|this, _, _, cx| {
            this.sync_progress();
            cx.notify();
        }))
        .w_full()
        .pb(px(64. * doc_scale));

    let virtualize = flow.sections.len() > crate::app::FLOW_VIRTUALIZE_THRESHOLD
        && reader.flow_heights_measured
        && reader.flow_section_heights.len() == flow.sections.len();
    let (vis_start, vis_end) = if virtualize {
        let scroll_y = (-reader.scroll.offset().y.as_f32()).max(0.0);
        let viewport_h = reader.viewport_size.height.as_f32().max(280.0);
        crate::app::flow_visible_window(&reader.flow_section_heights, scroll_y, viewport_h)
    } else {
        (0, flow.sections.len().saturating_sub(1))
    };

    if !virtualize || vis_start == 0 {
        let book = app.book_by_id(reader.book_id);
        let first_section = &flow.sections[0];
        let mut first_blocks: Vec<AnyElement> = vec![render_doc_header(
            doc_title,
            doc_author,
            book,
            &reader.doc,
            palette,
            column_width,
            doc_scale,
        )];
        for (block_index, block) in first_section.blocks.iter().enumerate() {
            first_blocks.push(render_block(
                block,
                0,
                block_index,
                settings,
                palette,
                matcher,
                column_width,
                doc_scale,
                reader,
                cx,
            ));
        }

        scroll = scroll.child(
            div()
                .id("flow-section-0")
                .w(px(frame_w))
                .flex_none()
                .flex()
                .flex_col()
                .items_center()
                .pt(px(26. * doc_scale))
                .child(
                    div()
                        .w(px(column_width))
                        .flex()
                        .flex_col()
                        .children(first_blocks),
                ),
        );
    } else {
        scroll = scroll.child(
            div()
                .id("flow-section-0")
                .w(px(frame_w))
                .flex_none()
                .h(px(reader.flow_section_heights[0])),
        );
    }

    for (section_index, section) in flow.sections.iter().enumerate().skip(1) {
        if !virtualize || (section_index >= vis_start && section_index <= vis_end) {
            scroll = scroll.child(render_section(
                section,
                section_index,
                settings,
                palette,
                matcher,
                column_width,
                frame_w,
                doc_scale,
                reader,
                cx,
            ));
        } else {
            scroll = scroll.child(
                div()
                    .id(SharedString::from(format!("flow-section-{section_index}")))
                    .w(px(frame_w))
                    .flex_none()
                    .h(px(reader.flow_section_heights[section_index])),
            );
        }
    }

    let mut wrapper = div()
        .relative()
        .flex()
        .flex_1()
        .min_h(px(0.))
        .w_full()
        .child(scroll);

    if doc_format == Format::Source {
        let visible_code_handles: Vec<gpui::ScrollHandle> = reader
            .code_scrolls
            .iter()
            .filter(|&(&(si, _), _)| !virtualize || (si >= vis_start && si <= vis_end))
            .map(|(_, h)| h.clone())
            .collect();
        if !visible_code_handles.is_empty() {
            let inset_x = ((viewport_width - column_width) * 0.5 + 4.0).max(12.0);
            wrapper = wrapper.child(crate::ui::scrollbar::horizontal_content_scrollbar(
                crate::ui::scrollbar::HorizontalScrollTarget::Source {
                    handles: visible_code_handles,
                    entity: cx.entity().downgrade(),
                },
                reader.hscroll_drag.clone(),
                *palette,
                inset_x,
                blocked,
            ));
        }
    } else if doc_format == Format::Markdown {
        wrapper = wrapper.child(crate::ui::scrollbar::horizontal_content_scrollbar(
            crate::ui::scrollbar::HorizontalScrollTarget::Flow(reader.scroll.clone()),
            reader.hscroll_drag.clone(),
            *palette,
            16.0,
            blocked,
        ));
    }

    wrapper.into_any_element()
}

fn render_doc_header(
    title: &str,
    author: &str,
    book: Option<&Book>,
    doc: &crate::doc::Document,
    palette: &Palette,
    column_width: f32,
    doc_scale: f32,
) -> AnyElement {
    let format = book.map(|book| book.format).unwrap_or(doc.format);
    let facts = match &doc.content {
        Content::Flow(flow) => plural_sections(flow.sections.len()),
        Content::Fixed(fixed) if fixed.kind == FixedKind::Slides => plural_slides(fixed.page_count),
        Content::Fixed(fixed) => plural_pages(fixed.page_count),
        Content::Sheets(sheets) => plural_sheets(sheets.sheets.len()),
    };
    let badge = if (doc_scale - 1.0).abs() < 0.001 {
        format_badge(format, false, palette)
    } else {
        let color: gpui::Hsla = rgb(format.color()).into();
        div()
            .self_start()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .h(px(21. * doc_scale))
            .px(px(8. * doc_scale))
            .rounded_full()
            .bg(color)
            .text_size(px(9.5 * doc_scale))
            .font_weight(FontWeight::BOLD)
            .text_color(white())
            .child(format.badge())
    };
    let is_markdown = doc.format == Format::Markdown;
    let meta_size = if is_markdown { 11.5 } else { 10.5 };
    let title_size = if is_markdown { 23.0 } else { 34.0 };
    let title_line = if is_markdown { 29.0 } else { 42.0 };
    let author_size = if is_markdown { 13.5 } else { 14.5 };
    let mut meta = div()
        .flex()
        .items_center()
        .gap(px(9. * doc_scale))
        .child(badge)
        .child(
            div()
                .text_size(px(meta_size * doc_scale))
                .font_family(ui_font())
                .text_color(palette.reading_muted)
                .child(facts),
        );
    if let Some(book) = book {
        meta = meta.child(
            div()
                .text_size(px(meta_size * doc_scale))
                .text_color(palette.reading_muted)
                .child(format!(
                    "· {}",
                    crate::model::human_size_for(book.size, current())
                )),
        );
    }
    div()
        .w(px(column_width))
        .flex()
        .flex_col()
        .gap(px((if is_markdown { 8.0 } else { 10.0 }) * doc_scale))
        .pb(px((if is_markdown { 18.0 } else { 26.0 }) * doc_scale))
        .child(meta)
        .child(
            div()
                .w_full()
                .font_family(SERIF)
                .font_weight(FontWeight::BOLD)
                .text_size(px(title_size * doc_scale))
                .line_height(px(title_line * doc_scale))
                .text_color(palette.reading_text)
                .child(title.to_string()),
        )
        .children((!author.trim().is_empty()).then(|| {
            div()
                .text_size(px(author_size * doc_scale))
                .text_color(palette.reading_muted)
                .child(author.to_string())
        }))
        .child(
            div()
                .mt(px(6. * doc_scale))
                .h(px((1.0 * doc_scale).max(1.0)))
                .w_full()
                .bg(palette.border),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_section(
    section: &Section,
    section_index: usize,
    settings: &ReaderSettings,
    palette: &Palette,
    matcher: Option<&SearchMatcher>,
    column_width: f32,
    frame_w: f32,
    doc_scale: f32,
    reader: &ReaderState,
    cx: &mut Context<IrisApp>,
) -> AnyElement {
    let mut blocks: Vec<AnyElement> = Vec::with_capacity(section.blocks.len());
    for (block_index, block) in section.blocks.iter().enumerate() {
        blocks.push(render_block(
            block,
            section_index,
            block_index,
            settings,
            palette,
            matcher,
            column_width,
            doc_scale,
            reader,
            cx,
        ));
    }
    div()
        .id(SharedString::from(format!("flow-section-{section_index}")))
        .w(px(frame_w))
        .flex_none()
        .flex()
        .flex_col()
        .items_center()
        .pt(px((if reader.doc.format == Format::Markdown {
            22.0
        } else {
            34.0
        }) * doc_scale))
        .child(div().w(px(column_width)).flex().flex_col().children(blocks))
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_block(
    block: &Block,
    section_index: usize,
    block_index: usize,
    settings: &ReaderSettings,
    palette: &Palette,
    matcher: Option<&SearchMatcher>,
    column_width: f32,
    doc_scale: f32,
    reader: &ReaderState,
    cx: &mut Context<IrisApp>,
) -> AnyElement {
    let is_markdown = reader.doc.format == Format::Markdown;
    let family = settings.font_family();
    let size = if is_markdown {
        crate::app::MARKDOWN_BASE_FONT_SIZE * doc_scale
    } else {
        settings.font_size * doc_scale
    };
    let line = if is_markdown {
        size * crate::app::MARKDOWN_LINE_HEIGHT
    } else {
        settings.line_px() * doc_scale
    };
    let key = crate::app::FlowKey {
        section: section_index,
        block: block_index,
        sub: 0,
    };
    let selected = crate::app::selected_flow_range(reader, key);
    let weak_down = cx.entity().downgrade();
    let weak_move = weak_down.clone();
    let key_down = key;
    let key_move = key;
    let on_down = move |offset: usize, window: &mut Window, cx: &mut gpui::App| {
        let _ = weak_down.update(cx, |app, cx| {
            app.focus_handle.focus(window, cx);
            app.begin_flow_selection(key_down, offset, cx);
        });
    };
    let on_move = move |offset: usize, window: &mut Window, cx: &mut gpui::App| {
        let _ = weak_move.update(cx, |app, cx| {
            app.extend_flow_selection(key_move, offset, cx);
            let _ = window;
        });
    };

    match block {
        Block::Heading { level, spans } => {
            let (heading_size, margin_top, margin_bottom) = if is_markdown {
                match level {
                    1 => (size * 1.45, 16.0 * doc_scale, 8.0 * doc_scale),
                    2 => (size * 1.26, 13.0 * doc_scale, 7.0 * doc_scale),
                    3 => (size * 1.13, 11.0 * doc_scale, 6.0 * doc_scale),
                    _ => (size * 1.03, 9.0 * doc_scale, 5.0 * doc_scale),
                }
            } else {
                match level {
                    1 => (size * 1.55, 16.0 * doc_scale, 9.0 * doc_scale),
                    2 => (size * 1.3, 14.0 * doc_scale, 8.0 * doc_scale),
                    3 => (size * 1.14, 12.0 * doc_scale, 7.0 * doc_scale),
                    _ => (size, 10.0 * doc_scale, 6.0 * doc_scale),
                }
            };
            div()
                .w_full()
                .mt(px(margin_top))
                .mb(px(margin_bottom))
                .child(crate::ui::text::selectable_rich_text(
                    SharedString::from(format!("flow-{section_index}-{block_index}")),
                    spans,
                    RichStyle {
                        palette,
                        family,
                        size: heading_size,
                        line: heading_size * 1.28,
                        color: palette.reading_text,
                        matcher,
                        selection: None,
                        bold_all: true,
                    }
                    .with_selection(selected.clone()),
                    on_down,
                    on_move,
                ))
                .into_any_element()
        }
        Block::Paragraph { spans } => div()
            .w_full()
            .mb(px(size * 0.72))
            .child(crate::ui::text::selectable_rich_text(
                SharedString::from(format!("flow-{section_index}-{block_index}")),
                spans,
                RichStyle::body(palette, family, size, line)
                    .with_matcher(matcher)
                    .with_selection(selected.clone()),
                on_down,
                on_move,
            ))
            .into_any_element(),
        Block::Quote { spans } => div()
            .w_full()
            .mb(px(size * 0.8))
            .flex()
            .items_stretch()
            .gap(px(14. * doc_scale))
            .child(
                div()
                    .flex_none()
                    .w(px((2.5 * doc_scale).max(1.0)))
                    .rounded_full()
                    .bg(palette.accent.opacity(0.5)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .child(crate::ui::text::selectable_rich_text(
                        SharedString::from(format!("flow-{section_index}-{block_index}")),
                        spans,
                        RichStyle::body(palette, family, size * 0.97, line)
                            .with_color(palette.reading_muted)
                            .with_matcher(matcher)
                            .with_selection(selected.clone()),
                        on_down,
                        on_move,
                    )),
            )
            .into_any_element(),
        Block::ListItem {
            depth,
            marker,
            spans,
        } => {
            let marker_width = (if marker.is_empty() { 14.0 } else { 24.0 }) * doc_scale;
            let indent = (*depth as f32) * 20.0 * doc_scale;
            div()
                .w_full()
                .mb(px(5. * doc_scale))
                .ml(px(indent))
                .flex()
                .items_start()
                .gap(px(7. * doc_scale))
                .child(
                    div()
                        .flex_none()
                        .w(px(marker_width))
                        .pt(px(1. * doc_scale))
                        .text_size(px(size * if is_markdown { 0.93 } else { 0.88 }))
                        .line_height(px(line))
                        .font_family(family)
                        .text_color(if marker.is_empty() {
                            palette.reading_muted.opacity(0.0)
                        } else {
                            palette.accent_text
                        })
                        .child(marker.clone()),
                )
                .child(crate::ui::text::selectable_rich_text(
                    SharedString::from(format!("flow-{section_index}-{block_index}")),
                    spans,
                    RichStyle::body(palette, family, size, line)
                        .with_matcher(matcher)
                        .with_selection(selected.clone()),
                    on_down,
                    on_move,
                ))
                .into_any_element()
        }
        Block::Code { lang, text, spans } => {
            let code_font_size = if reader.doc.format == Format::Source {
                settings.code_font_size.clamp(
                    crate::model::MIN_CODE_FONT_SIZE,
                    crate::model::MAX_CODE_FONT_SIZE,
                )
            } else if is_markdown {
                size * 0.93
            } else {
                (settings.font_size * 0.69).clamp(10.5, 14.5) * doc_scale
            };
            code_block(
                SharedString::from(format!("s{section_index}-b{block_index}")),
                lang.as_deref(),
                text,
                spans,
                code_font_size,
                palette,
                matcher,
                Some(CodeSelection {
                    selected,
                    on_down: Rc::new(on_down),
                    on_move: Rc::new(on_move),
                }),
                CodeBlockOptions {
                    scale: doc_scale,
                    scroll_handle: reader
                        .code_scrolls
                        .get(&(section_index, block_index))
                        .cloned(),
                },
            )
            .into_any_element()
        }
        Block::Table { header, rows } => table_block_with(
            header,
            rows,
            palette,
            column_width,
            doc_scale,
            |row_index, column, text, header| {
                const MAX_TABLE_COLUMNS: usize = 64;
                let sub = 1 + row_index * MAX_TABLE_COLUMNS + column;
                let cell_key = crate::app::FlowKey {
                    section: section_index,
                    block: block_index,
                    sub,
                };
                let cell_selected = crate::app::selected_flow_range(reader, cell_key);
                let (cell_size, cell_line) = if is_markdown {
                    (size * 0.93, size * 1.28)
                } else {
                    (size * 0.61, (size * 0.84).max(13.0 * doc_scale))
                };
                let style = RichStyle::body(palette, family, cell_size, cell_line)
                    .with_color(if header {
                        palette.text
                    } else {
                        palette.reading_text
                    })
                    .with_matcher(matcher)
                    .with_selection(cell_selected);
                let style = if header {
                    let mut style = style;
                    style.bold_all = true;
                    style
                } else {
                    style
                };
                let weak = cx.entity().downgrade();
                let weak_move = weak.clone();
                let key_down = cell_key;
                let key_move = cell_key;
                selectable_rich_text_with(
                    SharedString::from(format!(
                        "table-{section_index}-{block_index}-{row_index}-{column}"
                    )),
                    &[Span::text(text)],
                    style,
                    false,
                    move |offset, window, cx| {
                        let _ = weak.update(cx, |app, cx| {
                            app.focus_handle.focus(window, cx);
                            app.begin_flow_selection(key_down, offset, cx);
                        });
                    },
                    move |offset, window, cx| {
                        let _ = weak_move.update(cx, |app, cx| {
                            app.extend_flow_selection(key_move, offset, cx);
                            let _ = window;
                        });
                    },
                )
            },
        )
        .mb(px(6. * doc_scale))
        .into_any_element(),
        Block::Image {
            path,
            caption,
            width,
            height,
        } => image_block(
            path,
            caption.as_deref(),
            *width,
            *height,
            palette,
            column_width,
            doc_scale,
        )
        .into_any_element(),
        Block::Rule => div()
            .w_full()
            .my(px(18. * doc_scale))
            .flex()
            .justify_center()
            .child(
                div()
                    .w(px(64. * doc_scale))
                    .h(px((1.0 * doc_scale).max(1.0)))
                    .bg(palette.border_strong),
            )
            .into_any_element(),
    }
}

fn add_page_selection_overlay(
    mut page_el: Div,
    reader: &ReaderState,
    page: usize,
    display_w: f32,
    display_h: f32,
    palette: &Palette,
) -> Div {
    let Some(selection) = reader.page_selection else {
        return page_el;
    };
    let (start, end) = crate::app::ordered_page_points(selection);
    if page < start.page || page > end.page {
        return page_el;
    }
    let Some(words) = reader.page_words_cache.get(&page) else {
        return page_el;
    };
    if words.is_empty() || (!reader.page_dragged && selection.anchor == selection.focus) {
        return page_el;
    }
    let from = if page == start.page {
        start.word.min(words.len() - 1)
    } else {
        0
    };
    let to = if page == end.page {
        end.word.min(words.len() - 1)
    } else {
        words.len() - 1
    };
    if from > to {
        return page_el;
    }
    for word in words.iter().take(to + 1).skip(from) {
        page_el = page_el.child(
            div()
                .absolute()
                .left(px(word.rect.x * display_w))
                .top(px(word.rect.y * display_h))
                .w(px(word.rect.w * display_w))
                .h(px(word.rect.h * display_h))
                .bg(palette.selection)
                .opacity(0.55),
        );
    }
    page_el
}

fn add_page_link_overlay(
    mut page_el: Div,
    reader: &ReaderState,
    page: usize,
    display_w: f32,
    display_h: f32,
    palette: &Palette,
    cx: &mut Context<IrisApp>,
) -> Div {
    let Some(links) = reader.page_links_cache.get(&page) else {
        return page_el;
    };
    for (index, link) in links.iter().enumerate() {
        let rect = link.rect;
        if rect.w <= 0.0 || rect.h <= 0.0 {
            continue;
        }
        let target = link.target.clone();
        page_el = page_el.child(
            div()
                .id(SharedString::from(format!("page-link-{page}-{index}")))
                .absolute()
                .left(px(rect.x * display_w))
                .top(px(rect.y * display_h))
                .w(px(rect.w * display_w))
                .h(px(rect.h * display_h))
                .flex_none()
                .block_mouse_except_scroll()
                .cursor_pointer()
                .hover(|style| style.bg(palette.accent.opacity(0.14)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.activate_link_target(&target, window, cx);
                    }),
                ),
        );
    }
    page_el
}

fn wrap_selectable_page(
    page_index: usize,
    page_el: Div,
    has_words: bool,
    bounds_sink: Option<PageBoundsList>,
    out_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    cx: &mut Context<IrisApp>,
) -> Div {
    let prepaint_bounds = out_bounds.clone();
    let down_bounds = out_bounds;
    div()
        .relative()
        .flex_none()
        .when(has_words, |style| style.cursor_text())
        .on_children_prepainted(move |bounds, _, _| {
            let rect = bounds.first().copied();
            prepaint_bounds.set(rect);
            if let (Some(sink), Some(rect)) = (bounds_sink.as_ref(), rect) {
                let mut list = sink.borrow_mut();
                if let Some(entry) = list.iter_mut().find(|(p, _)| *p == page_index) {
                    entry.1 = rect;
                } else {
                    list.push((page_index, rect));
                }
            }
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                this.focus_handle.focus(window, cx);
                if let Some(bounds) = down_bounds.get() {
                    this.begin_page_selection(page_index, event.position, bounds, cx);
                }
            }),
        )
        .child(page_el)
}

fn pick_page_at(
    pages: &[(usize, Bounds<Pixels>)],
    position: Point<Pixels>,
) -> Option<(usize, Bounds<Pixels>)> {
    if let Some(hit) = pages
        .iter()
        .copied()
        .find(|(_, bounds)| bounds.contains(&position))
    {
        return Some(hit);
    }
    let distance = |bounds: Bounds<Pixels>| {
        let dx = if position.x < bounds.left() {
            (bounds.left() - position.x).as_f32()
        } else if position.x > bounds.right() {
            (position.x - bounds.right()).as_f32()
        } else {
            0.0
        };
        let dy = if position.y < bounds.top() {
            (bounds.top() - position.y).as_f32()
        } else if position.y > bounds.bottom() {
            (position.y - bounds.bottom()).as_f32()
        } else {
            0.0
        };
        dy.hypot(dx)
    };
    pages
        .iter()
        .copied()
        .min_by(|(_, a), (_, b)| distance(*a).total_cmp(&distance(*b)))
}

fn continuous_spacer_before(row: usize, step: f32, gap: f32) -> f32 {
    if row == 0 {
        0.0
    } else {
        (row as f32 * step - gap).max(0.0)
    }
}

fn continuous_spacer_after(rows: usize, window_end: usize, step: f32, gap: f32) -> f32 {
    if window_end >= rows {
        0.0
    } else {
        ((rows - window_end) as f32 * step - gap).max(0.0)
    }
}

#[allow(clippy::too_many_arguments)]
fn render_fixed_page_box(
    reader: &ReaderState,
    fixed: &crate::doc::FixedDoc,
    palette: &Palette,
    window: &Window,
    page_index: usize,
    display_w: f32,
    display_h: f32,
    continuous: bool,
    spread_mode: SpreadMode,
    bounds_sink: Option<PageBoundsList>,
    cx: &mut Context<IrisApp>,
) -> Div {
    let presentation = reader.presentation;
    let viewport = window.viewport_size();
    let (width_px, height_px) = IrisApp::page_render_dimensions(
        fixed,
        reader.zoom,
        reader.scale_factor,
        viewport,
        continuous,
        presentation,
        spread_mode,
    );
    let clip = if continuous {
        None
    } else {
        IrisApp::compute_clip_rect(
            fixed,
            reader.zoom,
            reader.scale_factor,
            viewport,
            reader.page_scroll.offset(),
            width_px,
            height_px,
            continuous,
            presentation,
            spread_mode,
            page_index,
            fixed.page_count,
        )
    };
    let key = crate::app::PageKey {
        page: page_index,
        width_px,
        height_px,
        clip,
    };

    let page_content: AnyElement = if !continuous
        && page_index == reader.page
        && let Some(error) = &reader.image_error
    {
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(12.))
            .p(px(24.))
            .text_center()
            .child(crate::ui::icon(icons::FILE_TEXT, 30.0, palette.danger))
            .child(
                div()
                    .max_w(px(460.))
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .text_color(palette.danger)
                    .child(error.clone()),
            )
            .child(action_button(
                "retry-page",
                tr("Повторить", "Retry"),
                None,
                ButtonKind::Secondary,
                palette,
                cx.listener(|this, _, _, cx| {
                    if let Some(reader) = this.reader.as_mut() {
                        let book_id = reader.book_id;
                        reader.image_error = None;
                        reader.last_page_key = None;
                        reader.last_secondary_page_key = None;
                        reader.failed_page_keys.clear();
                        this.pdf_scheduler.clear_failed(book_id);
                    }
                    this.ensure_page_image(cx);
                    cx.notify();
                }),
            ))
            .into_any_element()
    } else if let Some((render_img, resolved_clip)) = reader.page_cache.resolve_for_paint(key) {
        if let Some(c) = resolved_clip {
            let full_w = c.full_w.max(1) as f32;
            let full_h = c.full_h.max(1) as f32;
            let mut layer = div().relative().size_full();
            if let Some(bg_img) = reader.page_cache.resolve_full_background(page_index) {
                let fit = page_image_fit(&bg_img, display_w, display_h);
                layer = layer.child(img(bg_img).size_full().object_fit(fit));
            }
            let tile = div()
                .absolute()
                .left(px((c.left as f32 / full_w) * display_w))
                .top(px((c.top as f32 / full_h) * display_h))
                .w(px(((c.right - c.left).max(1) as f32 / full_w) * display_w))
                .h(px(((c.bottom - c.top).max(1) as f32 / full_h) * display_h));
            layer
                .child(tile.child(img(render_img).size_full().object_fit(ObjectFit::Fill)))
                .into_any_element()
        } else {
            let fit = page_image_fit(&render_img, display_w, display_h);
            img(render_img)
                .size_full()
                .object_fit(fit)
                .into_any_element()
        }
    } else if continuous {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(palette.surface_soft)
            .child(
                div()
                    .text_size(px(14.))
                    .font_family(ui_font())
                    .text_color(palette.muted)
                    .child(format!("{} {}", tr("Страница", "Page"), page_index + 1)),
            )
            .into_any_element()
    } else {
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.))
            .bg(palette.surface_soft)
            .child(crate::ui::icon(icons::FILE_TEXT, 28.0, palette.muted))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(palette.muted)
                    .child(tr("Подготавливаю страницу…", "Preparing the page…")),
            )
            .into_any_element()
    };

    let mut page = div()
        .relative()
        .w(px(display_w))
        .h(px(display_h))
        .flex_none()
        .bg(white())
        .overflow_hidden();
    if continuous {
        page = page.rounded_sm();
    } else if !presentation {
        page = page
            .rounded_sm()
            .shadow(crate::ui::style::soft_shadow(palette.border_strong));
    }
    let page = page.child(page_content);
    if presentation {
        return add_page_link_overlay(page, reader, page_index, display_w, display_h, palette, cx);
    }
    let page = add_page_selection_overlay(page, reader, page_index, display_w, display_h, palette);
    let page = add_page_link_overlay(page, reader, page_index, display_w, display_h, palette, cx);
    let has_words = reader
        .page_words_cache
        .get(&page_index)
        .is_some_and(|words| !words.is_empty());
    let out_bounds = Rc::new(Cell::new(None::<Bounds<Pixels>>));
    wrap_selectable_page(page_index, page, has_words, bounds_sink, out_bounds, cx)
}

fn render_fixed_continuous(
    reader: &ReaderState,
    fixed: &crate::doc::FixedDoc,
    palette: &Palette,
    window: &Window,
    spread_mode: SpreadMode,
    cx: &mut Context<IrisApp>,
) -> AnyElement {
    if fixed.kind == FixedKind::Slides {
        return render_slides_continuous(reader, fixed, palette, window, spread_mode, cx);
    }
    let viewport = window.viewport_size();
    let (page_w, page_h) =
        IrisApp::continuous_page_metrics(fixed, reader.zoom, window, spread_mode);
    let spread_w = spread_width(page_w, spread_mode);
    let frame_w = IrisApp::snap_centered_frame_dim(
        viewport.width.as_f32().max(320.0),
        spread_w + 36.0,
        spread_w,
        reader.scale_factor,
    );
    let (pad_y, gap_y) = IrisApp::continuous_spacing(reader.scale_factor);
    let page_count = fixed.page_count;
    let current = reader.page.min(page_count.saturating_sub(1));
    let current_row = spread_of_page(current, spread_mode);
    let rows = spread_count(page_count, spread_mode);
    let ui_scale = crate::ui::metrics::scale();
    let scroll_h = (viewport.height.as_f32() - 110.0 * ui_scale).max(280.0);
    let (window_start, window_end) =
        IrisApp::continuous_visible_window(current_row, rows, scroll_h, page_h, gap_y);
    let visible_bounds: PageBoundsList = Rc::new(RefCell::new(Vec::new()));
    let mut pages = div()
        .w(px(frame_w))
        .flex_none()
        .py(px(pad_y))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(gap_y));
    let step = page_h + gap_y;
    let top = continuous_spacer_before(window_start, step, gap_y);
    if top > 0.0 {
        pages = pages.child(div().flex_none().h(px(top)));
    }
    for row_index in window_start..window_end {
        let (left, right) = spread_pages(row_index, page_count, spread_mode);
        if spread_mode.two_page() {
            let mut row = div()
                .w(px(spread_w))
                .h(px(page_h))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(SPREAD_GAP));
            if let Some(page) = left {
                row = row.child(render_fixed_page_box(
                    reader,
                    fixed,
                    palette,
                    window,
                    page,
                    page_w,
                    page_h,
                    true,
                    spread_mode,
                    Some(visible_bounds.clone()),
                    cx,
                ));
            } else {
                row = row.child(div().w(px(page_w)).h(px(page_h)).flex_none());
            }
            if let Some(page) = right {
                row = row.child(render_fixed_page_box(
                    reader,
                    fixed,
                    palette,
                    window,
                    page,
                    page_w,
                    page_h,
                    true,
                    spread_mode,
                    Some(visible_bounds.clone()),
                    cx,
                ));
            } else {
                row = row.child(div().w(px(page_w)).h(px(page_h)).flex_none());
            }
            pages = pages.child(row);
        } else if let Some(page) = left {
            pages = pages.child(render_fixed_page_box(
                reader,
                fixed,
                palette,
                window,
                page,
                page_w,
                page_h,
                true,
                spread_mode,
                Some(visible_bounds.clone()),
                cx,
            ));
        }
    }
    let bottom = continuous_spacer_after(rows, window_end, step, gap_y);
    if bottom > 0.0 {
        pages = pages.child(div().flex_none().h(px(bottom)));
    }
    div()
        .id("fixed-scroll")
        .flex_1()
        .min_h(px(0.))
        .w_full()
        .overflow_scroll()
        .track_scroll(&reader.scroll)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, window, cx| {
                this.focus_handle.focus(window, cx);
                this.clear_text_selection(cx);
            }),
        )
        .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
            if event.pressed_button == Some(MouseButton::Left)
                && this.reader.as_ref().is_some_and(|r| r.page_selecting)
                && let Some((page, bounds)) = pick_page_at(&visible_bounds.borrow(), event.position)
            {
                this.update_page_selection(page, event.position, bounds, cx);
            }
        }))
        .on_scroll(cx.listener(|this, _, window, cx| {
            this.sync_continuous_page(window, cx);
            cx.notify();
        }))
        .child(pages)
        .into_any_element()
}

fn render_fixed(
    reader: &ReaderState,
    fixed: &crate::doc::FixedDoc,
    palette: &Palette,
    window: &Window,
    spread_mode: SpreadMode,
    cx: &mut Context<IrisApp>,
) -> AnyElement {
    match fixed.kind {
        FixedKind::Slides => render_slide(reader, fixed, palette, window, spread_mode, cx),
        _ => render_page_image(reader, fixed, palette, window, spread_mode, cx),
    }
}

fn page_image_fit(image: &gpui::RenderImage, display_w: f32, display_h: f32) -> ObjectFit {
    let size = image.size(0);
    if size.width.0 > 0 && size.height.0 > 0 && display_w > 0.0 && display_h > 0.0 {
        let img_ratio = size.width.0 as f32 / size.height.0 as f32;
        let disp_ratio = display_w / display_h;
        if (img_ratio - disp_ratio).abs() < 0.002 {
            return ObjectFit::Fill;
        }
    }
    ObjectFit::Contain
}

fn render_page_image(
    reader: &ReaderState,
    fixed: &crate::doc::FixedDoc,
    palette: &Palette,
    window: &Window,
    spread_mode: SpreadMode,
    cx: &mut Context<IrisApp>,
) -> AnyElement {
    let viewport = window.viewport_size();
    let presentation = reader.presentation;
    let (_, _, display_w, display_h) = IrisApp::page_layout(
        fixed,
        reader.zoom,
        reader.scale_factor,
        viewport,
        presentation,
        spread_mode,
    );
    let (_, _, frame_w, frame_h) = IrisApp::page_spread_frame_size(
        fixed,
        reader.zoom,
        reader.scale_factor,
        viewport,
        presentation,
        spread_mode,
    );
    let page_count = fixed.page_count;
    let current = reader.page.min(page_count.saturating_sub(1));
    let (left, right) = spread_pages(
        spread_of_page(current, spread_mode),
        page_count,
        spread_mode,
    );
    let bounds_list: PageBoundsList = Rc::new(RefCell::new(Vec::new()));
    let spread_w = spread_width(display_w, spread_mode);
    let mut row = div()
        .w(px(spread_w))
        .h(px(display_h))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(SPREAD_GAP));
    if spread_mode.two_page() {
        if let Some(page) = left {
            row = row.child(render_fixed_page_box(
                reader,
                fixed,
                palette,
                window,
                page,
                display_w,
                display_h,
                false,
                spread_mode,
                Some(bounds_list.clone()),
                cx,
            ));
        } else {
            row = row.child(div().w(px(display_w)).h(px(display_h)).flex_none());
        }
        if let Some(page) = right {
            row = row.child(render_fixed_page_box(
                reader,
                fixed,
                palette,
                window,
                page,
                display_w,
                display_h,
                false,
                spread_mode,
                Some(bounds_list.clone()),
                cx,
            ));
        } else {
            row = row.child(div().w(px(display_w)).h(px(display_h)).flex_none());
        }
    } else if let Some(page) = left {
        row = row.child(render_fixed_page_box(
            reader,
            fixed,
            palette,
            window,
            page,
            display_w,
            display_h,
            false,
            spread_mode,
            Some(bounds_list.clone()),
            cx,
        ));
    }
    let scroll_bounds = bounds_list;
    div()
        .id("page-scroll")
        .flex_1()
        .min_h(px(0.))
        .w_full()
        .overflow_scroll()
        .track_scroll(&reader.page_scroll)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, window, cx| {
                this.focus_handle.focus(window, cx);
                this.clear_text_selection(cx);
            }),
        )
        .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
            if event.pressed_button == Some(MouseButton::Left)
                && this.reader.as_ref().is_some_and(|r| r.page_selecting)
                && let Some((page, bounds)) = pick_page_at(&scroll_bounds.borrow(), event.position)
            {
                this.update_page_selection(page, event.position, bounds, cx);
            }
        }))
        .on_scroll(cx.listener(|this, _, _, cx| {
            this.ensure_page_image(cx);
        }))
        .child(
            div()
                .w(px(frame_w))
                .h(px(frame_h))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(row),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_slide_card(
    reader: &ReaderState,
    slide: &crate::doc::Slide,
    slide_index: usize,
    page_count: usize,
    slide_w: f32,
    slide_h: f32,
    palette: &Palette,
    cx: &mut Context<IrisApp>,
) -> Div {
    let scale = (slide_w / 960.0).clamp(0.35, 6.0);
    let title_size = 34.0 * scale;
    let line_size = 18.0 * scale;
    let padding = 46.0 * scale;

    let slide_text = |id: SharedString, block: usize, text: String, style: RichStyle<'_>| {
        if reader.presentation {
            rich_text(&[Span::text(text)], style).into_any_element()
        } else {
            let key = crate::app::FlowKey {
                section: slide_index,
                block,
                sub: 0,
            };
            let selected = crate::app::selected_flow_range(reader, key);
            let weak_down = cx.entity().downgrade();
            let weak_move = weak_down.clone();
            selectable_rich_text_with(
                id,
                &[Span::text(text)],
                style.with_selection(selected),
                true,
                move |offset, window, cx| {
                    let _ = weak_down.update(cx, |app, cx| {
                        app.focus_handle.focus(window, cx);
                        app.begin_flow_selection(key, offset, cx);
                    });
                },
                move |offset, _window, cx| {
                    let _ = weak_move.update(cx, |app, cx| {
                        app.extend_flow_selection(key, offset, cx);
                    });
                },
            )
            .into_any_element()
        }
    };

    let mut lines = div()
        .flex()
        .flex_col()
        .gap(px(line_size * 0.55))
        .flex_1()
        .justify_center();
    for (line_index, line) in slide.lines.iter().take(MAX_SLIDE_LINES).enumerate() {
        let line_el = slide_text(
            SharedString::from(format!("slide-{slide_index}-line-{line_index}")),
            2 + line_index,
            line.clone(),
            RichStyle::body(palette, ui_font(), line_size, line_size * 1.34)
                .with_color(rgb(0x2B2B2B).into())
                .with_matcher(matcher_of(reader)),
        );
        lines = lines.child(
            div()
                .flex()
                .items_start()
                .gap(px(10. * scale))
                .child(
                    div()
                        .mt(px(line_size * 0.55))
                        .size(px((5.0 * scale).max(3.0)))
                        .rounded_full()
                        .flex_none()
                        .bg(rgb(0x1D7A68)),
                )
                .child(div().flex_1().min_w(px(0.)).child(line_el)),
        );
    }

    let mut title_style = RichStyle::body(palette, SERIF, title_size, title_size * 1.15)
        .with_color(rgb(0x1D2421).into())
        .with_matcher(matcher_of(reader));
    title_style.bold_all = true;
    let title_el = slide_text(
        SharedString::from(format!("slide-{slide_index}-title")),
        0,
        slide.title.clone(),
        title_style,
    );

    let subtitle_el = slide.subtitle.as_ref().map(|subtitle| {
        div().flex_none().w_full().child(slide_text(
            SharedString::from(format!("slide-{slide_index}-subtitle")),
            1,
            subtitle.clone(),
            RichStyle::body(palette, ui_font(), line_size, line_size * 1.3)
                .with_color(rgb(0x5E665F).into())
                .with_matcher(matcher_of(reader)),
        ))
    });

    let mut card = div()
        .w(px(slide_w))
        .h(px(slide_h))
        .flex_none()
        .bg(rgb(0xFDFCF8))
        .overflow_hidden();
    if !reader.presentation {
        card = card
            .rounded_sm()
            .shadow(crate::ui::style::soft_shadow(palette.border_strong));
    }
    card.p(px(padding))
        .flex()
        .flex_col()
        .gap(px(12. * scale))
        .child(
            div()
                .flex_none()
                .w(px(44. * scale))
                .h(px(3. * scale))
                .bg(rgb(0x1D7A68)),
        )
        .child(
            div()
                .flex_none()
                .w_full()
                .max_h(px(title_size * 1.15 * 4.2))
                .overflow_hidden()
                .child(title_el),
        )
        .children(subtitle_el)
        .child(
            div()
                .flex_1()
                .min_h(px(0.))
                .children((!slide.lines.is_empty()).then_some(lines)),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .justify_between()
                .text_size(px(10.0 * scale).max(px(8.0)))
                .font_family(ui_font())
                .text_color(rgb(0x888178))
                .child(tr("Iris · презентация", "Iris · presentation"))
                .child(format!("{} / {}", slide_index + 1, page_count)),
        )
}

fn render_slides_continuous(
    reader: &ReaderState,
    fixed: &crate::doc::FixedDoc,
    palette: &Palette,
    window: &Window,
    spread_mode: SpreadMode,
    cx: &mut Context<IrisApp>,
) -> AnyElement {
    let viewport = window.viewport_size();
    let (slide_w, slide_h) =
        IrisApp::continuous_page_metrics(fixed, reader.zoom, window, spread_mode);
    let spread_w = spread_width(slide_w, spread_mode);
    let frame_w = viewport.width.as_f32().max(spread_w + 36.0);
    let page_count = fixed.page_count;
    let current = reader.page.min(page_count.saturating_sub(1));
    let rows = spread_count(page_count, spread_mode);
    let current_row = spread_of_page(current, spread_mode);
    let window_start = current_row.saturating_sub(2);
    let window_end = (current_row + 3).min(rows);
    let mut slides = div()
        .w(px(frame_w))
        .py(px(18.))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(16.));
    let step = slide_h + 16.0;
    let top = continuous_spacer_before(window_start, step, 16.0);
    if top > 0.0 {
        slides = slides.child(div().h(px(top)));
    }
    for row_index in window_start..window_end {
        let (left, right) = spread_pages(row_index, page_count, spread_mode);
        if spread_mode.two_page() {
            let mut row = div()
                .w(px(spread_w))
                .h(px(slide_h))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(SPREAD_GAP));
            for slot in [left, right] {
                if let Some(slide_index) = slot
                    && let Some(slide) = fixed.slides.get(slide_index)
                {
                    row = row.child(render_slide_card(
                        reader,
                        slide,
                        slide_index,
                        page_count,
                        slide_w,
                        slide_h,
                        palette,
                        cx,
                    ));
                } else {
                    row = row.child(div().w(px(slide_w)).h(px(slide_h)).flex_none());
                }
            }
            slides = slides.child(row);
        } else if let Some(slide_index) = left
            && let Some(slide) = fixed.slides.get(slide_index)
        {
            slides = slides.child(render_slide_card(
                reader,
                slide,
                slide_index,
                page_count,
                slide_w,
                slide_h,
                palette,
                cx,
            ));
        }
    }
    let bottom = continuous_spacer_after(rows, window_end, step, 16.0);
    if bottom > 0.0 {
        slides = slides.child(div().h(px(bottom)));
    }
    div()
        .id("fixed-scroll")
        .flex_1()
        .min_h(px(0.))
        .w_full()
        .overflow_scroll()
        .track_scroll(&reader.scroll)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, window, cx| {
                this.focus_handle.focus(window, cx);
                this.clear_text_selection(cx);
            }),
        )
        .on_scroll(cx.listener(|this, _, window, cx| {
            this.sync_continuous_page(window, cx);
            cx.notify();
        }))
        .child(slides)
        .into_any_element()
}

fn render_slide(
    reader: &ReaderState,
    fixed: &crate::doc::FixedDoc,
    palette: &Palette,
    window: &Window,
    spread_mode: SpreadMode,
    cx: &mut Context<IrisApp>,
) -> AnyElement {
    if fixed.slides.get(reader.page).is_none() {
        return div().flex_1().into_any_element();
    }
    let viewport = window.viewport_size();
    let presentation = reader.presentation;
    let (avail_w, avail_h, slide_w, slide_h) = IrisApp::slide_page_layout(
        reader.zoom,
        reader.scale_factor,
        viewport,
        presentation,
        spread_mode,
    );
    let pad = if presentation { 0.0 } else { 36.0 };
    let spread_w = spread_width(slide_w, spread_mode);
    let frame_w = avail_w.max(spread_w + pad);
    let frame_h = avail_h.max(slide_h + pad);
    let page_count = fixed.page_count;
    let current = reader.page.min(page_count.saturating_sub(1));
    let (left, right) = spread_pages(
        spread_of_page(current, spread_mode),
        page_count,
        spread_mode,
    );
    let mut row = div()
        .w(px(spread_w))
        .h(px(slide_h))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(SPREAD_GAP));
    if spread_mode.two_page() {
        for slot in [left, right] {
            if let Some(slide_index) = slot
                && let Some(slide) = fixed.slides.get(slide_index)
            {
                row = row.child(render_slide_card(
                    reader,
                    slide,
                    slide_index,
                    page_count,
                    slide_w,
                    slide_h,
                    palette,
                    cx,
                ));
            } else {
                row = row.child(div().w(px(slide_w)).h(px(slide_h)).flex_none());
            }
        }
    } else if let Some(slide_index) = left
        && let Some(slide) = fixed.slides.get(slide_index)
    {
        row = row.child(render_slide_card(
            reader,
            slide,
            slide_index,
            page_count,
            slide_w,
            slide_h,
            palette,
            cx,
        ));
    }

    div()
        .id("slide-scroll")
        .flex_1()
        .min_h(px(0.))
        .w_full()
        .overflow_scroll()
        .track_scroll(&reader.page_scroll)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, window, cx| {
                this.focus_handle.focus(window, cx);
                this.clear_text_selection(cx);
            }),
        )
        .child(
            div()
                .w(px(frame_w))
                .h(px(frame_h))
                .flex()
                .items_center()
                .justify_center()
                .child(row),
        )
        .into_any_element()
}

fn render_sheets(
    reader: &ReaderState,
    sheets: &crate::doc::SheetDoc,
    palette: &Palette,
    viewport_width: f32,
    cx: &mut Context<IrisApp>,
) -> AnyElement {
    let Some(sheet) = sheets.sheets.get(reader.sheet_index) else {
        return div().flex_1().into_any_element();
    };
    let matcher = reader.search_matcher.as_ref();
    let zoom = reader.zoom.clamp(MIN_READER_ZOOM, MAX_READER_ZOOM);
    let max_cols_all = sheet.rows.iter().map(Vec::len).max().unwrap_or(0);
    let max_cols = max_cols_all.min(24);
    let visible_rows = sheet.rows.len().min(400);
    let truncated = sheet.rows.len() > visible_rows || max_cols < max_cols_all;
    let selection_bounds = reader.sheet_selection.map(|selection| {
        (
            selection.anchor.row.min(selection.focus.row),
            selection.anchor.row.max(selection.focus.row),
            selection.anchor.col.min(selection.focus.col),
            selection.anchor.col.max(selection.focus.col),
            selection.anchor.row,
            selection.anchor.col,
        )
    });

    let mut tabs = div()
        .id("sheet-tabs")
        .flex()
        .items_center()
        .gap(px(4.))
        .px(px(16.))
        .py(px(8.))
        .bg(palette.surface)
        .border_b(px(style::STROKE))
        .border_color(palette.border_strong)
        .overflow_x_scroll();
    for (index, sheet) in sheets.sheets.iter().enumerate() {
        let active = index == reader.sheet_index;
        let (bg, fg, hover) = if active {
            (palette.accent, palette.on_accent, palette.accent_hover)
        } else {
            (palette.surface, palette.text_soft, palette.accent_soft)
        };
        tabs = tabs.child(
            div()
                .id(("sheet-tab", index))
                .flex_none()
                .h(px(30.))
                .px(px(11.))
                .flex()
                .items_center()
                .rounded(px(8.))
                .border(px(style::STROKE_STRONG))
                .border_color(palette.border_strong)
                .cursor_pointer()
                .bg(bg)
                .text_size(px(11.))
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .text_color(fg)
                .hover(move |style| style.bg(hover))
                .on_click(cx.listener(move |this, _, _, cx| this.jump_to_sheet(index, cx)))
                .child(sheet.name.clone()),
        );
    }

    let gutter = 56.0 * zoom;
    let header_h = 30.0 * zoom;
    let row_h = 28.0 * zoom;
    let viewport_h = {
        let bounds_h = reader.sheet_scroll.bounds().size.height.as_f32();
        if bounds_h > 1.0 {
            bounds_h
        } else {
            let ui_scale = crate::ui::metrics::scale();
            (reader.viewport_size.height.as_f32() - 110.0 * ui_scale).max(200.0)
        }
    };
    let scroll_top = (-reader.sheet_scroll.offset().y.as_f32()).max(0.0);
    let row_step = row_h.max(1.0);
    let first_visible_row = if scroll_top > header_h {
        ((scroll_top - header_h) / row_step).floor() as usize
    } else {
        0
    };
    let rows_in_view = ((viewport_h / row_step).ceil() as usize)
        .saturating_add(2)
        .max(1);
    let row_start = first_visible_row.saturating_sub(1).min(visible_rows);
    let row_end = first_visible_row
        .saturating_add(rows_in_view)
        .saturating_add(1)
        .min(visible_rows);
    let cell_width =
        (((viewport_width - gutter - 48.0) / max_cols.max(1) as f32).clamp(104.0, 180.0)) * zoom;
    let mut grid = div()
        .flex()
        .flex_col()
        .w(px(gutter + max_cols as f32 * cell_width))
        .flex_none()
        .font_family(MONO)
        .text_size(px(10.5 * zoom));
    let mut header_row = div()
        .flex()
        .items_stretch()
        .bg(palette.surface_soft)
        .border_b_1()
        .border_color(palette.border);
    header_row = header_row.child(
        div()
            .w(px(gutter))
            .h(px(header_h))
            .flex_none()
            .border_r_1()
            .border_color(palette.border),
    );
    for column in 0..max_cols {
        header_row = header_row.child(
            div()
                .w(px(cell_width))
                .h(px(header_h))
                .flex_none()
                .flex()
                .items_center()
                .px(px(8. * zoom))
                .border_r_1()
                .border_color(palette.border)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.muted)
                .child(column_label(column)),
        );
    }
    grid = grid.child(header_row);
    if row_start > 0 {
        grid = grid.child(div().w_full().flex_none().h(px(row_start as f32 * row_h)));
    }

    for row_index in row_start..row_end {
        let Some(row) = sheet.rows.get(row_index) else {
            continue;
        };
        let mut row_el = div()
            .flex()
            .items_stretch()
            .border_b_1()
            .border_color(palette.border)
            .bg(if row_index % 2 == 1 {
                palette.surface_soft.opacity(0.42)
            } else {
                palette.reading_bg
            });
        row_el = row_el.child(
            div()
                .w(px(gutter))
                .h(px(row_h))
                .flex_none()
                .flex()
                .items_center()
                .justify_end()
                .pr(px(8. * zoom))
                .border_r_1()
                .border_color(palette.border)
                .text_color(palette.muted.opacity(0.75))
                .child((row_index + 1).to_string()),
        );
        for column in 0..max_cols {
            let cell = row.get(column);
            let text = cell.map(|cell| cell.text.as_str()).unwrap_or("");
            let link = cell.and_then(|cell| cell.link.as_deref());
            let numeric = cell.is_some_and(|cell| cell.numeric);
            let cell_text = if let Some(link) = link {
                crate::ui::text::rich_text(
                    &[Span {
                        text: text.to_string(),
                        link: Some(link.to_string()),
                        ..Span::default()
                    }],
                    RichStyle::body(palette, MONO, 10.5 * zoom, row_h)
                        .with_color(palette.reading_text),
                )
                .into_any_element()
            } else if text.is_empty() {
                div().into_any_element()
            } else {
                div().child(text.to_string()).into_any_element()
            };
            let highlighted = matcher.is_some_and(|m| m.is_match(text));
            let selected =
                selection_bounds.is_some_and(|(row_start, row_end, col_start, col_end, _, _)| {
                    row_index >= row_start
                        && row_index <= row_end
                        && column >= col_start
                        && column <= col_end
                });
            let active = selection_bounds
                .is_some_and(|(_, _, _, _, row, col)| row == row_index && col == column);
            row_el = row_el.child(
                div()
                    .id(("sheet-cell", row_index * 1024 + column))
                    .w(px(cell_width))
                    .h(px(row_h))
                    .flex_none()
                    .flex()
                    .items_center()
                    .px(px(8. * zoom))
                    .border_r_1()
                    .border_color(if active {
                        palette.accent
                    } else {
                        palette.border
                    })
                    .bg(if selected {
                        palette.selection
                    } else if highlighted {
                        palette.warning.opacity(0.18)
                    } else {
                        palette.reading_bg.opacity(0.0)
                    })
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.focus_handle.focus(window, cx);
                            this.begin_sheet_selection(row_index, column, cx);
                        }),
                    )
                    .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                        if event.pressed_button == Some(MouseButton::Left) {
                            this.update_sheet_selection(row_index, column, cx);
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| this.finish_sheet_selection(window, cx)),
                    )
                    .text_color(palette.reading_text)
                    .when(numeric, |style| style.text_right())
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(cell_text),
            );
        }
        grid = grid.child(row_el);
    }
    if row_end < visible_rows {
        grid = grid.child(
            div()
                .w_full()
                .flex_none()
                .h(px((visible_rows - row_end) as f32 * row_h)),
        );
    }

    let note = truncated.then(|| {
        div()
            .px(px(16.))
            .py(px(6.))
            .text_size(px(9.5))
            .text_color(palette.muted)
            .child(match current() {
                crate::i18n::Language::Ru => format!(
                    "Показаны первые {} строк и {} колонок",
                    visible_rows, max_cols
                ),
                crate::i18n::Language::En => {
                    format!("Showing the first {visible_rows} rows and {max_cols} columns")
                }
            })
    });

    div()
        .flex()
        .flex_1()
        .min_h(px(0.))
        .w_full()
        .flex()
        .flex_col()
        .child(tabs)
        .children(note)
        .child(
            div()
                .id("sheet-scroll")
                .flex_1()
                .min_h(px(0.))
                .overflow_scroll()
                .track_scroll(&reader.sheet_scroll)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        this.focus_handle.focus(window, cx);
                        this.clear_text_selection(cx);
                    }),
                )
                .on_scroll(cx.listener(|this, event: &gpui::ScrollEvent, _window, cx| {
                    let Some(reader) = this.reader.as_ref() else {
                        return;
                    };
                    let delta = event.delta.pixel_delta(px(40.)).y;
                    let max = reader.sheet_scroll.max_offset().y;
                    let offset = reader.sheet_scroll.offset().y;
                    let at_top = offset >= px(0.);
                    let at_bottom = max <= px(0.) || offset <= -max + px(1.);
                    let count = match &reader.doc.content {
                        Content::Sheets(sheets) => sheets.sheets.len(),
                        _ => 0,
                    };
                    if delta > px(0.) && at_bottom && reader.sheet_index + 1 < count {
                        this.jump_to_sheet(reader.sheet_index + 1, cx);
                        cx.stop_propagation();
                    } else if delta < px(0.) && at_top && reader.sheet_index > 0 {
                        this.jump_to_sheet(reader.sheet_index - 1, cx);
                        cx.stop_propagation();
                    }
                    cx.notify();
                }))
                .px(px(16.))
                .pt(px(10.))
                .pb(px(16.))
                .child(grid),
        )
        .into_any_element()
}

fn column_label(mut index: usize) -> String {
    index += 1;
    let mut name = String::new();
    while index > 0 {
        let rem = (index - 1) % 26;
        name.insert(0, (b'A' + rem as u8) as char);
        index = (index - 1) / 26;
    }
    name
}

fn render_footer(
    reader: &ReaderState,
    palette: &Palette,
    progress: f32,
    settings: &ReaderSettings,
    blocked: bool,
    cx: &mut Context<IrisApp>,
) -> Div {
    let continuous = settings.continuous;
    let spread_mode = if reader.presentation {
        SpreadMode::Single
    } else {
        reader.spread
    };
    let mut left = div().flex().items_center().gap(px(5.));
    let mut right = div().flex().items_center().gap(px(6.));
    match &reader.doc.content {
        Content::Fixed(fixed) => {
            let count = fixed.page_count.max(1);
            let label = if spread_mode.two_page() && !reader.presentation {
                let (left_page, right_page) = spread_pages(
                    spread_of_page(reader.page, spread_mode),
                    fixed.page_count,
                    spread_mode,
                );
                match (left_page, right_page) {
                    (Some(left), Some(right)) => {
                        format!("{}–{} / {}", left + 1, right + 1, count)
                    }
                    (Some(left), None) => format!("{} / {}", left + 1, count),
                    (None, Some(right)) => format!("{} / {}", right + 1, count),
                    (None, None) => format!("0 / {}", count),
                }
            } else {
                format!("{} / {}", reader.page + 1, count)
            };
            left = left
                .child(icon_button(
                    "page-prev",
                    icons::CHEVRON_LEFT,
                    16.0,
                    palette.text_soft,
                    palette,
                    cx.listener(|this, _, _, cx| {
                        let target = this
                            .reader
                            .as_ref()
                            .map(|reader| {
                                let count = fixed_page_count(&reader.doc);
                                let mode = if reader.presentation {
                                    SpreadMode::Single
                                } else {
                                    reader.spread
                                };
                                spread_step_page(reader.page, count, mode, false)
                            })
                            .unwrap_or(0);
                        this.jump_to_page(target, cx);
                    }),
                ))
                .child(
                    div()
                        .min_w(px(76.))
                        .text_center()
                        .text_size(px(10.5))
                        .font_family(MONO)
                        .text_color(palette.text_soft)
                        .child(label),
                )
                .child(icon_button(
                    "page-next",
                    icons::CHEVRON_RIGHT,
                    16.0,
                    palette.text_soft,
                    palette,
                    cx.listener(|this, _, _, cx| {
                        let target = this
                            .reader
                            .as_ref()
                            .map(|reader| {
                                let count = fixed_page_count(&reader.doc);
                                let mode = if reader.presentation {
                                    SpreadMode::Single
                                } else {
                                    reader.spread
                                };
                                spread_step_page(reader.page, count, mode, true)
                            })
                            .unwrap_or(0);
                        this.jump_to_page(target, cx);
                    }),
                ));
            right = right
                .child(
                    div()
                        .id("reader-mode-toggle")
                        .h(px(30.))
                        .px(px(9.))
                        .flex()
                        .items_center()
                        .rounded(px(8.))
                        .border(px(style::STROKE_STRONG))
                        .border_color(palette.border_strong)
                        .bg(palette.surface)
                        .cursor_pointer()
                        .text_size(px(11.))
                        .text_color(palette.text_soft)
                        .hover(|style| style.bg(palette.accent_soft))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_continuous(window, cx);
                        }))
                        .child(if continuous {
                            tr("Страницы", "Pages")
                        } else {
                            tr("Лента", "Scroll")
                        }),
                )
                .child(icon_button(
                    "zoom-out",
                    icons::MINUS,
                    15.0,
                    palette.text_soft,
                    palette,
                    cx.listener(|this, _, window, cx| {
                        let next = this
                            .reader
                            .as_ref()
                            .map(|reader| reader.zoom - 0.25)
                            .unwrap_or(1.0);
                        this.set_reader_zoom(next, Some(window), cx);
                    }),
                ))
                .child(
                    div()
                        .id("zoom-reset")
                        .min_w(px(54.))
                        .h(px(30.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(8.))
                        .border(px(style::STROKE_STRONG))
                        .border_color(palette.border_strong)
                        .bg(palette.surface)
                        .cursor_pointer()
                        .text_size(px(10.5))
                        .font_family(MONO)
                        .text_color(palette.text_soft)
                        .hover(|style| style.bg(palette.accent_soft))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.set_reader_zoom(1.0, Some(window), cx);
                        }))
                        .child(format!("{:.0}%", reader.zoom * 100.0)),
                )
                .child(icon_button(
                    "zoom-in",
                    icons::PLUS,
                    15.0,
                    palette.text_soft,
                    palette,
                    cx.listener(|this, _, window, cx| {
                        let next = this
                            .reader
                            .as_ref()
                            .map(|reader| reader.zoom + 0.25)
                            .unwrap_or(1.0);
                        this.set_reader_zoom(next, Some(window), cx);
                    }),
                ));
        }
        Content::Sheets(sheets) => {
            let name = sheets
                .sheets
                .get(reader.sheet_index)
                .map(|sheet| sheet.name.clone())
                .unwrap_or_default();
            left = left.child(
                div()
                    .font_family(MONO)
                    .text_size(px(10.5))
                    .text_color(palette.muted)
                    .child(format!("{} «{}»", tr("Лист", "Sheet"), name)),
            );
            right = right.child(
                div()
                    .text_size(px(10.5))
                    .font_family(MONO)
                    .text_color(palette.text_soft)
                    .child(format!("{}%", percent(progress))),
            );
        }
        Content::Flow(flow) => {
            let current = reader
                .scroll
                .top_item()
                .min(flow.sections.len().saturating_sub(1));
            let chapter = flow
                .sections
                .get(current)
                .and_then(|section| section.title.clone())
                .or_else(|| {
                    reader
                        .doc
                        .toc
                        .iter()
                        .find(|item| item.section == current)
                        .map(|item| item.title.clone())
                });
            left = left.child(
                div()
                    .max_w(px(220.))
                    .font_family(MONO)
                    .text_size(px(10.5))
                    .text_color(palette.muted)
                    .truncate()
                    .child(chapter.unwrap_or_else(|| plural_sections(flow.sections.len()))),
            );
            if reader.doc.format == Format::Markdown {
                right = right
                    .child(icon_button(
                        "zoom-out",
                        icons::MINUS,
                        15.0,
                        palette.text_soft,
                        palette,
                        cx.listener(|this, _, window, cx| {
                            let next = this
                                .reader
                                .as_ref()
                                .map(|reader| reader.zoom - 0.25)
                                .unwrap_or(1.0);
                            this.set_reader_zoom(next, Some(window), cx);
                        }),
                    ))
                    .child(
                        div()
                            .id("zoom-reset")
                            .min_w(px(48.))
                            .h(px(30.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(8.))
                            .border(px(style::STROKE_STRONG))
                            .border_color(palette.border_strong)
                            .bg(palette.surface)
                            .cursor_pointer()
                            .text_size(px(10.5))
                            .font_family(MONO)
                            .text_color(palette.text_soft)
                            .hover(|style| style.bg(palette.accent_soft))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.set_reader_zoom(1.0, Some(window), cx);
                            }))
                            .child(format!("{:.0}%", reader.zoom * 100.0)),
                    )
                    .child(icon_button(
                        "zoom-in",
                        icons::PLUS,
                        15.0,
                        palette.text_soft,
                        palette,
                        cx.listener(|this, _, window, cx| {
                            let next = this
                                .reader
                                .as_ref()
                                .map(|reader| reader.zoom + 0.25)
                                .unwrap_or(1.0);
                            this.set_reader_zoom(next, Some(window), cx);
                        }),
                    ))
                    .child(
                        div()
                            .w(px(1.))
                            .h(px(18.))
                            .mx(px(2.))
                            .bg(palette.border_strong),
                    );
            } else if reader.doc.format == Format::Source {
                right = right
                    .child(icon_button(
                        "code-font-out",
                        icons::MINUS,
                        15.0,
                        palette.text_soft,
                        palette,
                        cx.listener(|this, _, _, cx| {
                            this.library.settings.decrease_code_font();
                            this.save();
                            cx.notify();
                        }),
                    ))
                    .child(
                        div()
                            .id("code-font-reset")
                            .min_w(px(48.))
                            .h(px(30.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(8.))
                            .border(px(style::STROKE_STRONG))
                            .border_color(palette.border_strong)
                            .bg(palette.surface)
                            .cursor_pointer()
                            .text_size(px(10.5))
                            .font_family(MONO)
                            .text_color(palette.text_soft)
                            .hover(|style| style.bg(palette.accent_soft))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.library.settings.reset_code_font();
                                this.save();
                                cx.notify();
                            }))
                            .child(format!("{:.0} px", settings.code_font_size)),
                    )
                    .child(icon_button(
                        "code-font-in",
                        icons::PLUS,
                        15.0,
                        palette.text_soft,
                        palette,
                        cx.listener(|this, _, _, cx| {
                            this.library.settings.increase_code_font();
                            this.save();
                            cx.notify();
                        }),
                    ))
                    .child(
                        div()
                            .w(px(1.))
                            .h(px(18.))
                            .mx(px(2.))
                            .bg(palette.border_strong),
                    );
            }
            right = right.child(
                div()
                    .text_size(px(10.5))
                    .font_family(MONO)
                    .text_color(palette.text_soft)
                    .child(format!("{}%", percent(progress))),
            );
        }
    }

    let bar_mode = match &reader.doc.content {
        Content::Flow(_) => crate::ui::scrollbar::ReaderBarMode::Scroll {
            handle: reader.scroll.clone(),
            continuous_fixed: false,
        },
        Content::Fixed(fixed) if continuous => crate::ui::scrollbar::ReaderBarMode::Scroll {
            handle: reader.scroll.clone(),
            continuous_fixed: true,
        },
        Content::Fixed(fixed) => crate::ui::scrollbar::ReaderBarMode::Pages {
            current: reader.page,
            count: fixed.page_count,
        },
        Content::Sheets(sheets) if sheets.sheets.len() <= 1 => {
            crate::ui::scrollbar::ReaderBarMode::Scroll {
                handle: reader.sheet_scroll.clone(),
                continuous_fixed: false,
            }
        }
        Content::Sheets(sheets) => crate::ui::scrollbar::ReaderBarMode::Sheets {
            current: reader.sheet_index,
            count: sheets.sheets.len(),
        },
    };
    let track = crate::ui::scrollbar::horizontal_reader_scrollbar(
        bar_mode,
        reader.footer_scrollbar_drag.clone(),
        cx.entity().downgrade(),
        *palette,
        blocked,
    );

    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .h(px(FOOTER_HEIGHT))
        .flex_none()
        .px(px(18.))
        .border_t(px(style::STROKE))
        .border_color(palette.border_strong)
        .bg(palette.surface)
        .child(left)
        .child(track)
        .child(right)
}

fn render_reader_settings(
    reader: &ReaderState,
    palette: &Palette,
    cx: &mut Context<IrisApp>,
) -> AnyElement {
    let lang = current();
    let options = [
        (
            SpreadMode::Single,
            tr("Показывать по одной странице", "Show one page at a time"),
        ),
        (
            SpreadMode::EvenOdd,
            tr(
                "Чётная страница слева, нечётная справа",
                "Even page on the left, odd on the right",
            ),
        ),
        (
            SpreadMode::OddEven,
            tr(
                "Нечётная страница слева, чётная справа",
                "Odd page on the left, even on the right",
            ),
        ),
    ];
    let rows = SpreadMode::ALL
        .into_iter()
        .enumerate()
        .map(|(index, mode)| {
            let active = reader.spread == mode;
            let description = options
                .iter()
                .find(|(option, _)| *option == mode)
                .map(|(_, description)| *description)
                .unwrap_or("");
            div()
                .id(("reader-spread-mode", index))
                .flex()
                .items_center()
                .gap(px(10.))
                .p(px(12.))
                .rounded(px(style::RADIUS_CONTROL))
                .cursor_pointer()
                .border(px(style::STROKE_STRONG))
                .border_color(palette.border_strong)
                .bg(if active {
                    palette.accent_soft
                } else {
                    palette.surface
                })
                .hover(move |style| style.bg(palette.accent_soft))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_spread_mode(mode, cx);
                }))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .flex_1()
                        .min_w(px(0.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(if active {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(palette.text)
                                .child(mode.label(lang)),
                        )
                        .child(
                            div()
                                .text_size(px(10.5))
                                .line_height(px(15.))
                                .text_color(palette.muted)
                                .child(description),
                        ),
                )
                .when(active, |row| {
                    row.child(crate::ui::icon(icons::CHECK, 14.0, palette.accent_text))
                })
        });

    div()
        .id("reader-settings-scroll")
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.))
        .overflow_y_scroll()
        .p(px(16.))
        .gap(px(10.))
        .child(
            div()
                .font_family(MONO)
                .text_size(px(10.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.muted)
                .child(tr("Страницы документа", "Document pages")),
        )
        .children(rows)
        .child(
            div()
                .mt(px(6.))
                .text_size(px(10.5))
                .line_height(px(15.))
                .text_color(palette.muted)
                .child(tr(
                    "Настройка сохраняется для этого документа и действует в режимах «Страницы» и «Лента». В презентации всегда одна страница.",
                    "Saved for this document and used in both Pages and Scroll modes. Presentation always shows one page.",
                )),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_panel(
    app: &IrisApp,
    reader: &ReaderState,
    panel: ReaderPanel,
    progress: f32,
    interactive: bool,
    palette: &Palette,
    bookmarks: &[Bookmark],
    panel_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    cx: &mut Context<IrisApp>,
) -> AnyElement {
    if panel == ReaderPanel::None {
        return div().into_any_element();
    }
    let t = progress.clamp(0.0, 1.0);
    let title = match panel {
        ReaderPanel::Contents => tr("Содержание", "Contents"),
        ReaderPanel::Search => tr("Поиск", "Search"),
        ReaderPanel::Bookmarks => tr("Закладки", "Bookmarks"),
        ReaderPanel::Settings => tr("Настройки чтения", "Reading settings"),
        ReaderPanel::None => "",
    };

    let body: AnyElement = match panel {
        ReaderPanel::Contents => render_contents(reader, palette, cx),
        ReaderPanel::Search => render_search(app, reader, palette, cx),
        ReaderPanel::Bookmarks => render_bookmarks(reader, bookmarks, palette, cx),
        ReaderPanel::Settings => render_reader_settings(reader, palette, cx),
        ReaderPanel::None => div().into_any_element(),
    };

    let mut panel_el = div()
        .id("reader-panel")
        .flex()
        .flex_col()
        .flex_none()
        .w(px(PANEL_WIDTH))
        .h_full()
        .bg(palette.surface)
        .border_l(px(style::STROKE_STRONG))
        .border_color(palette.border_strong)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .h(px(56.))
                .flex_none()
                .px(px(16.))
                .border_b(px(style::STROKE))
                .border_color(palette.border_strong)
                .child(
                    div()
                        .font_family(ui_font())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(16.))
                        .text_color(palette.text)
                        .child(title),
                )
                .child(icon_button(
                    "panel-close",
                    icons::CLOSE,
                    15.0,
                    palette.text_soft,
                    palette,
                    cx.listener(|this, _, window, cx| this.close_panel(window, cx)),
                )),
        )
        .child(body);
    if interactive {
        panel_el = panel_el
            .occlude()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation());
    }

    let panel_clip = div()
        .absolute()
        .top(px(0.))
        .right(px(0.))
        .bottom(px(0.))
        .w(px(PANEL_WIDTH * t))
        .flex()
        .justify_start()
        .overflow_hidden()
        .child(panel_el);

    let mut scrim = div()
        .id("reader-panel-scrim")
        .absolute()
        .top(px(0.))
        .left(px(0.))
        .right(px(PANEL_WIDTH * t))
        .bottom(px(0.))
        .bg(gpui::rgba(0x00000033).opacity(t));
    if interactive {
        scrim = scrim
            .occlude()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, window, cx| this.close_panel(window, cx)));
    }

    div()
        .absolute()
        .top(px(0.))
        .left(px(0.))
        .right(px(0.))
        .bottom(px(0.))
        .on_children_prepainted(move |children, _, _| {
            panel_bounds.set(children.get(1).copied());
        })
        .child(scrim)
        .child(panel_clip)
        .into_any_element()
}

fn render_contents(
    reader: &ReaderState,
    palette: &Palette,
    cx: &mut Context<IrisApp>,
) -> AnyElement {
    if reader.doc.toc.is_empty() {
        return div()
            .flex_1()
            .min_h(px(0.))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .p(px(24.))
            .child(crate::ui::icon(
                icons::LIST,
                28.0,
                palette.muted.opacity(0.65),
            ))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(palette.muted)
                    .text_center()
                    .child(tr("Оглавление отсутствует", "No table of contents")),
            )
            .into_any_element();
    }

    let current_pos = match &reader.doc.content {
        Content::Flow(_) => reader
            .scroll
            .top_item()
            .min(flow_section_count(&reader.doc).saturating_sub(1)),
        Content::Fixed(_) => reader.page,
        Content::Sheets(_) => reader.sheet_index,
    };
    let show_page_numbers = matches!(reader.doc.content, Content::Fixed(_));

    let meta = crate::app::compute_toc_meta(&reader.doc.toc);
    let active_idx = crate::app::active_toc_index(&reader.doc.toc, current_pos, reader.toc_hint);
    let ancestors = crate::app::toc_ancestors(&meta, active_idx);
    let visible = crate::app::visible_toc_indices(&meta, &reader.toc_collapsed);
    let has_any_children = meta.iter().any(|entry| entry.has_children);
    let all_collapsed = has_any_children
        && meta
            .iter()
            .enumerate()
            .all(|(idx, entry)| !entry.has_children || reader.toc_collapsed.contains(&idx));

    let toolbar = has_any_children.then(|| {
        let count_label = current().count(
            reader.doc.toc.len(),
            "глава",
            "главы",
            "глав",
            "chapter",
            "chapters",
        );
        let toggle_label = if all_collapsed {
            tr("Развернуть всё", "Expand all")
        } else {
            tr("Свернуть всё", "Collapse all")
        };
        div()
            .flex()
            .items_center()
            .justify_between()
            .h(px(34.))
            .flex_none()
            .px(px(14.))
            .border_b(px(style::STROKE))
            .border_color(palette.border)
            .child(
                div()
                    .font_family(MONO)
                    .text_size(px(10.5))
                    .text_color(palette.muted)
                    .child(count_label),
            )
            .child(
                div()
                    .id("toc-toggle-all")
                    .flex()
                    .items_center()
                    .h(px(28.))
                    .px(px(8.))
                    .rounded(px(8.))
                    .border(px(style::STROKE_STRONG))
                    .border_color(palette.border_strong)
                    .bg(palette.surface)
                    .cursor_pointer()
                    .text_size(px(10.5))
                    .font_family(MONO)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.text_soft)
                    .hover(|style| style.bg(palette.accent_soft))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if all_collapsed {
                            this.expand_all_toc(cx);
                        } else {
                            this.collapse_all_toc(cx);
                        }
                    }))
                    .child(toggle_label),
            )
    });

    let mut list = div()
        .flex()
        .flex_col()
        .gap(px(1.))
        .p(px(8.))
        .pb(px(14.))
        .flex_none();

    for index in visible {
        let entry = &reader.doc.toc[index];
        let item_meta = meta[index];
        let active = active_idx == Some(index);
        let collapsed = reader.toc_collapsed.contains(&index);
        let active_branch = !active && collapsed && ancestors.contains(&index);
        let target = entry.section;

        let mut row = div()
            .id(("toc", index))
            .flex()
            .items_center()
            .min_h(px(34.))
            .px(px(6.))
            .py(px(5.))
            .rounded(px(8.))
            .border_l(px(2.))
            .border_color(if active {
                palette.accent
            } else {
                palette.surface.opacity(0.0)
            })
            .cursor_pointer()
            .bg(if active {
                palette.accent_soft
            } else if active_branch {
                palette.accent_soft.opacity(0.45)
            } else {
                palette.surface.opacity(0.0)
            })
            .hover(|style| style.bg(palette.accent_soft))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.jump_from_toc(index, target, cx);
            }));

        for _ in 0..item_meta.depth.min(5) {
            row = row.child(
                div()
                    .w(px(15.))
                    .self_stretch()
                    .flex_none()
                    .flex()
                    .justify_center()
                    .child(div().w(px(1.)).h_full().bg(palette.border.opacity(0.75))),
            );
        }

        if has_any_children {
            let leading = if item_meta.has_children {
                div()
                    .id(("toc-toggle", index))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(22.))
                    .mr(px(4.))
                    .rounded(px(style::RADIUS_SMALL))
                    .cursor_pointer()
                    .hover(|style| style.bg(palette.accent_soft))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle_toc_node(index, cx);
                    }))
                    .child(crate::ui::icon(
                        if collapsed {
                            icons::CHEVRON_RIGHT
                        } else {
                            icons::CHEVRON_DOWN
                        },
                        13.0,
                        if active || active_branch {
                            palette.accent_text
                        } else {
                            palette.text_soft
                        },
                    ))
                    .into_any_element()
            } else {
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(22.))
                    .mr(px(4.))
                    .child(div().size(px(4.)).rounded_full().bg(if active {
                        palette.accent
                    } else {
                        palette.muted.opacity(0.42)
                    }))
                    .into_any_element()
            };
            row = row.child(leading);
        }

        let (text_size, line_h, base_weight, base_color) = match item_meta.depth {
            0 => (12.5, 17.0, FontWeight::SEMIBOLD, palette.text),
            1 => (11.5, 16.0, FontWeight::MEDIUM, palette.text_soft),
            _ => (
                11.0,
                15.0,
                FontWeight::NORMAL,
                palette.text_soft.opacity(0.88),
            ),
        };

        row = row
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .pl(px(if has_any_children { 0. } else { 4. }))
                    .text_size(px(text_size))
                    .line_height(px(line_h))
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        base_weight
                    })
                    .text_color(if active || active_branch {
                        palette.text
                    } else {
                        base_color
                    })
                    .line_clamp(2)
                    .overflow_hidden()
                    .child(entry.title.clone()),
            )
            .children(show_page_numbers.then(|| {
                div()
                    .flex_none()
                    .pl(px(10.))
                    .pr(px(2.))
                    .font_family(MONO)
                    .text_size(px(10.5))
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if active {
                        palette.accent_text
                    } else if active_branch {
                        palette.text_soft
                    } else {
                        palette.muted
                    })
                    .child((target + 1).to_string())
            }));

        list = list.child(row);
    }

    let scroll = div()
        .flex_1()
        .min_h(px(0.))
        .id("contents-scroll")
        .overflow_y_scroll()
        .track_scroll(&reader.toc_scroll)
        .pr(px(8.))
        .child(list);

    let body = div()
        .relative()
        .flex_1()
        .min_h(px(0.))
        .flex()
        .flex_col()
        .child(scroll)
        .child(crate::ui::scrollbar::vertical_scrollbar(
            reader.toc_scroll.clone(),
            reader.toc_scrollbar_drag.clone(),
            *palette,
            false,
        ));

    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.))
        .children(toolbar)
        .child(body)
        .into_any_element()
}

fn search_toggle_button(
    id: &'static str,
    label: &'static str,
    active: bool,
    palette: &Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(style::ICON_BUTTON_SIZE))
        .rounded(px(8.))
        .border(px(style::STROKE_STRONG))
        .border_color(palette.border_strong)
        .cursor_pointer()
        .font_family(MONO)
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .bg(if active {
            palette.accent
        } else {
            palette.surface
        })
        .text_color(if active {
            palette.on_accent
        } else {
            palette.text_soft
        })
        .hover(move |style| {
            if active {
                style.bg(palette.accent_hover)
            } else {
                style.bg(palette.accent_soft)
            }
        })
        .on_click(on_click)
        .child(label)
}

fn render_search(
    app: &IrisApp,
    reader: &ReaderState,
    palette: &Palette,
    cx: &mut Context<IrisApp>,
) -> AnyElement {
    let query = reader.query.trim().to_string();
    let has_error = reader.search_error.is_some();
    let field = div()
        .flex()
        .items_center()
        .gap(px(5.))
        .h(px(38.))
        .px(px(10.))
        .m(px(14.))
        .mb(px(8.))
        .rounded(px(style::RADIUS_CONTROL))
        .bg(palette.surface)
        .border(px(style::STROKE_STRONG))
        .border_color(if has_error {
            palette.danger
        } else {
            palette.border_strong
        })
        .child(crate::ui::icon(icons::SEARCH, 16.0, palette.accent_text))
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .child(app.reader_search.clone()),
        )
        .child(search_toggle_button(
            "reader-search-case",
            "Aa",
            reader.search_case_sensitive,
            palette,
            cx.listener(|this, _, _, cx| this.toggle_search_case(cx)),
        ))
        .child(search_toggle_button(
            "reader-search-regex",
            ".*",
            reader.search_regex,
            palette,
            cx.listener(|this, _, _, cx| this.toggle_search_regex(cx)),
        ))
        .children((!query.is_empty()).then(|| {
            quiet_icon_button(
                "reader-search-clear",
                icons::CLOSE,
                12.0,
                palette.text_soft,
                palette,
                cx.listener(|this, _, window, cx| {
                    this.reader_search
                        .update(cx, |field, cx| field.clear(window, cx));
                    this.on_reader_query_changed(cx);
                    cx.notify();
                }),
            )
        }));

    let status = if let Some(error) = &reader.search_error {
        div()
            .mx(px(14.))
            .mt(px(4.))
            .p(px(12.))
            .rounded(px(8.))
            .bg(palette.danger.opacity(0.1))
            .border(px(style::STROKE_STRONG))
            .border_color(palette.danger)
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.danger)
                    .child(tr(
                        "Некорректное регулярное выражение",
                        "Invalid regular expression",
                    )),
            )
            .child(
                div()
                    .font_family(MONO)
                    .text_size(px(10.5))
                    .line_height(px(15.))
                    .text_color(palette.text_soft)
                    .child(error.clone()),
            )
            .into_any_element()
    } else if query.is_empty() {
        div()
            .px(px(18.))
            .py(px(16.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .text_size(px(11.5))
            .line_height(px(17.))
            .text_color(palette.muted)
            .child(if reader.search_regex {
                tr(
                    "Режим регулярных выражений (.*) включён. Поиск выполняется построчно по всему документу.",
                    "Regular expression mode (.*) is enabled. Searches line-by-line across the whole document.",
                )
            } else {
                tr(
                    "Введите слово, фразу или включите .* для регулярных выражений. Поиск идёт по всему документу.",
                    "Type a word or phrase, or enable .* for regular expressions. The whole document is searched.",
                )
            })
            .children(reader.search_regex.then(|| {
                div()
                    .p(px(10.))
                    .rounded(px(8.))
                    .border(px(style::STROKE))
                    .border_color(palette.border)
                    .bg(palette.surface_soft)
                    .font_family(MONO)
                    .text_size(px(10.))
                    .line_height(px(15.))
                    .text_color(palette.text_soft)
                    .child(tr(
                        r"Примеры: \d{4}  ·  ^Глава\s+\d+  ·  слово1|слово2  ·  \b[A-Z]+\b",
                        r"Examples: \d{4}  ·  ^Chapter\s+\d+  ·  word1|word2  ·  \b[A-Z]+\b",
                    ))
            }))
            .into_any_element()
    } else if reader.search_text_loading {
        div()
            .px(px(18.))
            .py(px(20.))
            .text_size(px(11.5))
            .line_height(px(17.))
            .text_color(palette.muted)
            .child(tr(
                "Индексирую текст документа для поиска…",
                "Indexing document text for search…",
            ))
            .into_any_element()
    } else if reader.hits.is_empty() {
        let no_text_layer = matches!(
            reader.doc.content,
            Content::Fixed(crate::doc::FixedDoc {
                kind: FixedKind::Pdf | FixedKind::Djvu,
                ..
            })
        ) && reader
            .doc
            .search_text
            .iter()
            .all(|text| text.trim().is_empty());
        div()
            .px(px(18.))
            .py(px(20.))
            .text_size(px(11.5))
            .line_height(px(17.))
            .text_color(palette.muted)
            .child(if no_text_layer {
                tr(
                    "В этом документе нет текстового слоя. Поиск возможен только по распознанным PDF и DjVu.",
                    "This document has no text layer. Search needs an OCR layer in PDF or DjVu.",
                )
            } else if reader.search_regex {
                tr(
                    "Совпадений по шаблону не найдено. Проверьте выражение или регистр (Aa).",
                    "No matches for pattern. Check the regex or case sensitivity (Aa).",
                )
            } else {
                tr(
                    "Совпадений не найдено. Попробуйте другое слово.",
                    "No matches. Try a different word.",
                )
            })
            .into_any_element()
    } else {
        let mut results = div().flex().flex_col().p(px(8.)).gap(px(2.));
        let total = reader.hits.len();
        results = results.child(
            div()
                .px(px(9.))
                .py(px(5.))
                .font_family(MONO)
                .text_size(px(9.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.muted)
                .child(format!("{}: {total}", tr("НАЙДЕНО", "FOUND"))),
        );
        for (index, hit) in reader.hits.iter().enumerate() {
            let location = hit.location;
            let style = RichStyle {
                palette,
                family: ui_font(),
                size: 11.5,
                line: 16.0,
                color: palette.text_soft,
                matcher: matcher_of(reader),
                selection: None,
                bold_all: false,
            };
            results = results.child(
                div()
                    .id(("search-hit", index))
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .px(px(9.))
                    .py(px(8.))
                    .rounded(px(style::RADIUS_CONTROL))
                    .border(px(style::STROKE))
                    .border_color(palette.border)
                    .bg(palette.surface)
                    .cursor_pointer()
                    .hover(|style| {
                        style
                            .bg(palette.accent_soft)
                            .border_color(palette.border_strong)
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.close_panel(window, cx);
                        this.jump_to_hit(location, cx);
                    }))
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.accent_text)
                            .truncate()
                            .child(hit.title.clone()),
                    )
                    .child(rich_text(&[Span::text(hit.snippet.clone())], style)),
            );
        }
        div()
            .flex_1()
            .min_h(px(0.))
            .id("search-results")
            .overflow_y_scroll()
            .child(results)
            .into_any_element()
    };

    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.))
        .child(field)
        .child(status)
        .into_any_element()
}

fn render_bookmarks(
    reader: &ReaderState,
    bookmarks: &[Bookmark],
    palette: &Palette,
    cx: &mut Context<IrisApp>,
) -> AnyElement {
    let current = bookmark_at(reader, bookmarks).map(|bookmark| bookmark.id);
    let mut list = div().flex().flex_col().gap(px(2.)).p(px(10.));
    let mut sorted = bookmarks.to_vec();
    sorted.sort_by_key(|bookmark| std::cmp::Reverse(bookmark.created_at));

    for bookmark in &sorted {
        let id = bookmark.id;
        let active = current == Some(id);
        list = list.child(
            div()
                .id(("bookmark", id))
                .flex()
                .items_center()
                .gap(px(8.))
                .p(px(8.))
                .rounded(px(style::RADIUS_CONTROL))
                .border(px(style::STROKE_STRONG))
                .border_color(palette.border_strong)
                .cursor_pointer()
                .bg(if active {
                    palette.accent_soft
                } else {
                    palette.surface
                })
                .hover(|style| style.bg(palette.accent_soft))
                .on_click(cx.listener(move |this, _, _, cx| this.jump_to_bookmark(id, cx)))
                .child(crate::ui::icon(
                    icons::BOOKMARK_FILLED,
                    14.0,
                    if active {
                        palette.accent_text
                    } else {
                        palette.muted
                    },
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.text)
                                .line_clamp(2)
                                .overflow_hidden()
                                .child(bookmark.label.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(9.5))
                                .font_family(MONO)
                                .text_color(palette.muted)
                                .child(format!(
                                    "{}% · {}",
                                    percent(bookmark.fraction),
                                    crate::model::relative_time_for(
                                        bookmark.created_at,
                                        crate::i18n::current()
                                    )
                                )),
                        ),
                )
                .child(quiet_icon_button(
                    ("delete-bookmark", id),
                    icons::TRASH,
                    13.0,
                    palette.text_soft,
                    palette,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.remove_bookmark(id, cx);
                    }),
                )),
        );
    }

    if bookmarks.is_empty() {
        list = list.child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.))
                .py(px(30.))
                .child(crate::ui::icon(icons::BOOKMARK, 30.0, palette.muted))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(palette.muted)
                        .child(tr("Закладок пока нет", "No bookmarks yet")),
                ),
        );
    }

    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.))
        .child(
            div().p(px(14.)).pb(px(8.)).child(
                action_button(
                    "add-bookmark-panel",
                    tr("Добавить закладку", "Add bookmark"),
                    Some(icons::BOOKMARK),
                    ButtonKind::Primary,
                    palette,
                    cx.listener(|this, _, _, cx| this.add_bookmark(cx)),
                )
                .w_full(),
            ),
        )
        .child(
            div()
                .flex_1()
                .min_h(px(0.))
                .id("bookmarks-scroll")
                .overflow_y_scroll()
                .child(list),
        )
        .into_any_element()
}
