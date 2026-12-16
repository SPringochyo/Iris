//! Global preferences dialog.
//!
//! Controls the interface language, UI scale, Material 3 accent colour and the
//! neutral theme. Reader typography remains in the reading-settings drawer.

use gpui::prelude::*;
use gpui::{AnyElement, ClickEvent, Context, Div, FontWeight, Window, div, white};

use crate::app::IrisApp;
use crate::i18n::{Language, tr};
use crate::theme::{AccentColor, Palette, SERIF, ThemeKind, ui_font};
use crate::ui::metrics::px;
use crate::ui::{icons, section_title};

const DIALOG_WIDTH: f32 = 620.0;

/// Renders the modal preferences surface above the current screen.
pub(crate) fn render_settings_modal(
    app: &mut IrisApp,
    progress: f32,
    window: &Window,
    cx: &mut Context<IrisApp>,
) -> AnyElement {
    let palette = app.palette();
    let lang = app.lang();
    let settings = app.library.settings.clone();
    let interactive = app.settings_open;
    let fade = progress.clamp(0.0, 1.0);
    let frame_scale = 0.94 + 0.06 * progress.clamp(0.0, 1.04);
    let offset_y = 14.0 * (1.0 - progress.clamp(0.0, 1.04));
    let ui_scale = crate::ui::metrics::scale();
    let body_max_h = (window.viewport_size().height.as_f32() / ui_scale - 44.0).clamp(280.0, 820.0);

    let body = div()
        .id("settings-dialog-scroll")
        .flex()
        .flex_col()
        .flex_none()
        .w(px(DIALOG_WIDTH))
        .max_h(px(body_max_h))
        .overflow_y_scroll()
        .child(
            div()
                .flex()
                .items_start()
                .justify_between()
                .gap(px(16.))
                .p(px(24.))
                .pb(px(12.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(14.))
                        .child(
                            div()
                                .size(px(48.))
                                .rounded_full()
                                .bg(palette.accent_soft)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(crate::ui::icon(icons::SETTINGS, 23.0, palette.accent)),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .text_size(px(22.))
                                        .line_height(px(28.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .font_family(ui_font())
                                        .text_color(palette.text)
                                        .child(tr("Настройки", "Settings")),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(palette.text_soft)
                                        .child(tr(
                                            "Интерфейс, язык и акцент приложения",
                                            "Interface, language and app accent",
                                        )),
                                ),
                        ),
                )
                .child(crate::ui::icon_button(
                    "settings-close",
                    icons::CLOSE,
                    16.0,
                    palette.muted,
                    palette.hover,
                    cx.listener(|this, _, window, cx| this.close_settings(window, cx)),
                )),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(22.))
                .px(px(24.))
                .pb(px(24.))
                .child(settings_section(
                    tr("Язык интерфейса", "Interface language"),
                    &palette,
                    div()
                        .flex()
                        .gap(px(8.))
                        .children(Language::ALL.into_iter().map(|language| {
                            let active = settings.language == language;
                            choice_chip(
                                language.tag(),
                                language.label(),
                                active,
                                &palette,
                                cx.listener(move |this, _, _, cx| {
                                    this.set_language(language, cx)
                                }),
                            )
                            .flex_1()
                        })),
                ))
                .child(settings_section(
                    tr("Масштаб интерфейса", "Interface scale"),
                    &palette,
                    div()
                        .flex()
                        .gap(px(8.))
                        .children([0.9_f32, 1.0, 1.1, 1.25].into_iter().enumerate().map(
                            |(index, value)| {
                                let active = (settings.ui_scale - value).abs() < 0.01;
                                choice_chip(
                                    ("ui-scale", index),
                                    format!("{:.0}%", value * 100.0),
                                    active,
                                    &palette,
                                    cx.listener(move |this, _, _, cx| {
                                        this.set_ui_scale(value, cx)
                                    }),
                                )
                                .flex_1()
                            },
                        )),
                ))
                .child(settings_section(
                    tr("Акцентный цвет", "Accent colour"),
                    &palette,
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(10.))
                        .children(AccentColor::ALL.into_iter().enumerate().map(
                            |(index, accent)| {
                                let active = settings.accent == accent;
                                let swatch = accent.swatch();
                                div()
                                    .id(("accent", index))
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .h(px(40.))
                                    .px(px(10.))
                                    .rounded_full()
                                    .cursor_pointer()
                                    .border_1()
                                    .border_color(if active {
                                        palette.accent
                                    } else {
                                        palette.border
                                    })
                                    .bg(if active {
                                        palette.accent_soft
                                    } else {
                                        palette.surface
                                    })
                                    .hover(move |style| {
                                        style.border_color(palette.accent.opacity(0.55))
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.set_accent(accent, cx)
                                    }))
                                    .child(
                                        div()
                                            .size(px(20.))
                                            .rounded_full()
                                            .bg(swatch)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(if active {
                                                crate::ui::icon(icons::CHECK, 11.0, white())
                                                    .into_any_element()
                                            } else {
                                                div().into_any_element()
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .font_weight(if active {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::NORMAL
                                            })
                                            .text_color(if active {
                                                palette.accent
                                            } else {
                                                palette.text_soft
                                            })
                                            .child(accent.label(lang)),
                                    )
                            },
                        )),
                ))
                .child(settings_section(
                    tr("Тема оформления", "Appearance theme"),
                    &palette,
                    div()
                        .flex()
                        .gap(px(10.))
                        .children(ThemeKind::ALL.into_iter().enumerate().map(|(kind_index, kind)| {
                            let active = settings.theme == kind;
                            let preview = kind.palette(settings.accent);
                            div()
                                .id(("theme", kind_index))
                                .flex()
                                .flex_col()
                                .gap(px(7.))
                                .flex_1()
                                .cursor_pointer()
                                .rounded_2xl()
                                .border_1()
                                .border_color(if active {
                                    palette.accent
                                } else {
                                    palette.border
                                })
                                .bg(preview.bg)
                                .p(px(8.))
                                .hover(move |style| {
                                    style.border_color(palette.accent.opacity(0.55))
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_theme(kind, cx)
                                }))
                                .child(
                                    div()
                                        .h(px(52.))
                                        .w_full()
                                        .rounded_xl()
                                        .bg(preview.reading_bg)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(18.))
                                        .font_family(SERIF)
                                        .text_color(preview.reading_text)
                                        .child("Aa"),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_center()
                                        .text_color(preview.text_soft)
                                        .child(kind.label(lang)),
                                )
                        })),
                ))
                .child(
                    div()
                        .text_size(px(10.5))
                        .line_height(px(15.))
                        .text_color(palette.muted)
                        .child(tr(
                            "Масштаб интерфейса не влияет на масштаб документа. Масштаб документа меняется сочетанием Ctrl + колесо мыши.",
                            "Interface scale does not affect document zoom. Document zoom is changed with Ctrl + mouse wheel.",
                        )),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .pt(px(4.))
                        .child(crate::ui::action_button(
                            "settings-done",
                            tr("Готово", "Done"),
                            None,
                            crate::ui::ButtonKind::Primary,
                            &palette,
                            cx.listener(|this, _, window, cx| this.close_settings(window, cx)),
                        )),
                ),
        );

    let mut panel = div()
        .id("settings-dialog")
        .relative()
        .flex()
        .flex_col()
        .items_center()
        .w(px(DIALOG_WIDTH * frame_scale))
        .mt(px(offset_y))
        .overflow_hidden()
        .rounded_3xl()
        .bg(palette.surface)
        .border_1()
        .border_color(palette.border)
        .shadow_lg()
        .opacity(fade)
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .child(body);
    if interactive {
        panel = panel.on_click(|_, _, cx| cx.stop_propagation());
    }

    let mut scrim = div()
        .id("settings-scrim")
        .occlude()
        .absolute()
        .top(px(0.))
        .left(px(0.))
        .right(px(0.))
        .bottom(px(0.))
        .flex()
        .items_center()
        .justify_center()
        .bg(palette.scrim.opacity(fade))
        .p(px(22.))
        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
        .on_scroll(|_, _, cx| cx.stop_propagation());
    if interactive {
        scrim = scrim.on_click(cx.listener(|this, _, window, cx| this.close_settings(window, cx)));
    }

    scrim.child(panel).into_any_element()
}

fn settings_section(title: &str, palette: &Palette, body: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(9.))
        .child(section_title(title, palette))
        .child(body)
}

fn choice_chip(
    id: impl Into<gpui::ElementId>,
    label: impl Into<gpui::SharedString>,
    active: bool,
    palette: &Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .h(px(42.))
        .px(px(14.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .cursor_pointer()
        .border_1()
        .border_color(if active {
            palette.accent
        } else {
            palette.border
        })
        .bg(if active {
            palette.accent_soft
        } else {
            palette.surface
        })
        .text_size(px(12.))
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        })
        .text_color(if active {
            palette.accent
        } else {
            palette.text_soft
        })
        .hover(move |style| style.bg(palette.hover))
        .on_click(on_click)
        .child(label.into())
}
