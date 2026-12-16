//! Global preferences dialog.
//!
//! Controls the interface language, UI scale, live hex accent and the neutral
//! theme. Reader typography remains in the reading-settings drawer.

use gpui::prelude::*;
use gpui::{AnyElement, ClickEvent, Context, Div, FontWeight, Hsla, Window, div, rgb};

use crate::app::IrisApp;
use crate::i18n::{Language, tr};
use crate::theme::{AccentColor, MONO, Palette, SERIF, ThemeKind, ui_font};
use crate::ui::metrics::px;
use crate::ui::{icons, section_title, style};

const DIALOG_WIDTH: f32 = 620.0;

fn accent_hsla(accent: AccentColor) -> Hsla {
    let [r, g, b] = accent.rgb();
    let hex = (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b);
    rgb(hex).into()
}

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
    let hex_text = app.accent_hex.read(cx).text();
    let accent_valid = AccentColor::parse(&hex_text).is_some();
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
        .w_full()
        .max_h(px(body_max_h))
        .overflow_y_scroll()
        .child(
            div()
                .flex()
                .items_start()
                .justify_between()
                .gap(px(16.))
                .p(px(22.))
                .pb(px(12.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .child(
                            div()
                                .size(px(44.))
                                .rounded(px(style::RADIUS_CONTROL))
                                .border(px(style::STROKE_STRONG))
                                .border_color(palette.border_strong)
                                .bg(palette.accent)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(crate::ui::icon(
                                    icons::SETTINGS,
                                    21.0,
                                    palette.on_accent,
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .text_size(px(21.))
                                        .line_height(px(26.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .font_family(ui_font())
                                        .text_color(palette.text)
                                        .child(tr("Настройки", "Settings")),
                                )
                                .child(
                                    div()
                                        .font_family(MONO)
                                        .text_size(px(10.5))
                                        .text_color(palette.muted)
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
                    palette.text_soft,
                    &palette,
                    cx.listener(|this, _, window, cx| this.close_settings(window, cx)),
                )),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(20.))
                .px(px(22.))
                .pb(px(22.))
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
                        .flex_col()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .child(
                                    div()
                                        .font_family(MONO)
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(palette.muted)
                                        .child("HEX"),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .h(px(38.))
                                        .w(px(180.))
                                        .px(px(10.))
                                        .rounded(px(style::RADIUS_CONTROL))
                                        .border(px(style::STROKE_STRONG))
                                        .border_color(if accent_valid {
                                            palette.border_strong
                                        } else {
                                            palette.danger
                                        })
                                        .bg(palette.surface)
                                        .child(app.accent_hex.clone()),
                                )
                                .child(
                                    div()
                                        .size(px(36.))
                                        .rounded(px(style::RADIUS_CONTROL))
                                        .border(px(style::STROKE_STRONG))
                                        .border_color(palette.border_strong)
                                        .bg(palette.accent)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(crate::ui::icon(
                                            icons::CHECK,
                                            16.0,
                                            palette.on_accent,
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .children(AccentColor::PRESETS.into_iter().enumerate().map(
                                    |(index, preset)| {
                                        let active = preset == settings.accent;
                                        let fill = accent_hsla(preset);
                                        div()
                                            .id(("accent-preset", index))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .size(px(28.))
                                            .rounded(px(style::RADIUS_SMALL))
                                            .border(px(style::STROKE_STRONG))
                                            .border_color(palette.border_strong)
                                            .bg(fill)
                                            .cursor_pointer()
                                            .hover(move |style| style.opacity(0.86))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.set_accent(preset, cx);
                                                this.accent_hex.update(cx, |field, cx| {
                                                    field.set_text(preset.to_hex(), window, cx)
                                                });
                                            }))
                                            .when(active, |button| {
                                                button.child(crate::ui::icon(
                                                    icons::CHECK,
                                                    14.0,
                                                    palette.on_accent,
                                                ))
                                            })
                                    },
                                )),
                        )
                        .child(
                            div()
                                .h(px(16.))
                                .flex()
                                .items_center()
                                .font_family(MONO)
                                .text_size(px(10.5))
                                .text_color(if accent_valid {
                                    palette.muted
                                } else {
                                    palette.danger
                                })
                                .child(if accent_valid {
                                    tr("Применяется сразу", "Applies immediately")
                                } else {
                                    tr(
                                        "Введите HEX-код из 6 цифр: #RRGGBB",
                                        "Enter a 6-digit HEX code: #RRGGBB",
                                    )
                                }),
                        ),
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
                                .rounded(px(10.))
                                .border(px(style::STROKE_STRONG))
                                .border_color(palette.border_strong)
                                .bg(preview.bg)
                                .p(px(8.))
                                .hover(move |style| style.border_color(palette.border_strong))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_theme(kind, cx)
                                }))
                                .child(
                                    div()
                                        .h(px(52.))
                                        .w_full()
                                        .rounded(px(8.))
                                        .border(px(style::STROKE))
                                        .border_color(preview.border_strong)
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
                                .child(
                                    div()
                                        .h(px(4.))
                                        .w_full()
                                        .rounded(px(2.))
                                        .bg(if active {
                                            palette.accent
                                        } else {
                                            preview.bg
                                        }),
                                )
                        })),
                ))
                .child(
                    div()
                        .font_family(MONO)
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
                        .pt(px(2.))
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
        .p(px(style::STROKE_STRONG))
        .opacity(fade)
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .children(style::shadow_plate(
            style::RADIUS_CARD,
            style::SHADOW_OFFSET,
            palette.border_strong,
        ))
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .w_full()
                .overflow_hidden()
                .rounded(px(style::RADIUS_CARD - style::STROKE_STRONG))
                .bg(palette.surface)
                .child(body),
        );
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
    let hover = if active {
        palette.accent_hover
    } else {
        palette.accent_soft
    };
    div()
        .id(id)
        .h(px(style::CONTROL_HEIGHT))
        .px(px(14.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(style::RADIUS_CONTROL))
        .cursor_pointer()
        .border(px(style::STROKE_STRONG))
        .border_color(palette.border_strong)
        .bg(if active {
            palette.accent
        } else {
            palette.surface
        })
        .text_size(px(12.5))
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        })
        .text_color(if active {
            palette.on_accent
        } else {
            palette.text_soft
        })
        .hover(move |style| style.bg(hover))
        .on_click(on_click)
        .child(label.into())
}
