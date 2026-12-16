//! Library screen: collapsible navigation rail, search/filter bar, grid/list
//! bookshelf, author/format summaries and book menu.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnimationExt, AnyElement, ClickEvent, Context, Div, ElementId, FontWeight, Hsla, IntoElement,
    ListSizingBehavior, SharedString, SpringAnimation, SpringConfig, WeakEntity, Window, div,
    relative, rgb, uniform_list, white,
};

use crate::ui::metrics::px;

use crate::app::{
    FolderListing, FolderSubdir, IrisApp, LibraryStats, NavSection, folder_display_name,
    library_title, plural_books,
};
use crate::i18n::{current, tr};
use crate::model::{Format, SortMode, ViewMode, human_size_for, relative_time_for};
use crate::theme::{MONO, Palette, SERIF, ui_font};
use crate::ui::{
    ButtonKind, action_button, avatar, book_cover, divider, format_badge, icon_button, icons,
    kv_chip, quiet_icon_button, section_title, style,
};

const SIDEBAR_WIDTH: f32 = 238.0;

pub(crate) fn render_library(
    app: &mut IrisApp,
    window: &mut Window,
    cx: &mut Context<IrisApp>,
) -> AnyElement {
    let palette = app.palette();
    let query = app.library_search.read(cx).text();
    let stats = app.library_stats();
    let folder_counts = app.folder_book_counts_cached();
    let folder_listing = if app.nav == NavSection::Folder
        && let Some(dir) = app.folder_current.clone()
    {
        Some(app.folder_listing_cached(&dir, &query))
    } else {
        None
    };
    let indices = folder_listing
        .as_ref()
        .map(|listing| listing.books.clone())
        .unwrap_or_else(|| app.filtered_indices_cached(&query));
    let viewport_size = window.viewport_size();

    let sidebar_open = !app.library.sidebar_hidden;
    let full_width = px(SIDEBAR_WIDTH);
    let sidebar = div()
        .flex()
        .justify_end()
        .flex_none()
        .h_full()
        .overflow_hidden()
        .child(render_sidebar(app, stats, &folder_counts, &palette, cx))
        .with_spring(
            "library-sidebar-spring",
            SpringAnimation::new(SpringConfig::new(440.0, 42.0, 1.0)).to(sidebar_open),
            move |el, phase| {
                let t = phase.0.clamp(0.0, 1.0);
                el.w(full_width * t).opacity(t)
            },
        );
    let main = render_main(
        app,
        stats,
        &palette,
        folder_listing,
        indices,
        &query,
        viewport_size,
        cx,
    );
    div()
        .flex()
        .size_full()
        .bg(palette.bg)
        .child(sidebar)
        .child(main)
        .into_any_element()
}

fn render_sidebar(
    app: &IrisApp,
    stats: LibraryStats,
    folder_counts: &[(std::path::PathBuf, usize)],
    palette: &Palette,
    cx: &mut Context<IrisApp>,
) -> Div {
    let all = stats.all;
    let reading = stats.reading;
    let favorites = stats.favorites;
    let authors = stats.unique_authors;
    let formats = stats.unique_formats;

    let mut sidebar = div()
        .flex()
        .flex_col()
        .flex_none()
        .w(px(SIDEBAR_WIDTH))
        .h_full()
        .bg(palette.sidebar)
        .border_r(px(style::STROKE))
        .border_color(palette.border_strong)
        .px(px(16.))
        .py(px(20.))
        .gap(px(4.));

    sidebar = sidebar.child(
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(6.))
            .mb(px(18.))
            .child(
                div()
                    .size(px(34.))
                    .rounded(px(style::RADIUS_CONTROL))
                    .border(px(style::STROKE_STRONG))
                    .border_color(palette.border_strong)
                    .bg(palette.accent)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(crate::ui::icon(icons::BOOK_OPEN, 20.0, palette.on_accent)),
            )
            .child(
                div()
                    .font_family(SERIF)
                    .font_weight(FontWeight::BOLD)
                    .text_size(px(22.))
                    .line_height(px(24.))
                    .text_color(palette.text)
                    .child("Iris"),
            ),
    );

    sidebar = sidebar.child(
        div()
            .flex()
            .flex_col()
            .gap(px(7.))
            .mb(px(18.))
            .child(
                action_button(
                    "sidebar-add-books",
                    tr("Добавить книги", "Add books"),
                    Some(icons::PLUS),
                    ButtonKind::Primary,
                    palette,
                    cx.listener(|this, _, _, cx| this.pick_files(cx)),
                )
                .w_full()
                .justify_start(),
            )
            .child(
                div()
                    .id("sidebar-add-folder")
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(style::CONTROL_HEIGHT))
                    .px(px(10.))
                    .rounded(px(style::RADIUS_CONTROL))
                    .border(px(style::STROKE_STRONG))
                    .border_color(palette.border_strong)
                    .bg(palette.surface)
                    .cursor_pointer()
                    .text_size(px(12.5))
                    .text_color(palette.text_soft)
                    .hover(|style| style.bg(palette.accent_soft))
                    .on_click(cx.listener(|this, _, _, cx| this.pick_folder(cx)))
                    .child(crate::ui::icon(
                        icons::FOLDER_PLUS,
                        16.0,
                        palette.accent_text,
                    ))
                    .child(tr("Добавить папку", "Add folder")),
            ),
    );

    let mut nav_scroll = div()
        .id("library-sidebar-scroll")
        .flex_1()
        .min_h(px(0.))
        .w_full()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(section_title(tr("Моя библиотека", "My library"), palette))
        .child(nav_button(
            "nav-all",
            tr("Библиотека", "Library"),
            icons::LIBRARY,
            all,
            app.nav == NavSection::All,
            palette,
            cx.listener(|this, _, _, cx| this.set_nav(NavSection::All, cx)),
        ))
        .child(nav_button(
            "nav-reading",
            tr("Читаю сейчас", "Currently reading"),
            icons::CLOCK,
            reading,
            app.nav == NavSection::Reading,
            palette,
            cx.listener(|this, _, _, cx| this.set_nav(NavSection::Reading, cx)),
        ))
        .child(nav_button(
            "nav-favorites",
            tr("Избранное", "Favourites"),
            icons::STAR,
            favorites,
            app.nav == NavSection::Favorites,
            palette,
            cx.listener(|this, _, _, cx| this.set_nav(NavSection::Favorites, cx)),
        ))
        .child(div().h(px(12.)))
        .child(section_title(tr("Обзор", "Browse"), palette))
        .child(nav_button(
            "nav-authors",
            tr("Авторы", "Authors"),
            icons::AUTHORS,
            authors,
            app.nav == NavSection::Authors,
            palette,
            cx.listener(|this, _, _, cx| this.set_nav(NavSection::Authors, cx)),
        ))
        .child(nav_button(
            "nav-formats",
            tr("Форматы", "Formats"),
            icons::FORMATS,
            formats,
            app.nav == NavSection::Formats,
            palette,
            cx.listener(|this, _, _, cx| this.set_nav(NavSection::Formats, cx)),
        ))
        .child(div().h(px(12.)))
        .child(section_title(tr("Каталоги", "Folders"), palette));

    if folder_counts.is_empty() {
        nav_scroll = nav_scroll.child(
            div()
                .id("sidebar-folders-empty")
                .flex()
                .items_center()
                .gap(px(10.))
                .h(px(36.))
                .px(px(10.))
                .rounded(px(style::RADIUS_CONTROL))
                .cursor_pointer()
                .text_size(px(12.))
                .text_color(palette.muted)
                .hover(|style| style.bg(palette.hover).text_color(palette.text_soft))
                .on_click(cx.listener(|this, _, _, cx| this.pick_folder(cx)))
                .child(crate::ui::icon(icons::FOLDER_PLUS, 15.0, palette.muted))
                .child(tr("Открыть папку…", "Open folder…")),
        );
    } else {
        for (ix, (folder, count)) in folder_counts.iter().enumerate() {
            let active = app.nav == NavSection::Folder
                && app.folder_root.as_deref() == Some(folder.as_path());
            let folder_click = folder.clone();
            let folder_remove = folder.clone();
            let label = folder_display_name(folder);
            nav_scroll = nav_scroll.child(sidebar_folder_button(
                ix,
                label,
                *count,
                active,
                palette,
                cx.listener(move |this, _, _, cx| {
                    this.open_folder_root(folder_click.clone(), cx);
                }),
                cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.remove_folder_root(&folder_remove, cx);
                }),
            ));
        }
    }

    sidebar = sidebar.child(nav_scroll);
    sidebar = sidebar.child(divider(palette));
    sidebar.child(
        div()
            .px(px(10.))
            .pt(px(8.))
            .font_family(MONO)
            .text_size(px(9.5))
            .text_color(palette.muted.opacity(0.7))
            .child(concat!("Iris ", env!("CARGO_PKG_VERSION"))),
    )
}

fn nav_button(
    id: impl Into<ElementId>,
    label: &'static str,
    icon_data: &'static [u8],
    count: usize,
    active: bool,
    palette: &Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<Div> {
    let (bg, fg, hover) = if active {
        (palette.accent, palette.on_accent, palette.accent_hover)
    } else {
        (
            palette.sidebar.opacity(0.0),
            palette.text_soft,
            palette.hover,
        )
    };
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(10.))
        .h(px(style::CONTROL_HEIGHT))
        .px(px(10.))
        .rounded(px(style::RADIUS_CONTROL))
        .cursor_pointer()
        .bg(bg)
        .text_color(fg)
        .text_size(px(12.8))
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        })
        .hover(move |style| style.bg(hover))
        .on_click(on_click)
        .child(crate::ui::icon(icon_data, 16.0, fg))
        .child(div().flex_1().child(label))
        .child(
            div()
                .text_size(px(10.5))
                .font_family(MONO)
                .text_color(if active { fg } else { palette.muted })
                .child(count.to_string()),
        )
}

fn sidebar_folder_button(
    ix: usize,
    label: String,
    count: usize,
    active: bool,
    palette: &Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
    on_remove: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<Div> {
    let (bg, fg, hover) = if active {
        (palette.accent, palette.on_accent, palette.accent_hover)
    } else {
        (
            palette.sidebar.opacity(0.0),
            palette.text_soft,
            palette.hover,
        )
    };
    div()
        .id(("nav-folder", ix))
        .flex()
        .items_center()
        .gap(px(8.))
        .h(px(style::CONTROL_HEIGHT))
        .pl(px(10.))
        .pr(px(6.))
        .rounded(px(style::RADIUS_CONTROL))
        .cursor_pointer()
        .bg(bg)
        .text_color(fg)
        .text_size(px(12.5))
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        })
        .hover(move |style| style.bg(hover))
        .on_click(on_click)
        .child(crate::ui::icon(icons::FOLDER_OPEN, 16.0, fg))
        .child(div().flex_1().min_w(px(0.)).truncate().child(label))
        .child(
            div()
                .text_size(px(10.5))
                .font_family(MONO)
                .text_color(if active { fg } else { palette.muted })
                .child(count.to_string()),
        )
        .child(
            div()
                .id(("nav-folder-remove", ix))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(20.))
                .rounded(px(style::RADIUS_SMALL))
                .cursor_pointer()
                .hover(|style| {
                    style.bg(if active {
                        palette.accent_hover
                    } else {
                        palette.accent_soft
                    })
                })
                .on_click(on_remove)
                .child(crate::ui::icon(
                    icons::CLOSE,
                    10.0,
                    if active { fg } else { palette.muted },
                )),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_main(
    app: &mut IrisApp,
    stats: LibraryStats,
    palette: &Palette,
    folder_listing: Option<FolderListing>,
    indices: Rc<Vec<usize>>,
    query: &str,
    viewport_size: gpui::Size<gpui::Pixels>,
    cx: &mut Context<IrisApp>,
) -> Div {
    let viewport_width = viewport_size.width.as_f32();
    let subdir_count = folder_listing
        .as_ref()
        .map_or(0, |listing| listing.subdirs.len());
    let mut main = div()
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(0.))
        .h_full()
        .overflow_hidden();

    main = main.child(crate::ui::backdrop::library_backdrop(
        palette,
        app.backdrop_seed,
    ));
    main = main.child(render_header(
        app,
        stats,
        palette,
        indices.len(),
        subdir_count,
        query,
        cx,
    ));

    if app.nav == NavSection::Folder {
        main = main.child(render_folder_bar(app, palette, cx));
    }

    let summary = matches!(app.nav, NavSection::Authors | NavSection::Formats);
    if !summary {
        main = main.child(render_filter_bar(app, palette, query, cx));
    }

    let blocked = app.settings_open || app.book_menu.is_some();
    let drag_offset = app.library_scrollbar_drag.clone();
    let wrap_scroll = move |content: AnyElement, handle: gpui::ScrollHandle| {
        div()
            .relative()
            .flex()
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .child(content)
            .child(crate::ui::scrollbar::vertical_scrollbar(
                handle,
                drag_offset.clone(),
                *palette,
                blocked,
            ))
    };

    if summary {
        match app.nav {
            NavSection::Authors => {
                let list_handle = app.library_list_scroll.0.borrow().base_handle.clone();
                let authors = render_authors(app, palette, viewport_width, cx);
                return main.child(wrap_scroll(authors, list_handle));
            }
            NavSection::Formats => {
                let body = render_formats(app, palette, cx);
                let scroll = div()
                    .id("library-scroll")
                    .w_full()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .track_scroll(&app.library_scroll)
                    .child(body)
                    .into_any_element();
                return main.child(wrap_scroll(scroll, app.library_scroll.clone()));
            }
            _ => {}
        }
    }

    let subdirs = folder_listing
        .map(|listing| listing.subdirs)
        .unwrap_or_default();

    if app.library.books.is_empty() && subdirs.is_empty() {
        return main.child(
            div()
                .id("library-scroll")
                .w_full()
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.))
                .overflow_y_scroll()
                .track_scroll(&app.library_scroll)
                .child(div().child(app.render_empty_library(cx))),
        );
    }

    if indices.is_empty() && subdirs.is_empty() {
        let body = render_no_results(app, palette, query, cx);
        return main.child(
            div()
                .id("library-scroll")
                .w_full()
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.))
                .overflow_y_scroll()
                .track_scroll(&app.library_scroll)
                .child(body),
        );
    }

    let (list, scroll_handle) = if app.library.view == ViewMode::Grid {
        (
            render_grid(app, palette, &subdirs, indices, viewport_size, cx),
            app.library_scroll.clone(),
        )
    } else {
        (
            render_list(app, palette, &subdirs, indices, cx),
            app.library_list_scroll.0.borrow().base_handle.clone(),
        )
    };
    main.child(wrap_scroll(list, scroll_handle))
}

fn render_header(
    app: &mut IrisApp,
    stats: LibraryStats,
    palette: &Palette,
    visible_count: usize,
    subdir_count: usize,
    query: &str,
    cx: &mut Context<IrisApp>,
) -> Div {
    let total = stats.all;
    let reading = stats.reading;
    let mut subtitle = if matches!(app.nav, NavSection::Authors | NavSection::Formats) {
        match app.nav {
            NavSection::Authors => {
                let authors = plural_authors(stats.unique_authors);
                let books = plural_books(total);
                match app.lang() {
                    crate::i18n::Language::Ru => format!("{authors} · {books}"),
                    crate::i18n::Language::En => format!("{authors} · {books}"),
                }
            }
            NavSection::Formats => {
                let formats = stats.unique_formats;
                let books = plural_books(total);
                match app.lang() {
                    crate::i18n::Language::Ru => format!("{formats} форматов · {books}"),
                    crate::i18n::Language::En => format!("{formats} formats · {books}"),
                }
            }
            _ => String::new(),
        }
    } else if !query.trim().is_empty() {
        if app.nav == NavSection::Folder && subdir_count > 0 {
            format!(
                "{}: {} · {}",
                tr("Найдено", "Found"),
                plural_folders(subdir_count),
                plural_books(visible_count)
            )
        } else {
            format!(
                "{}: {}",
                tr("Найдено", "Found"),
                plural_books(visible_count)
            )
        }
    } else if app.nav == NavSection::Folder {
        if subdir_count > 0 && visible_count > 0 {
            format!(
                "{} · {}",
                plural_folders(subdir_count),
                plural_books(visible_count)
            )
        } else if subdir_count > 0 {
            plural_folders(subdir_count)
        } else {
            plural_books(visible_count)
        }
    } else if let Some(author) = &app.author_filter {
        format!("{} · {}", author, plural_books(visible_count))
    } else if let Some(format) = app.format_filter {
        format!(
            "{} · {}",
            format.label(app.lang()),
            plural_books(visible_count)
        )
    } else if app.nav == NavSection::All {
        if reading > 0 {
            match app.lang() {
                crate::i18n::Language::Ru => {
                    format!("{} · {} читаю", plural_books(total), reading)
                }
                crate::i18n::Language::En => {
                    format!("{} · {} reading", plural_books(total), reading)
                }
            }
        } else {
            plural_books(total)
        }
    } else {
        plural_books(visible_count)
    };
    if app.nav == NavSection::Reading && visible_count == 0 {
        subtitle = tr(
            "Здесь появятся книги, которые вы начали читать",
            "Books you start reading will appear here",
        )
        .to_string();
    }

    let sort_icon = match app.library.sort {
        SortMode::Recent => icons::CLOCK,
        SortMode::Added => icons::UPLOAD,
        SortMode::Title => icons::TYPE,
        SortMode::Author => icons::AUTHORS,
    };
    let view_icon = if app.library.view == ViewMode::Grid {
        icons::ROWS
    } else {
        icons::GRID
    };
    let sort_label = app.library.sort.label(app.lang());
    let is_grid = app.library.view == ViewMode::Grid;
    let sidebar_icon = if app.library.sidebar_hidden {
        icons::PANEL_LEFT_OPEN
    } else {
        icons::PANEL_LEFT_CLOSE
    };

    let show_search = !matches!(app.nav, NavSection::Authors | NavSection::Formats);
    let search = show_search.then(|| {
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .flex_1()
            .min_w(px(150.))
            .max_w(px(360.))
            .h(px(38.))
            .px(px(12.))
            .rounded(px(style::RADIUS_CONTROL))
            .bg(palette.surface)
            .border(px(style::STROKE_STRONG))
            .border_color(palette.border_strong)
            .child(crate::ui::icon(icons::SEARCH, 16.0, palette.accent_text))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .child(app.library_search.clone()),
            )
            .children((!query.is_empty()).then(|| {
                quiet_icon_button(
                    "library-search-clear",
                    icons::CLOSE,
                    13.0,
                    palette.text_soft,
                    palette,
                    cx.listener(|this, _, window, cx| {
                        this.library_search
                            .update(cx, |field, cx| field.clear(window, cx));
                        cx.notify();
                    }),
                )
            }))
    });

    let header_title = if app.nav == NavSection::Folder
        && let Some(current) = &app.folder_current
    {
        folder_display_name(current)
    } else {
        library_title(app.nav).to_string()
    };

    let title_row = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(16.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .flex_1()
                .min_w(px(0.))
                .child(
                    icon_button(
                        "toggle-sidebar",
                        sidebar_icon,
                        17.0,
                        palette.text_soft,
                        palette,
                        cx.listener(|this, _, _, cx| this.toggle_sidebar(cx)),
                    )
                    .flex_none(),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w(px(0.))
                        .max_w(px(260.))
                        .child(
                            div()
                                .font_family(ui_font())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(26.))
                                .line_height(px(30.))
                                .text_color(palette.text)
                                .truncate()
                                .child(header_title),
                        )
                        .child(
                            div()
                                .mt(px(2.))
                                .font_family(MONO)
                                .text_size(px(10.5))
                                .line_height(px(15.))
                                .text_color(
                                    if app.nav == NavSection::Reading && visible_count == 0 {
                                        palette.muted
                                    } else {
                                        palette.text_soft
                                    },
                                )
                                .truncate()
                                .child(subtitle),
                        ),
                )
                .children(search.map(|bar| bar.ml(px(8.)))),
        )
        .child(
            div()
                .flex()
                .items_center()
                .flex_none()
                .gap(px(6.))
                .children(app.import.busy.then(|| {
                    div()
                        .mr(px(6.))
                        .font_family(MONO)
                        .text_size(px(10.5))
                        .text_color(palette.muted)
                        .child(tr("Идёт импорт…", "Importing…"))
                }))
                .child(
                    div()
                        .id("sort-mode")
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .h(px(style::CONTROL_HEIGHT))
                        .px(px(10.))
                        .rounded(px(style::RADIUS_CONTROL))
                        .border(px(style::STROKE_STRONG))
                        .border_color(palette.border_strong)
                        .bg(palette.surface)
                        .cursor_pointer()
                        .text_size(px(12.))
                        .text_color(palette.text_soft)
                        .hover(|style| style.bg(palette.accent_soft))
                        .on_click(cx.listener(|this, _, _, cx| {
                            let index = SortMode::ALL
                                .iter()
                                .position(|mode| *mode == this.library.sort)
                                .unwrap_or(0);
                            this.library.sort = SortMode::ALL[(index + 1) % SortMode::ALL.len()];
                            this.schedule_save(cx);
                            cx.notify();
                        }))
                        .child(crate::ui::icon(sort_icon, 15.0, palette.accent_text))
                        .child(sort_label),
                )
                .child(
                    icon_button(
                        "toggle-view",
                        view_icon,
                        17.0,
                        palette.text_soft,
                        palette,
                        cx.listener(move |this, _, _, cx| {
                            this.library.view = if is_grid {
                                ViewMode::List
                            } else {
                                ViewMode::Grid
                            };
                            this.schedule_save(cx);
                            cx.notify();
                        }),
                    )
                    .size(px(style::CONTROL_HEIGHT)),
                )
                .child(
                    icon_button(
                        "open-global-settings",
                        icons::SETTINGS,
                        17.0,
                        palette.text_soft,
                        palette,
                        cx.listener(|this, _, window, cx| this.open_settings(window, cx)),
                    )
                    .size(px(style::CONTROL_HEIGHT)),
                ),
        );

    div()
        .flex()
        .flex_col()
        .flex_none()
        .px(px(32.))
        .pt(px(24.))
        .pb(px(16.))
        .child(title_row)
}

fn render_folder_bar(app: &IrisApp, palette: &Palette, cx: &mut Context<IrisApp>) -> Div {
    let crumbs = app.folder_breadcrumbs();
    if crumbs.is_empty() {
        return div().h(px(0.));
    }
    let can_up = app.can_navigate_folder_up();
    let rescan_root = app
        .folder_root
        .clone()
        .or_else(|| app.folder_current.clone());

    let mut row = div()
        .flex()
        .items_center()
        .gap(px(6.))
        .px(px(32.))
        .pb(px(10.))
        .min_w(px(0.));

    if can_up {
        row = row.child(icon_button(
            "folder-nav-up",
            icons::ARROW_LEFT,
            15.0,
            palette.text_soft,
            palette,
            cx.listener(|this, _, _, cx| {
                this.navigate_folder_up(cx);
            }),
        ));
    }

    let mut trail = div()
        .flex()
        .flex_1()
        .min_w(px(0.))
        .items_center()
        .flex_wrap()
        .gap(px(4.));

    let last = crumbs.len().saturating_sub(1);
    for (ix, (name, path)) in crumbs.into_iter().enumerate() {
        if ix > 0 {
            trail = trail.child(crate::ui::icon(icons::CHEVRON_RIGHT, 12.0, palette.muted));
        }
        let is_last = ix == last;
        if is_last {
            trail = trail.child(
                div()
                    .px(px(8.))
                    .py(px(4.))
                    .rounded(px(style::RADIUS_SMALL))
                    .border(px(style::STROKE_STRONG))
                    .border_color(palette.border_strong)
                    .bg(palette.accent_soft)
                    .font_family(MONO)
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.text)
                    .child(name),
            );
        } else {
            trail = trail.child(
                div()
                    .id(("folder-crumb", ix))
                    .px(px(8.))
                    .py(px(4.))
                    .rounded(px(style::RADIUS_SMALL))
                    .cursor_pointer()
                    .font_family(MONO)
                    .text_size(px(11.))
                    .text_color(palette.text_soft)
                    .hover(|style| style.bg(palette.accent_soft).text_color(palette.text))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_subfolder(path.clone(), cx);
                    }))
                    .child(name),
            );
        }
    }

    row = row.child(trail);
    if let Some(root) = rescan_root {
        row = row.child(
            div()
                .id("folder-rescan")
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.))
                .h(px(30.))
                .px(px(10.))
                .rounded(px(8.))
                .border(px(style::STROKE_STRONG))
                .border_color(palette.border_strong)
                .bg(palette.surface)
                .cursor_pointer()
                .font_family(MONO)
                .text_size(px(10.5))
                .text_color(palette.text_soft)
                .hover(|style| style.bg(palette.accent_soft).text_color(palette.text))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.rescan_folder(root.clone(), cx);
                }))
                .child(crate::ui::icon(icons::REFRESH, 13.0, palette.accent_text))
                .child(tr("Обновить", "Rescan")),
        );
    }
    row
}

fn render_filter_bar(
    app: &mut IrisApp,
    palette: &Palette,
    _query: &str,
    cx: &mut Context<IrisApp>,
) -> Div {
    let has_filter = app.format_filter.is_some() || app.author_filter.is_some();
    if !has_filter {
        return div().h(px(0.));
    }
    let mut bar = div()
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(32.))
        .pb(px(10.))
        .child(
            div()
                .font_family(MONO)
                .text_size(px(10.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.muted)
                .child(tr("ФИЛЬТР", "FILTER")),
        );
    if let Some(format) = app.format_filter {
        bar = bar.child(filter_chip(
            "filter-format",
            format.label(app.lang()).to_string(),
            palette,
            cx.listener(|this, _, _, cx| {
                this.format_filter = None;
                cx.notify();
            }),
        ));
    }
    if let Some(author) = app.author_filter.clone() {
        bar = bar.child(filter_chip(
            "filter-author",
            author,
            palette,
            cx.listener(|this, _, _, cx| {
                this.author_filter = None;
                cx.notify();
            }),
        ));
    }
    bar.child(
        div()
            .id("clear-filter-bar")
            .text_size(px(11.))
            .text_color(palette.accent_text)
            .cursor_pointer()
            .hover(|style| style.underline())
            .on_click(cx.listener(|this, _, _, cx| this.clear_filters(cx)))
            .child(tr("Сбросить", "Clear")),
    )
}

fn filter_chip(
    id: impl Into<ElementId>,
    label: String,
    palette: &Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(28.))
        .px(px(10.))
        .rounded(px(8.))
        .border(px(style::STROKE_STRONG))
        .border_color(palette.border_strong)
        .bg(palette.accent)
        .text_color(palette.on_accent)
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(label)
        .child(
            div()
                .id("filter-chip-close")
                .flex()
                .items_center()
                .justify_center()
                .size(px(18.))
                .rounded(px(style::RADIUS_BADGE))
                .cursor_pointer()
                .hover(|style| style.bg(palette.accent_hover))
                .on_click(on_click)
                .child(crate::ui::icon(icons::CLOSE, 9.0, palette.on_accent)),
        )
}

const GRID_GAP: f32 = 24.0;
const GRID_CARD_META_HEIGHT: f32 = 109.0;
const GRID_OVERSCAN_ROWS: usize = 1;
const FOLDER_CARD_HEIGHT: f32 = 74.0;
const FOLDER_GRID_GAP: f32 = 14.0;
const FOLDER_SECTION_BOTTOM_GAP: f32 = 14.0;

fn grid_row_window(
    scroll_top: f32,
    viewport_h: f32,
    top_pad: f32,
    bottom_pad: f32,
    row_stride: f32,
    row_count: usize,
    overscan: usize,
) -> (usize, usize) {
    if row_count == 0 || row_stride <= 0.0 {
        return (0, 0);
    }
    let viewport_h = viewport_h.max(1.0);
    let total_h = top_pad + bottom_pad + row_count as f32 * row_stride;
    let max_scroll = (total_h - viewport_h).max(0.0);
    let scroll_top = scroll_top.clamp(0.0, max_scroll);
    let visible_start = ((scroll_top - top_pad).max(0.0) / row_stride).floor() as usize;
    let visible_end = (((scroll_top + viewport_h - top_pad).max(0.0) / row_stride).ceil() as usize)
        .min(row_count);
    let start = visible_start.saturating_sub(overscan).min(row_count);
    let end = (visible_end + overscan).min(row_count);
    (start, end)
}

fn grid_metrics(
    viewport_width: f32,
    ui_scale: f32,
    sidebar_hidden: bool,
    item_count: usize,
) -> (usize, f32, f32) {
    let scale = ui_scale.max(0.5);
    let sidebar_width = if sidebar_hidden { 0.0 } else { SIDEBAR_WIDTH };
    let available = (viewport_width / scale - sidebar_width - 64.0).max(300.0);
    let columns = (((available + GRID_GAP) / (160.0 + GRID_GAP)).floor() as usize).max(1);
    let rounding_slack = columns as f32 * 2.0 + 4.0;
    let card_width = ((available - GRID_GAP * columns.saturating_sub(1) as f32 - rounding_slack)
        / columns as f32)
        .clamp(150.0, 224.0);
    let effective_columns = columns.min(item_count).max(1);
    let grid_width = effective_columns as f32 * card_width
        + effective_columns.saturating_sub(1) as f32 * GRID_GAP;
    (effective_columns, card_width, grid_width)
}

fn folder_grid_metrics(
    viewport_width: f32,
    ui_scale: f32,
    sidebar_hidden: bool,
    subdir_count: usize,
) -> (usize, f32, f32) {
    let scale = ui_scale.max(0.5);
    let sidebar_width = if sidebar_hidden { 0.0 } else { SIDEBAR_WIDTH };
    let available = (viewport_width / scale - sidebar_width - 64.0).max(300.0);
    let cols =
        (((available + FOLDER_GRID_GAP) / (210.0 + FOLDER_GRID_GAP)).floor() as usize).max(1);
    let rounding_slack = cols as f32 * 2.0 + 4.0;
    let card_width =
        ((available - FOLDER_GRID_GAP * cols.saturating_sub(1) as f32 - rounding_slack)
            / cols as f32)
            .clamp(180.0, 290.0);
    let effective_cols = cols.min(subdir_count).max(1);
    let grid_width = effective_cols as f32 * card_width
        + effective_cols.saturating_sub(1) as f32 * FOLDER_GRID_GAP;
    (effective_cols, card_width, grid_width)
}

fn render_grid(
    app: &IrisApp,
    palette: &Palette,
    subdirs: &[FolderSubdir],
    indices: Rc<Vec<usize>>,
    viewport_size: gpui::Size<gpui::Pixels>,
    cx: &mut Context<IrisApp>,
) -> AnyElement {
    let (effective_columns, card_width, grid_width) = grid_metrics(
        viewport_size.width.as_f32(),
        app.library.settings.ui_scale,
        app.library.sidebar_hidden,
        indices.len(),
    );
    let (folder_cols, folder_card_w, folder_grid_w) = folder_grid_metrics(
        viewport_size.width.as_f32(),
        app.library.settings.ui_scale,
        app.library.sidebar_hidden,
        subdirs.len(),
    );
    let folder_row_count = if subdirs.is_empty() {
        0
    } else {
        subdirs.len().div_ceil(folder_cols)
    };
    let folder_row_stride_unscaled = FOLDER_CARD_HEIGHT + FOLDER_GRID_GAP;
    let subdirs_block_h = if folder_row_count == 0 {
        0.0
    } else {
        folder_row_count as f32 * px(folder_row_stride_unscaled).as_f32()
            + px(FOLDER_SECTION_BOTTOM_GAP).as_f32()
    };

    let row_count = indices.len().div_ceil(effective_columns);
    let cover_height = card_width * 1.46;
    let row_stride_unscaled = cover_height + GRID_CARD_META_HEIGHT + GRID_GAP;
    let row_stride = px(row_stride_unscaled).as_f32().max(1.0);
    let top_pad = px(10.).as_f32() + subdirs_block_h;
    let bottom_pad_extra = px(8.).as_f32();
    let scroll_bounds_h = app.library_scroll.bounds().size.height.as_f32();
    let list_viewport_h = if scroll_bounds_h > 1.0 {
        scroll_bounds_h
    } else {
        (viewport_size.height.as_f32() - px(120.).as_f32()).max(400.0)
    };
    let scroll_top = (-app.library_scroll.offset().y.as_f32()).max(0.0);
    let (start_row, end_row) = grid_row_window(
        scroll_top,
        list_viewport_h,
        top_pad,
        bottom_pad_extra,
        row_stride,
        row_count,
        GRID_OVERSCAN_ROWS,
    );

    let weak = cx.entity().downgrade();
    let lang = app.lang();
    let section_width = if indices.is_empty() {
        folder_grid_w
    } else if subdirs.is_empty() {
        grid_width
    } else {
        grid_width.max(folder_grid_w)
    };
    let mut rows = div()
        .w_full()
        .pt(px(10.))
        .pb(px(8.))
        .flex()
        .flex_col()
        .items_center();

    if folder_row_count > 0 {
        let mut dir_section = div()
            .flex_none()
            .w_full()
            .pb(px(FOLDER_SECTION_BOTTOM_GAP))
            .flex()
            .flex_col()
            .items_center();
        for f_row in 0..folder_row_count {
            let start = f_row * folder_cols;
            let end = (start + folder_cols).min(subdirs.len());
            let cards = subdirs[start..end]
                .iter()
                .map(|dir| folder_card(dir, lang, palette, folder_card_w, &weak));
            dir_section = dir_section.child(
                div()
                    .flex_none()
                    .w_full()
                    .h(px(folder_row_stride_unscaled))
                    .pb(px(FOLDER_GRID_GAP))
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .w(px(section_width))
                            .flex()
                            .items_start()
                            .gap(px(FOLDER_GRID_GAP))
                            .children(cards),
                    ),
            );
        }
        rows = rows.child(dir_section);
    }

    if start_row > 0 {
        rows = rows.child(div().flex_none().h(gpui::px(start_row as f32 * row_stride)));
    }

    for row_ix in start_row..end_row {
        let start = row_ix * effective_columns;
        let end = (start + effective_columns).min(indices.len());
        let cards = indices[start..end]
            .iter()
            .map(|&index| book_card(app, index, palette, card_width, cover_height, &weak));
        rows = rows.child(
            div()
                .flex_none()
                .w_full()
                .h(px(row_stride_unscaled))
                .pb(px(GRID_GAP))
                .flex()
                .justify_center()
                .child(
                    div()
                        .w(px(section_width))
                        .flex()
                        .items_start()
                        .gap(px(GRID_GAP))
                        .children(cards),
                ),
        );
    }

    if end_row < row_count {
        rows = rows.child(
            div()
                .flex_none()
                .h(gpui::px((row_count - end_row) as f32 * row_stride)),
        );
    }

    div()
        .id("library-grid")
        .flex_1()
        .min_h(px(0.))
        .w_full()
        .overflow_y_scroll()
        .track_scroll(&app.library_scroll)
        .on_scroll(cx.listener(|_, _, _, cx| cx.notify()))
        .px(px(32.))
        .child(rows)
        .into_any_element()
}

fn book_card(
    app: &IrisApp,
    index: usize,
    palette: &Palette,
    width: f32,
    cover_height: f32,
    weak: &WeakEntity<IrisApp>,
) -> gpui::Stateful<Div> {
    let book = &app.library.books[index];
    let id = book.id;
    let title = book.title.clone();
    let lang = app.lang();
    let author = book.author_or_unknown(lang);
    let status = book.status_label(lang).to_string();
    let percent = book.percent();
    let reading = book.is_reading();
    let finished = book.finished;
    let missing = book.missing;
    let is_hovered = app.hovered_book == Some(id) && !app.settings_open && app.book_menu.is_none();

    let title_row = div()
        .flex()
        .items_start()
        .gap(px(4.))
        .h(px(36.))
        .child(
            div()
                .id(("book-title", id))
                .flex_1()
                .min_w(px(0.))
                .cursor_pointer()
                .text_size(px(13.))
                .line_height(px(17.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.text)
                .line_clamp(2)
                .overflow_hidden()
                .hover(|style| style.text_color(palette.accent_text))
                .on_click({
                    let entity = weak.clone();
                    move |_, window, cx| {
                        let _ = entity.update(cx, |this, cx| this.open_book(id, window, cx));
                    }
                })
                .child(title.clone()),
        )
        .child(
            div()
                .id(("book-more", id))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(22.))
                .rounded(px(style::RADIUS_SMALL))
                .cursor_pointer()
                .text_color(palette.muted)
                .hover(|style| style.bg(palette.accent_soft).text_color(palette.text))
                .on_click({
                    let entity = weak.clone();
                    move |_, _, cx| {
                        let _ = entity.update(cx, |this, cx| {
                            this.hovered_book = None;
                            this.book_menu = Some(id);
                            cx.notify();
                        });
                    }
                })
                .child(crate::ui::icon(icons::MORE, 15.0, palette.muted)),
        );

    let hover_title = is_hovered.then(|| {
        gpui::deferred(
            div()
                .id(("book-title-expanded", id))
                .absolute()
                .top(px(cover_height + 4.))
                .left(px(0.))
                .w(px(width))
                .cursor_pointer()
                .on_click({
                    let entity = weak.clone();
                    move |_, window, cx| {
                        let _ = entity.update(cx, |this, cx| this.open_book(id, window, cx));
                    }
                })
                .children(style::shadow_plate(
                    10.0,
                    style::SHADOW_OFFSET,
                    palette.border_strong,
                ))
                .child(
                    div()
                        .absolute()
                        .inset(px(style::STROKE_STRONG))
                        .rounded(px(10.0 - style::STROKE_STRONG))
                        .bg(palette.surface),
                )
                .child(
                    div()
                        .relative()
                        .w_full()
                        .px(px(26.))
                        .py(px(7.))
                        .text_size(px(13.))
                        .line_height(px(17.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.text)
                        .text_center()
                        .child(title)
                        .child(
                            div()
                                .id(("book-more-hover", id))
                                .absolute()
                                .top(px(5.))
                                .right(px(5.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .size(px(22.))
                                .rounded(px(style::RADIUS_SMALL))
                                .cursor_pointer()
                                .text_color(palette.muted)
                                .hover(|style| {
                                    style.bg(palette.accent_soft).text_color(palette.text)
                                })
                                .on_click({
                                    let entity = weak.clone();
                                    move |_, _, cx| {
                                        cx.stop_propagation();
                                        let _ = entity.update(cx, |this, cx| {
                                            this.hovered_book = None;
                                            this.book_menu = Some(id);
                                            cx.notify();
                                        });
                                    }
                                })
                                .child(crate::ui::icon(icons::MORE, 15.0, palette.muted)),
                        ),
                ),
        )
        .with_priority(2)
    });

    let status_color = if missing {
        palette.danger
    } else if finished {
        palette.success
    } else if reading {
        palette.accent_text
    } else {
        palette.muted
    };

    div()
        .id(("book-card", id))
        .relative()
        .flex()
        .flex_col()
        .flex_none()
        .w(px(width))
        .gap(px(7.))
        .on_hover({
            let entity = weak.clone();
            move |hovered: &bool, _, cx| {
                let _ = entity.update(cx, |this, cx| {
                    if *hovered {
                        if this.hovered_book != Some(id) {
                            this.hovered_book = Some(id);
                            cx.notify();
                        }
                    } else if this.hovered_book == Some(id) {
                        this.hovered_book = None;
                        cx.notify();
                    }
                });
            }
        })
        .child(
            div()
                .id(("book-cover", id))
                .cursor_pointer()
                .rounded(px(10.))
                .overflow_hidden()
                .on_click({
                    let entity = weak.clone();
                    move |_, window, cx| {
                        let _ = entity.update(cx, |this, cx| this.open_book(id, window, cx));
                    }
                })
                .child(book_cover(book, palette, width, cover_height)),
        )
        .child(title_row)
        .child(
            div()
                .h(px(16.))
                .text_size(px(11.5))
                .line_height(px(16.))
                .text_color(palette.text_soft)
                .truncate()
                .child(author),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(5.))
                .h(px(16.))
                .font_family(MONO)
                .text_size(px(10.))
                .text_color(status_color)
                .child(if finished {
                    crate::ui::icon(icons::CHECK, 11.0, status_color).into_any_element()
                } else {
                    div()
                        .size(px(5.))
                        .rounded_full()
                        .bg(status_color)
                        .into_any_element()
                })
                .child(if reading {
                    match lang {
                        crate::i18n::Language::Ru => format!("Читаю · {percent}%"),
                        crate::i18n::Language::En => format!("Reading · {percent}%"),
                    }
                } else if finished {
                    tr("Прочитано", "Finished").to_string()
                } else if missing {
                    tr("Файл не найден", "File missing").to_string()
                } else {
                    status
                }),
        )
        .child(
            div()
                .h(px(13.))
                .font_family(MONO)
                .text_size(px(9.5))
                .line_height(px(13.))
                .text_color(palette.muted.opacity(0.8))
                .truncate()
                .child(format!(
                    "{} · {}",
                    book.format.label(lang),
                    relative_time_for(book.opened_at.unwrap_or(book.added_at), lang)
                )),
        )
        .children(hover_title)
}

fn folder_card(
    subdir: &FolderSubdir,
    lang: crate::i18n::Language,
    palette: &Palette,
    width: f32,
    weak: &WeakEntity<IrisApp>,
) -> gpui::Stateful<Div> {
    let path = subdir.path.clone();
    let id = SharedString::from(format!("folder-card-{}", subdir.path.display()));
    let summary = if subdir.subfolder_count > 0 {
        format!(
            "{} · {}",
            plural_folders_for(subdir.subfolder_count, lang),
            plural_books(subdir.book_count)
        )
    } else {
        plural_books(subdir.book_count)
    };
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(12.))
        .w(px(width))
        .h(px(FOLDER_CARD_HEIGHT))
        .px(px(14.))
        .rounded(px(10.))
        .bg(palette.surface)
        .border(px(style::STROKE_STRONG))
        .border_color(palette.border_strong)
        .cursor_pointer()
        .hover(|style| style.bg(palette.accent_soft))
        .on_click({
            let entity = weak.clone();
            move |_, _, cx| {
                let _ = entity.update(cx, |this, cx| this.open_subfolder(path.clone(), cx));
            }
        })
        .child(
            div()
                .flex_none()
                .size(px(36.))
                .rounded(px(8.))
                .border(px(style::STROKE))
                .border_color(palette.border_strong)
                .bg(palette.accent_soft)
                .flex()
                .items_center()
                .justify_center()
                .child(crate::ui::icon(
                    icons::FOLDER_OPEN,
                    19.0,
                    palette.accent_text,
                )),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.text)
                        .truncate()
                        .child(subdir.name.clone()),
                )
                .child(
                    div()
                        .font_family(MONO)
                        .text_size(px(10.5))
                        .text_color(palette.muted)
                        .truncate()
                        .child(summary),
                ),
        )
        .child(crate::ui::icon(icons::CHEVRON_RIGHT, 15.0, palette.muted))
}

fn folder_row(
    subdir: &FolderSubdir,
    lang: crate::i18n::Language,
    palette: &Palette,
    weak: &WeakEntity<IrisApp>,
) -> gpui::Stateful<Div> {
    let path = subdir.path.clone();
    let id = SharedString::from(format!("folder-row-{}", subdir.path.display()));
    let summary = if subdir.subfolder_count > 0 {
        format!(
            "{} · {}",
            plural_folders_for(subdir.subfolder_count, lang),
            plural_books(subdir.book_count)
        )
    } else {
        plural_books(subdir.book_count)
    };
    div()
        .id(id)
        .w_full()
        .max_w(px(1080.))
        .h(px(88.))
        .flex()
        .items_center()
        .gap(px(14.))
        .px(px(12.))
        .py(px(9.))
        .rounded(px(10.))
        .bg(palette.surface)
        .border(px(style::STROKE_STRONG))
        .border_color(palette.border_strong)
        .cursor_pointer()
        .hover(|style| style.bg(palette.accent_soft))
        .on_click({
            let entity = weak.clone();
            move |_, _, cx| {
                let _ = entity.update(cx, |this, cx| this.open_subfolder(path.clone(), cx));
            }
        })
        .child(
            div()
                .flex_none()
                .w(px(46.))
                .h(px(68.))
                .rounded(px(8.))
                .border(px(style::STROKE))
                .border_color(palette.border_strong)
                .bg(palette.accent_soft)
                .flex()
                .items_center()
                .justify_center()
                .child(crate::ui::icon(
                    icons::FOLDER_OPEN,
                    21.0,
                    palette.accent_text,
                )),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(13.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.text)
                        .truncate()
                        .child(subdir.name.clone()),
                )
                .child(
                    div()
                        .font_family(MONO)
                        .text_size(px(10.5))
                        .text_color(palette.text_soft)
                        .truncate()
                        .child(summary),
                ),
        )
        .child(crate::ui::icon(icons::CHEVRON_RIGHT, 16.0, palette.muted))
}

fn render_list(
    app: &IrisApp,
    palette: &Palette,
    subdirs: &[FolderSubdir],
    indices: Rc<Vec<usize>>,
    cx: &mut Context<IrisApp>,
) -> AnyElement {
    let palette = *palette;
    let entity = cx.entity();
    let subdirs: Rc<Vec<FolderSubdir>> = Rc::new(subdirs.to_vec());
    let total = subdirs.len() + indices.len();
    uniform_list("library-list", total, move |range, _window, cx| {
        let app = entity.read(cx);
        let weak = entity.downgrade();
        let lang = app.lang();
        range
            .map(|ix| {
                let child = if ix < subdirs.len() {
                    folder_row(&subdirs[ix], lang, &palette, &weak)
                } else {
                    let index = indices[ix - subdirs.len()];
                    book_row(app, index, &palette, &weak)
                };
                div()
                    .w_full()
                    .pb(px(6.))
                    .flex()
                    .justify_center()
                    .child(child)
            })
            .collect()
    })
    .with_sizing_behavior(ListSizingBehavior::Auto)
    .track_scroll(&app.library_list_scroll)
    .flex_1()
    .min_h(px(0.))
    .w_full()
    .px(px(32.))
    .pt(px(8.))
    .pb(px(32.))
    .into_any_element()
}

fn book_row(
    app: &IrisApp,
    index: usize,
    palette: &Palette,
    weak: &WeakEntity<IrisApp>,
) -> gpui::Stateful<Div> {
    let book = &app.library.books[index];
    let id = book.id;
    let title = book.title.clone();
    let lang = app.lang();
    let author = book.author_or_unknown(lang);
    let percent = book.percent();
    let reading = book.is_reading();
    let finished = book.finished;
    let missing = book.missing;
    let format = book.format;
    let status = if missing {
        tr("Файл не найден", "File missing").to_string()
    } else if finished {
        tr("Прочитано", "Finished").to_string()
    } else if reading {
        match lang {
            crate::i18n::Language::Ru => format!("Читаю · {percent}%"),
            crate::i18n::Language::En => format!("Reading · {percent}%"),
        }
    } else {
        book.status_label(lang).to_string()
    };

    div()
        .id(("book-row", id))
        .w_full()
        .max_w(px(1080.))
        .h(px(88.))
        .flex()
        .items_center()
        .gap(px(14.))
        .px(px(12.))
        .py(px(9.))
        .rounded(px(10.))
        .bg(palette.surface)
        .border(px(style::STROKE_STRONG))
        .border_color(palette.border_strong)
        .cursor_pointer()
        .hover(|style| style.bg(palette.accent_soft))
        .on_click({
            let entity = weak.clone();
            move |_, window, cx| {
                let _ = entity.update(cx, |this, cx| this.open_book(id, window, cx));
            }
        })
        .child(book_cover(book, palette, 46.0, 68.0))
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .text_size(px(13.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.text)
                        .truncate()
                        .child(title),
                )
                .child(
                    div()
                        .font_family(MONO)
                        .text_size(px(10.5))
                        .text_color(palette.text_soft)
                        .truncate()
                        .child(author),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .child(format_badge(format, true, palette))
                        .child(
                            div()
                                .font_family(MONO)
                                .text_size(px(10.5))
                                .text_color(if finished {
                                    palette.success
                                } else if reading {
                                    palette.accent_text
                                } else if missing {
                                    palette.danger
                                } else {
                                    palette.muted
                                })
                                .child(status),
                        )
                        .child(
                            div()
                                .font_family(MONO)
                                .text_size(px(10.))
                                .text_color(palette.muted.opacity(0.75))
                                .child(human_size_for(book.size, lang)),
                        ),
                ),
        )
        .child(
            div()
                .w(px(100.))
                .flex()
                .flex_col()
                .items_end()
                .gap(px(5.))
                .child(
                    div()
                        .w_full()
                        .h(px(6.))
                        .rounded(px(3.))
                        .border(px(style::STROKE))
                        .border_color(palette.border)
                        .bg(palette.surface_soft)
                        .child(
                            div()
                                .h_full()
                                .rounded(px(2.))
                                .w(relative(book.progress.clamp(0.0, 1.0)))
                                .bg(palette.accent),
                        ),
                )
                .child(
                    div()
                        .text_size(px(9.5))
                        .font_family(MONO)
                        .text_color(palette.muted)
                        .child(format!("{percent}%")),
                ),
        )
        .child(
            div()
                .id(("book-row-more", id))
                .flex()
                .items_center()
                .justify_center()
                .size(px(30.))
                .rounded(px(style::RADIUS_SMALL))
                .cursor_pointer()
                .hover(|style| style.bg(palette.accent_soft))
                .on_click({
                    let entity = weak.clone();
                    move |_, _, cx| {
                        cx.stop_propagation();
                        let _ = entity.update(cx, |this, cx| {
                            this.book_menu = Some(id);
                            cx.notify();
                        });
                    }
                })
                .child(crate::ui::icon(icons::MORE, 16.0, palette.text_soft)),
        )
}

fn render_no_results(
    _app: &mut IrisApp,
    palette: &Palette,
    query: &str,
    cx: &mut Context<IrisApp>,
) -> Div {
    let lang = current();
    let message = if !query.trim().is_empty() {
        match lang {
            crate::i18n::Language::Ru => {
                format!("По запросу «{}» ничего не найдено", query.trim())
            }
            crate::i18n::Language::En => {
                format!("Nothing matches “{}”", query.trim())
            }
        }
    } else {
        tr(
            "В этом разделе пока нет книг",
            "Nothing in this section yet",
        )
        .to_string()
    };
    div()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .py(px(70.))
        .gap(px(10.))
        .child(crate::ui::icon(icons::SEARCH, 38.0, palette.muted))
        .child(
            div()
                .font_family(ui_font())
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(21.))
                .text_color(palette.text)
                .child(message),
        )
        .child(
            div()
                .text_size(px(12.))
                .text_color(palette.text_soft)
                .child(tr(
                    "Попробуйте изменить запрос или сбросить фильтры",
                    "Try another query or clear the filters",
                )),
        )
        .child(action_button(
            "no-results-clear",
            tr("Показать все книги", "Show all books"),
            None,
            ButtonKind::Secondary,
            palette,
            cx.listener(|this, _, window, cx| {
                this.clear_filters(cx);
                this.library_search
                    .update(cx, |field, cx| field.clear(window, cx));
                cx.notify();
            }),
        ))
}

fn render_authors(
    app: &mut IrisApp,
    palette: &Palette,
    viewport_width: f32,
    cx: &mut Context<IrisApp>,
) -> AnyElement {
    let authors = app.authors_summary_cached();
    let scale = app.library.settings.ui_scale.max(0.5);
    let sidebar_width = if app.library.sidebar_hidden {
        0.0
    } else {
        SIDEBAR_WIDTH
    };
    let available = (viewport_width / scale - sidebar_width - 64.0).max(296.0);
    let cols = (((available + 12.0) / (296.0 + 12.0)).floor() as usize).max(1);
    let row_count = authors.len().div_ceil(cols);
    let palette = *palette;
    let entity = cx.entity();

    uniform_list("library-authors", row_count, move |range, _window, cx| {
        let weak = entity.downgrade();
        let _ = cx;
        range
            .map(|row_ix| {
                let start = row_ix * cols;
                let end = (start + cols).min(authors.len());
                let cards = authors[start..end].iter().map(|entry| {
                    let author_click = entry.author.clone();
                    let entity = weak.clone();
                    div()
                        .id(SharedString::from(format!("author-{}", entry.author)))
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .w(px(296.))
                        .h(px(92.))
                        .p(px(13.))
                        .rounded(px(10.))
                        .bg(palette.surface)
                        .border(px(style::STROKE_STRONG))
                        .border_color(palette.border_strong)
                        .cursor_pointer()
                        .hover(|style| style.bg(palette.accent_soft))
                        .on_click(move |_, _, cx| {
                            let _ = entity.update(cx, |this, cx| {
                                this.nav = NavSection::All;
                                this.folder_root = None;
                                this.folder_current = None;
                                this.author_filter = Some(author_click.clone());
                                this.format_filter = None;
                                this.reset_library_scroll();
                                cx.notify();
                            });
                        })
                        .child(avatar(&entry.author, 46.0, &palette))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .flex()
                                .flex_col()
                                .gap(px(3.))
                                .child(
                                    div()
                                        .text_size(px(13.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(palette.text)
                                        .truncate()
                                        .child(entry.author.clone()),
                                )
                                .child(
                                    div()
                                        .font_family(MONO)
                                        .text_size(px(10.5))
                                        .text_color(palette.accent_text)
                                        .child(plural_books(entry.count)),
                                )
                                .child(
                                    div()
                                        .font_family(MONO)
                                        .text_size(px(9.5))
                                        .line_height(px(13.))
                                        .text_color(palette.muted)
                                        .line_clamp(2)
                                        .overflow_hidden()
                                        .child(entry.titles.join(" · ")),
                                ),
                        )
                        .child(crate::ui::icon(icons::CHEVRON_RIGHT, 15.0, palette.muted))
                });
                div()
                    .w_full()
                    .pb(px(12.))
                    .flex()
                    .items_start()
                    .gap(px(12.))
                    .children(cards)
            })
            .collect()
    })
    .with_sizing_behavior(ListSizingBehavior::Auto)
    .track_scroll(&app.library_list_scroll)
    .flex_1()
    .min_h(px(0.))
    .w_full()
    .px(px(32.))
    .pt(px(10.))
    .pb(px(32.))
    .into_any_element()
}

fn render_formats(app: &IrisApp, palette: &Palette, cx: &mut Context<IrisApp>) -> Div {
    const ORDER: [Format; 8] = [
        Format::Pdf,
        Format::Djvu,
        Format::Docx,
        Format::Pptx,
        Format::Xlsx,
        Format::Markdown,
        Format::Txt,
        Format::Source,
    ];
    let mut format_counts: Vec<(Format, usize, u64)> = Vec::new();
    for format in ORDER {
        let mut count = 0usize;
        let mut size = 0u64;
        for book in &app.library.books {
            if book.format == format {
                count += 1;
                size += book.size;
            }
        }
        if count > 0 {
            format_counts.push((format, count, size));
        }
    }
    format_counts.sort_by_key(|entry| std::cmp::Reverse(entry.1));

    let mut grid = div()
        .flex()
        .flex_wrap()
        .items_start()
        .gap(px(14.))
        .px(px(32.))
        .pt(px(10.))
        .pb(px(32.));

    for (format, count, size) in format_counts {
        let color: Hsla = rgb(format.color()).into();
        let format_for_click = format;
        grid = grid.child(
            div()
                .id(format.badge())
                .flex()
                .flex_col()
                .justify_between()
                .w(px(240.))
                .h(px(122.))
                .p(px(16.))
                .rounded(px(10.))
                .bg(palette.surface)
                .border(px(style::STROKE_STRONG))
                .border_color(palette.border_strong)
                .cursor_pointer()
                .hover(|style| style.bg(palette.accent_soft))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.nav = NavSection::All;
                    this.folder_root = None;
                    this.folder_current = None;
                    this.format_filter = Some(format_for_click);
                    this.author_filter = None;
                    this.reset_library_scroll();
                    cx.notify();
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .h(px(34.))
                                .px(px(10.))
                                .rounded(px(8.))
                                .border(px(style::STROKE))
                                .border_color(palette.border_strong)
                                .bg(color)
                                .font_family(MONO)
                                .text_size(px(12.))
                                .font_weight(FontWeight::BOLD)
                                .text_color(white())
                                .child(format.badge()),
                        )
                        .child(crate::ui::icon(icons::CHEVRON_RIGHT, 16.0, palette.muted)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(14.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.text)
                                .child(format.label(current())),
                        )
                        .child(
                            div()
                                .font_family(MONO)
                                .text_size(px(10.5))
                                .text_color(palette.muted)
                                .child(format!(
                                    "{} · {}",
                                    plural_books(count),
                                    human_size_for(size, current())
                                )),
                        ),
                ),
        );
    }
    div().child(grid)
}

pub(crate) fn render_book_menu(app: &mut IrisApp, cx: &mut Context<IrisApp>) -> AnyElement {
    let palette = app.palette();
    let Some(id) = app.book_menu else {
        return div().into_any_element();
    };
    let Some(book) = app.book_by_id(id) else {
        return div().into_any_element();
    };
    let title = book.title.clone();
    let lang = app.lang();
    let author = book.author_or_unknown(lang);
    let path = book.path.to_string_lossy().to_string();
    let favorite = book.favorite;
    let finished = book.finished;
    let missing = book.missing;
    let format = book.format;
    let size = human_size_for(book.size, lang);
    let cover_book = book.clone();
    let progress = book.progress;
    let bookmarks = book.bookmarks.len();

    let mut panel = div()
        .id("book-menu-panel")
        .flex()
        .flex_col()
        .w_full()
        .max_h(px(680.0 - 2.0 * style::STROKE_STRONG))
        .overflow_y_scroll()
        .rounded(px(style::RADIUS_CARD - style::STROKE_STRONG))
        .bg(palette.surface)
        .on_click(|_, _, cx| cx.stop_propagation());

    panel = panel.child(
        div()
            .flex()
            .gap(px(16.))
            .p(px(20.))
            .child(book_cover(&cover_book, &palette, 78.0, 114.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(format_badge(format, false, &palette))
                    .child(
                        div()
                            .mt(px(2.))
                            .font_family(ui_font())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(19.))
                            .line_height(px(24.))
                            .text_color(palette.text)
                            .line_clamp(3)
                            .overflow_hidden()
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(palette.text_soft)
                            .line_clamp(1)
                            .child(author),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(5.))
                            .mt(px(4.))
                            .child(kv_chip(
                                tr("Прогресс", "Progress"),
                                format!("{}%", (progress * 100.0).round()),
                                &palette,
                            ))
                            .child(kv_chip(
                                tr("Закладки", "Bookmarks"),
                                bookmarks.to_string(),
                                &palette,
                            )),
                    )
                    .child(
                        div()
                            .font_family(MONO)
                            .text_size(px(10.))
                            .text_color(palette.muted)
                            .line_clamp(1)
                            .child(format!("{size} · {}", file_name_of(&path))),
                    ),
            ),
    );

    if missing {
        panel = panel.child(
            div()
                .mx(px(20.))
                .mb(px(10.))
                .px(px(12.))
                .py(px(9.))
                .rounded(px(8.))
                .border(px(style::STROKE))
                .border_color(palette.danger)
                .bg(palette.danger.opacity(0.1))
                .text_size(px(11.5))
                .text_color(palette.danger)
                .child(tr(
                    "Файл перемещён или удалён. Найдите книгу заново или уберите её из библиотеки.",
                    "The file was moved or deleted. Find the book again or remove it from your library.",
                )),
        );
    }

    panel = panel
        .child(divider(&palette))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .p(px(10.))
                .child(menu_action(
                    "book-menu-read",
                    tr("Читать", "Read"),
                    icons::BOOK_OPEN,
                    palette.text_soft,
                    &palette,
                    cx.listener(move |this, _, window, cx| {
                        this.open_book(id, window, cx);
                    }),
                ))
                .child(menu_action(
                    "book-menu-favorite",
                    if favorite {
                        tr("Убрать из избранного", "Remove from favourites")
                    } else {
                        tr("Добавить в избранное", "Add to favourites")
                    },
                    if favorite {
                        icons::STAR_FILLED
                    } else {
                        icons::STAR
                    },
                    if favorite {
                        palette.warning
                    } else {
                        palette.text_soft
                    },
                    &palette,
                    cx.listener(move |this, _, _, cx| {
                        if let Some(index) = this.book_index(id) {
                            this.library.books[index].favorite = !favorite;
                            this.mark_library_dirty();
                            this.schedule_save(cx);
                        }
                        cx.notify();
                    }),
                ))
                .child(menu_action(
                    "book-menu-finished",
                    if finished {
                        tr("Отметить как непрочитанную", "Mark as unread")
                    } else {
                        tr("Отметить прочитанной", "Mark as finished")
                    },
                    if finished { icons::CHECK } else { icons::CLOCK },
                    if finished {
                        palette.success
                    } else {
                        palette.text_soft
                    },
                    &palette,
                    cx.listener(move |this, _, _, cx| {
                        if let Some(index) = this.book_index(id) {
                            let book = &mut this.library.books[index];
                            if finished {
                                book.finished = false;
                                book.progress = 0.0;
                                book.page = 0;
                            } else {
                                book.finished = true;
                                book.progress = 1.0;
                                book.page = book.total_pages.saturating_sub(1);
                            }
                        }
                        this.mark_library_dirty();
                        this.schedule_save(cx);
                        cx.notify();
                    }),
                ))
                .child(menu_action(
                    "book-menu-remove",
                    tr("Убрать из библиотеки", "Remove from library"),
                    icons::TRASH,
                    palette.danger,
                    &palette,
                    cx.listener(move |this, _, _, cx| {
                        if let Some(index) = this.book_index(id) {
                            this.library.books.remove(index);
                            this.mark_library_dirty();
                        }
                        this.book_menu = None;
                        this.schedule_save(cx);
                        this.toast(
                            tr("Книга убрана из библиотеки", "Book removed from library"),
                            false,
                            cx,
                        );
                        cx.notify();
                    }),
                )),
        )
        .child(
            div()
                .px(px(20.))
                .pb(px(16.))
                .pt(px(4.))
                .font_family(MONO)
                .text_size(px(9.5))
                .line_height(px(13.))
                .text_color(palette.muted)
                .child(path),
        );

    let card = div()
        .id("book-menu-card")
        .relative()
        .flex()
        .flex_col()
        .w(px(438.))
        .p(px(style::STROKE_STRONG))
        .on_click(|_, _, cx| cx.stop_propagation())
        .children(style::shadow_plate(
            style::RADIUS_CARD,
            style::SHADOW_OFFSET,
            palette.border_strong,
        ))
        .child(panel);

    div()
        .id("book-menu-overlay")
        .absolute()
        .top(px(0.))
        .left(px(0.))
        .right(px(0.))
        .bottom(px(0.))
        .flex()
        .items_center()
        .justify_center()
        .bg(gpui::rgba(0x00000055))
        .child(card)
        .on_click(cx.listener(|this, _, _, cx| {
            this.book_menu = None;
            cx.notify();
        }))
        .into_any_element()
}

fn menu_action(
    id: &'static str,
    label: impl Into<SharedString>,
    icon_data: &'static [u8],
    tint: Hsla,
    palette: &Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(10.))
        .h(px(34.))
        .px(px(10.))
        .rounded(px(8.))
        .cursor_pointer()
        .hover(|style| style.bg(palette.accent_soft))
        .on_click(on_click)
        .child(crate::ui::icon(icon_data, 16.0, tint))
        .child(
            div()
                .text_size(px(12.8))
                .text_color(palette.text)
                .child(label.into().to_string()),
        )
}

fn file_name_of(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(path)
        .to_string()
}

fn plural_authors(count: usize) -> String {
    current().count(count, "автор", "автора", "авторов", "author", "authors")
}

fn plural_folders(count: usize) -> String {
    plural_folders_for(count, current())
}

fn plural_folders_for(count: usize, lang: crate::i18n::Language) -> String {
    lang.count(
        count,
        "каталог",
        "каталога",
        "каталогов",
        "folder",
        "folders",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_metrics_stay_within_available_width() {
        for &viewport in &[920.0_f32, 1280.0, 1536.0, 1670.0, 1920.0, 2560.0] {
            for &scale in &[0.85_f32, 1.0, 1.15, 1.25, 1.45] {
                for &sidebar_hidden in &[false, true] {
                    let sidebar_width = if sidebar_hidden { 0.0 } else { SIDEBAR_WIDTH };
                    let available = (viewport / scale - sidebar_width - 64.0).max(300.0);
                    let (cols, card_width, grid_width) =
                        grid_metrics(viewport, scale, sidebar_hidden, 18);
                    assert!(cols >= 1);
                    assert!((150.0..=224.0).contains(&card_width));
                    assert!(
                        grid_width <= available + 0.01,
                        "grid_width {grid_width} > available {available} (viewport={viewport}, scale={scale}, sidebar_hidden={sidebar_hidden})"
                    );
                }
            }
        }
    }

    #[test]
    fn grid_row_window_prerenders_overscan_rows_and_clamps_bounds() {
        assert_eq!(grid_row_window(0.0, 800.0, 10.0, 8.0, 360.0, 0, 1), (0, 0));

        // At top of a 20-row grid: rows 0..3 are visible, overscan adds row 3 (end=4).
        assert_eq!(grid_row_window(0.0, 800.0, 10.0, 8.0, 360.0, 20, 1), (0, 4));

        // Scrolled down into row 4: visible 4..7, overscan yields 3..8.
        assert_eq!(
            grid_row_window(1500.0, 800.0, 10.0, 8.0, 360.0, 20, 1),
            (3, 8)
        );

        // Shrinking row_count clamps stale scroll_top back to valid range.
        assert_eq!(
            grid_row_window(5000.0, 800.0, 10.0, 8.0, 360.0, 2, 1),
            (0, 2)
        );
    }
}
