//! Interactive vertical and horizontal scrollbars for the library and reader.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, Bounds, Corners, CursorStyle, DispatchPhase, Hitbox, HitboxBehavior, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, ScrollHandle, WeakEntity, Window, canvas,
    fill, point, size,
};

use crate::app::IrisApp;
use crate::theme::Palette;
use crate::ui::metrics::px;

fn vertical_metrics(
    bounds: Bounds<Pixels>,
    handle: &ScrollHandle,
) -> Option<(f32, f32, f32, f32, f32)> {
    let max_y = handle.max_offset().y.as_f32();
    let track_h = bounds.size.height.as_f32();
    if max_y <= 0.5 || track_h <= 4.0 {
        return None;
    }
    let viewport_h = handle.bounds().size.height.as_f32().max(1.0);
    let total_h = (viewport_h + max_y).max(1.0);
    let thumb_h = ((viewport_h / total_h) * track_h).clamp(28.0, track_h);
    let travel = (track_h - thumb_h).max(0.0);
    let offset_y = (-handle.offset().y.as_f32()).clamp(0.0, max_y);
    let frac = (offset_y / max_y).clamp(0.0, 1.0);
    let track_top = bounds.top().as_f32();
    let thumb_top = track_top + frac * travel;
    Some((max_y, thumb_top, thumb_h, travel, track_top))
}

/// Renders an interactive vertical scrollbar overlaid on the right edge of a scroll area.
pub(crate) fn vertical_scrollbar(
    handle: ScrollHandle,
    drag_offset: Rc<RefCell<Option<f32>>>,
    palette: Palette,
    blocked: bool,
) -> AnyElement {
    let handle_prepaint = handle.clone();
    let drag_prepaint = drag_offset.clone();

    canvas(
        move |bounds, window, _| {
            let scrollable = vertical_metrics(bounds, &handle_prepaint).is_some()
                || drag_prepaint.borrow().is_some();
            if !blocked && scrollable {
                Some(window.insert_hitbox(bounds, HitboxBehavior::Normal))
            } else {
                None
            }
        },
        move |bounds, hitbox: Option<Hitbox>, window, _| {
            let Some((max_y, thumb_top, _, travel, track_top)) = vertical_metrics(bounds, &handle)
            else {
                *drag_offset.borrow_mut() = None;
                return;
            };
            if let Some(hitbox) = hitbox.as_ref() {
                window.set_cursor_style(CursorStyle::PointingHand, hitbox);
            }
            let hovered = hitbox.as_ref().is_some_and(|hb| hb.is_hovered(window));
            let dragging = drag_offset.borrow().is_some();
            const BEAD: f32 = 12.0;
            let track_h = bounds.size.height.as_f32();
            let travel_center = (track_h - BEAD).max(0.0);
            let frac = if travel > 0.0 {
                ((thumb_top - track_top) / travel).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let center_x = bounds.right().as_f32() - 8.0;
            let thread_w = if hovered || dragging { 2.5 } else { 1.5 };
            let thread_bounds = Bounds::new(
                point(gpui::px(center_x - thread_w * 0.5), bounds.top()),
                size(gpui::px(thread_w), bounds.size.height),
            );
            let thread_color = if hovered || dragging {
                palette.border_strong.opacity(0.60)
            } else {
                palette.border_strong.opacity(0.28)
            };
            window.paint_quad(
                fill(thread_bounds, thread_color)
                    .corner_radii(Corners::all(gpui::px(thread_w * 0.5))),
            );
            let bead_cy = track_top + BEAD * 0.5 + frac * travel_center;
            let bead_bounds = Bounds::new(
                point(
                    gpui::px(center_x - BEAD * 0.5),
                    gpui::px(bead_cy - BEAD * 0.5),
                ),
                size(gpui::px(BEAD), gpui::px(BEAD)),
            );
            let bead_color = if dragging || hovered {
                palette.accent
            } else {
                palette.border_strong
            };
            window.paint_quad(
                fill(bead_bounds, bead_color).corner_radii(Corners::all(gpui::px(BEAD * 0.5))),
            );

            if blocked {
                *drag_offset.borrow_mut() = None;
                return;
            }

            {
                let hitbox = hitbox.clone();
                let handle = handle.clone();
                let drag_offset = drag_offset.clone();
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble
                        && event.button == MouseButton::Left
                        && hitbox.as_ref().is_some_and(|hb| hb.is_hovered(window))
                        && let Some((max_y, thumb_top, _, travel, track_top)) =
                            vertical_metrics(bounds, &handle)
                    {
                        const BEAD: f32 = 12.0;
                        let track_h = bounds.size.height.as_f32();
                        let travel_center = (track_h - BEAD).max(0.0);
                        let frac = if travel > 0.0 {
                            ((thumb_top - track_top) / travel).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        let bead_cy = track_top + BEAD * 0.5 + frac * travel_center;
                        let click_y = event.position.y.as_f32();
                        if (click_y - bead_cy).abs() <= BEAD * 0.5 {
                            *drag_offset.borrow_mut() = Some(click_y - bead_cy);
                        } else {
                            *drag_offset.borrow_mut() = Some(0.0);
                            let center = click_y
                                .clamp(track_top + BEAD * 0.5, track_top + track_h - BEAD * 0.5);
                            let frac = if travel_center > 0.0 {
                                ((center - track_top - BEAD * 0.5) / travel_center).clamp(0.0, 1.0)
                            } else {
                                0.0
                            };
                            let x = handle.offset().x;
                            handle.set_offset(point(x, gpui::px(-(frac * max_y))));
                        }
                        cx.stop_propagation();
                        window.refresh();
                    }
                });
            }

            {
                let hitbox = hitbox.clone();
                let handle = handle.clone();
                let drag_offset = drag_offset.clone();
                let was_hovered = hovered;
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    if event.pressed_button == Some(MouseButton::Left)
                        && let Some(grab) = *drag_offset.borrow()
                    {
                        const BEAD: f32 = 12.0;
                        let track_h = bounds.size.height.as_f32();
                        let travel_center = (track_h - BEAD).max(0.0);
                        let center = (event.position.y.as_f32() - grab)
                            .clamp(track_top + BEAD * 0.5, track_top + track_h - BEAD * 0.5);
                        let frac = if travel_center > 0.0 {
                            ((center - track_top - BEAD * 0.5) / travel_center).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        let x = handle.offset().x;
                        handle.set_offset(point(x, gpui::px(-(frac * max_y))));
                        window.refresh();
                    } else if hitbox.as_ref().is_some_and(|hb| hb.is_hovered(window)) != was_hovered
                    {
                        window.refresh();
                    }
                });
            }

            {
                let drag_offset = drag_offset.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, _| {
                    if phase == DispatchPhase::Capture
                        && event.button == MouseButton::Left
                        && drag_offset.borrow().is_some()
                    {
                        *drag_offset.borrow_mut() = None;
                        window.refresh();
                    }
                });
            }
        },
    )
    .absolute()
    .top(px(6.))
    .bottom(px(6.))
    .right(px(4.))
    .w(px(14.))
    .into_any_element()
}

/// Target mode for the reader's bottom horizontal scrollbar.
#[derive(Clone)]
pub(crate) enum ReaderBarMode {
    Scroll {
        handle: ScrollHandle,
        continuous_fixed: bool,
    },
    Pages {
        current: usize,
        count: usize,
    },
    Sheets {
        current: usize,
        count: usize,
    },
}

fn horizontal_metrics(
    bounds: Bounds<Pixels>,
    mode: &ReaderBarMode,
) -> Option<(bool, f32, f32, f32, f32)> {
    let track_w = bounds.size.width.as_f32();
    if track_w <= 8.0 {
        return None;
    }
    let track_left = bounds.left().as_f32();
    match mode {
        ReaderBarMode::Scroll { handle, .. } => {
            let max_y = handle.max_offset().y.as_f32();
            if max_y <= 0.5 {
                return Some((false, track_left, track_w, 0.0, track_left));
            }
            let viewport_h = handle.bounds().size.height.as_f32().max(1.0);
            let total_h = (viewport_h + max_y).max(1.0);
            let thumb_w = ((viewport_h / total_h) * track_w).clamp(28.0, track_w);
            let travel = (track_w - thumb_w).max(0.0);
            let offset_y = (-handle.offset().y.as_f32()).clamp(0.0, max_y);
            let frac = (offset_y / max_y).clamp(0.0, 1.0);
            let thumb_left = track_left + frac * travel;
            Some((true, thumb_left, thumb_w, travel, track_left))
        }
        ReaderBarMode::Pages { current, count } | ReaderBarMode::Sheets { current, count } => {
            let count = (*count).max(1);
            if count <= 1 {
                return Some((false, track_left, track_w, 0.0, track_left));
            }
            let thumb_w = (track_w / count as f32).clamp(28.0, track_w);
            let travel = (track_w - thumb_w).max(0.0);
            let frac = (*current as f32 / (count - 1) as f32).clamp(0.0, 1.0);
            let thumb_left = track_left + frac * travel;
            Some((true, thumb_left, thumb_w, travel, track_left))
        }
    }
}

fn apply_reader_bar_fraction(
    mode: &ReaderBarMode,
    frac: f32,
    entity: &WeakEntity<IrisApp>,
    window: &mut Window,
    cx: &mut gpui::App,
) {
    let frac = frac.clamp(0.0, 1.0);
    match mode {
        ReaderBarMode::Scroll {
            handle,
            continuous_fixed,
        } => {
            let max_y = handle.max_offset().y.as_f32();
            if max_y <= 0.5 {
                return;
            }
            let x = handle.offset().x;
            handle.set_offset(point(x, gpui::px(-(frac * max_y))));
            let continuous_fixed = *continuous_fixed;
            let _ = entity.update(cx, |app, cx| {
                if continuous_fixed {
                    app.sync_continuous_page(window, cx);
                } else {
                    app.sync_progress();
                }
                cx.notify();
            });
            window.refresh();
        }
        ReaderBarMode::Pages { count, .. } => {
            let count = (*count).max(1);
            if count <= 1 {
                return;
            }
            let target = ((frac * (count - 1) as f32).round() as usize).min(count - 1);
            let _ = entity.update(cx, |app, cx| {
                if app.reader.as_ref().is_some_and(|r| r.page != target) {
                    app.jump_to_page(target, cx);
                }
            });
        }
        ReaderBarMode::Sheets { count, .. } => {
            let count = (*count).max(1);
            if count <= 1 {
                return;
            }
            let target = ((frac * (count - 1) as f32).round() as usize).min(count - 1);
            let _ = entity.update(cx, |app, cx| {
                if app.reader.as_ref().is_some_and(|r| r.sheet_index != target) {
                    app.jump_to_sheet(target, cx);
                }
            });
        }
    }
}

/// Renders the interactive horizontal scrollbar in the reader's bottom footer.
pub(crate) fn horizontal_reader_scrollbar(
    mode: ReaderBarMode,
    drag_offset: Rc<RefCell<Option<f32>>>,
    entity: WeakEntity<IrisApp>,
    palette: Palette,
    blocked: bool,
) -> AnyElement {
    let mode_prepaint = mode.clone();
    let drag_prepaint = drag_offset.clone();

    canvas(
        move |bounds, window, _| {
            let interactive = horizontal_metrics(bounds, &mode_prepaint)
                .is_some_and(|(scrollable, ..)| scrollable)
                || drag_prepaint.borrow().is_some();
            if !blocked && interactive {
                Some(window.insert_hitbox(bounds, HitboxBehavior::Normal))
            } else {
                None
            }
        },
        move |bounds, hitbox: Option<Hitbox>, window, _| {
            let Some((scrollable, thumb_left, _, travel, track_left)) =
                horizontal_metrics(bounds, &mode)
            else {
                *drag_offset.borrow_mut() = None;
                return;
            };
            if let Some(hitbox) = hitbox.as_ref() {
                window.set_cursor_style(CursorStyle::PointingHand, hitbox);
            }
            let hovered = hitbox.as_ref().is_some_and(|hb| hb.is_hovered(window));
            let dragging = drag_offset.borrow().is_some();
            const BEAD: f32 = 12.0;
            let track_w = bounds.size.width.as_f32();
            let travel_center = (track_w - BEAD).max(0.0);
            let pages_or_sheets = matches!(
                &mode,
                ReaderBarMode::Pages { .. } | ReaderBarMode::Sheets { .. }
            );
            let frac = if scrollable {
                if travel > 0.0 {
                    ((thumb_left - track_left) / travel).clamp(0.0, 1.0)
                } else {
                    0.0
                }
            } else {
                0.5
            };
            let center_y = bounds.top().as_f32() + bounds.size.height.as_f32() * 0.5;
            let thread_h = if scrollable && (hovered || dragging) {
                2.5
            } else {
                1.5
            };
            let thread_bounds = Bounds::new(
                point(bounds.left(), gpui::px(center_y - thread_h * 0.5)),
                size(bounds.size.width, gpui::px(thread_h)),
            );
            let thread_color = if scrollable && (hovered || dragging) {
                palette.border_strong.opacity(0.60)
            } else {
                palette.border_strong.opacity(0.28)
            };
            window.paint_quad(
                fill(thread_bounds, thread_color)
                    .corner_radii(Corners::all(gpui::px(thread_h * 0.5))),
            );
            if scrollable || pages_or_sheets {
                let bead_cx = track_left + BEAD * 0.5 + frac * travel_center;
                let bead_bounds = Bounds::new(
                    point(
                        gpui::px(bead_cx - BEAD * 0.5),
                        gpui::px(center_y - BEAD * 0.5),
                    ),
                    size(gpui::px(BEAD), gpui::px(BEAD)),
                );
                let bead_color = if !scrollable || dragging || hovered {
                    palette.accent
                } else {
                    palette.border_strong
                };
                window.paint_quad(
                    fill(bead_bounds, bead_color).corner_radii(Corners::all(gpui::px(BEAD * 0.5))),
                );
            }

            if blocked || !scrollable {
                *drag_offset.borrow_mut() = None;
                return;
            }

            {
                let hitbox = hitbox.clone();
                let mode = mode.clone();
                let drag_offset = drag_offset.clone();
                let entity = entity.clone();
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble
                        && event.button == MouseButton::Left
                        && hitbox.as_ref().is_some_and(|hb| hb.is_hovered(window))
                        && let Some((true, thumb_left, _, travel, track_left)) =
                            horizontal_metrics(bounds, &mode)
                    {
                        const BEAD: f32 = 12.0;
                        let track_w = bounds.size.width.as_f32();
                        let travel_center = (track_w - BEAD).max(0.0);
                        let frac = if travel > 0.0 {
                            ((thumb_left - track_left) / travel).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        let bead_cx = track_left + BEAD * 0.5 + frac * travel_center;
                        let click_x = event.position.x.as_f32();
                        if (click_x - bead_cx).abs() <= BEAD * 0.5 {
                            *drag_offset.borrow_mut() = Some(click_x - bead_cx);
                            window.refresh();
                        } else {
                            *drag_offset.borrow_mut() = Some(0.0);
                            let center = click_x
                                .clamp(track_left + BEAD * 0.5, track_left + track_w - BEAD * 0.5);
                            let frac = if travel_center > 0.0 {
                                ((center - track_left - BEAD * 0.5) / travel_center).clamp(0.0, 1.0)
                            } else {
                                0.0
                            };
                            apply_reader_bar_fraction(&mode, frac, &entity, window, cx);
                        }
                        cx.stop_propagation();
                    }
                });
            }

            {
                let hitbox = hitbox.clone();
                let mode = mode.clone();
                let drag_offset = drag_offset.clone();
                let entity = entity.clone();
                let was_hovered = hovered;
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    if event.pressed_button == Some(MouseButton::Left)
                        && let Some(grab) = *drag_offset.borrow()
                    {
                        const BEAD: f32 = 12.0;
                        let track_w = bounds.size.width.as_f32();
                        let travel_center = (track_w - BEAD).max(0.0);
                        let center = (event.position.x.as_f32() - grab)
                            .clamp(track_left + BEAD * 0.5, track_left + track_w - BEAD * 0.5);
                        let frac = if travel_center > 0.0 {
                            ((center - track_left - BEAD * 0.5) / travel_center).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        apply_reader_bar_fraction(&mode, frac, &entity, window, cx);
                    } else if hitbox.as_ref().is_some_and(|hb| hb.is_hovered(window)) != was_hovered
                    {
                        window.refresh();
                    }
                });
            }

            {
                let drag_offset = drag_offset.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, _| {
                    if phase == DispatchPhase::Capture
                        && event.button == MouseButton::Left
                        && drag_offset.borrow().is_some()
                    {
                        *drag_offset.borrow_mut() = None;
                        window.refresh();
                    }
                });
            }
        },
    )
    .flex_1()
    .min_w(px(80.))
    .h(px(22.))
    .mx(px(10.))
    .into_any_element()
}

/// Target for an overlaid bottom horizontal scrollbar inside the reader viewport.
#[derive(Clone)]
pub(crate) enum HorizontalScrollTarget {
    Flow(ScrollHandle),
    Source {
        handles: Vec<ScrollHandle>,
        entity: WeakEntity<IrisApp>,
    },
}

pub(crate) fn compute_content_horizontal_metrics(
    track_w: f32,
    track_left: f32,
    viewport_w: f32,
    max_x: f32,
    offset_x: f32,
) -> Option<(f32, f32, f32, f32, f32)> {
    if max_x <= 0.5 || track_w <= 8.0 {
        return None;
    }
    let viewport_w = viewport_w.max(1.0);
    let total_w = (viewport_w + max_x).max(1.0);
    let thumb_w = ((viewport_w / total_w) * track_w).clamp(28.0, track_w);
    let travel = (track_w - thumb_w).max(0.0);
    let offset_x = offset_x.clamp(0.0, max_x);
    let frac = (offset_x / max_x).clamp(0.0, 1.0);
    let thumb_left = track_left + frac * travel;
    Some((max_x, thumb_left, thumb_w, travel, track_left))
}

fn content_horizontal_metrics(
    bounds: Bounds<Pixels>,
    target: &HorizontalScrollTarget,
) -> Option<(f32, f32, f32, f32, f32)> {
    let track_w = bounds.size.width.as_f32();
    let track_left = bounds.left().as_f32();
    let (max_x, viewport_w, offset_x) = match target {
        HorizontalScrollTarget::Flow(handle) => {
            let max_x = handle.max_offset().x.as_f32();
            let viewport_w = handle.bounds().size.width.as_f32().max(1.0);
            let offset_x = (-handle.offset().x.as_f32()).clamp(0.0, max_x.max(0.0));
            (max_x, viewport_w, offset_x)
        }
        HorizontalScrollTarget::Source { handles, .. } => {
            let mut max_x = 0.0_f32;
            let mut viewport_w = None;
            let mut offset_x = 0.0_f32;
            for handle in handles
                .iter()
                .filter(|handle| handle.bounds().size.width.as_f32() > 1.0)
            {
                max_x = max_x.max(handle.max_offset().x.as_f32().max(0.0));
                viewport_w = Some(handle.bounds().size.width.as_f32().max(1.0));
                offset_x = offset_x.max((-handle.offset().x.as_f32()).max(0.0));
            }
            let viewport_w = viewport_w?;
            let offset_x = offset_x.clamp(0.0, max_x);
            (max_x, viewport_w, offset_x)
        }
    };
    compute_content_horizontal_metrics(track_w, track_left, viewport_w, max_x, offset_x)
}

fn apply_horizontal_scroll(
    target: &HorizontalScrollTarget,
    frac: f32,
    max_x: f32,
    window: &mut Window,
    cx: &mut gpui::App,
) {
    let target_x = (frac.clamp(0.0, 1.0) * max_x).max(0.0);
    match target {
        HorizontalScrollTarget::Flow(handle) => {
            let y = handle.offset().y;
            handle.set_offset(point(gpui::px(-target_x), y));
            window.refresh();
        }
        HorizontalScrollTarget::Source { entity, .. } => {
            let _ = entity.update(cx, |app, cx| {
                app.set_source_scroll_x(target_x);
                cx.notify();
            });
            window.refresh();
        }
    }
}

/// Renders an interactive horizontal scrollbar overlaid on the bottom edge of a reader scroll area.
pub(crate) fn horizontal_content_scrollbar(
    target: HorizontalScrollTarget,
    drag_offset: Rc<RefCell<Option<f32>>>,
    palette: Palette,
    inset_x: f32,
    blocked: bool,
) -> AnyElement {
    let target_prepaint = target.clone();
    let drag_prepaint = drag_offset.clone();

    canvas(
        move |bounds, window, _| {
            let scrollable = content_horizontal_metrics(bounds, &target_prepaint).is_some()
                || drag_prepaint.borrow().is_some();
            if !blocked && scrollable {
                Some(window.insert_hitbox(bounds, HitboxBehavior::Normal))
            } else {
                None
            }
        },
        move |bounds, hitbox: Option<Hitbox>, window, _| {
            let Some((max_x, thumb_left, _, travel, track_left)) =
                content_horizontal_metrics(bounds, &target)
            else {
                *drag_offset.borrow_mut() = None;
                return;
            };
            if let Some(hitbox) = hitbox.as_ref() {
                window.set_cursor_style(CursorStyle::PointingHand, hitbox);
            }
            let hovered = hitbox.as_ref().is_some_and(|hb| hb.is_hovered(window));
            let dragging = drag_offset.borrow().is_some();
            const BEAD: f32 = 12.0;
            let track_w = bounds.size.width.as_f32();
            let travel_center = (track_w - BEAD).max(0.0);
            let frac = if travel > 0.0 {
                ((thumb_left - track_left) / travel).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let center_y = bounds.top().as_f32() + bounds.size.height.as_f32() * 0.5;
            let thread_h = if hovered || dragging { 2.5 } else { 1.5 };
            let thread_bounds = Bounds::new(
                point(bounds.left(), gpui::px(center_y - thread_h * 0.5)),
                size(bounds.size.width, gpui::px(thread_h)),
            );
            let thread_color = if hovered || dragging {
                palette.border_strong.opacity(0.60)
            } else {
                palette.border_strong.opacity(0.28)
            };
            window.paint_quad(
                fill(thread_bounds, thread_color)
                    .corner_radii(Corners::all(gpui::px(thread_h * 0.5))),
            );
            let bead_cx = track_left + BEAD * 0.5 + frac * travel_center;
            let bead_bounds = Bounds::new(
                point(
                    gpui::px(bead_cx - BEAD * 0.5),
                    gpui::px(center_y - BEAD * 0.5),
                ),
                size(gpui::px(BEAD), gpui::px(BEAD)),
            );
            let bead_color = if dragging || hovered {
                palette.accent
            } else {
                palette.border_strong
            };
            window.paint_quad(
                fill(bead_bounds, bead_color).corner_radii(Corners::all(gpui::px(BEAD * 0.5))),
            );

            if blocked {
                *drag_offset.borrow_mut() = None;
                return;
            }

            {
                let hitbox = hitbox.clone();
                let target = target.clone();
                let drag_offset = drag_offset.clone();
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble
                        && event.button == MouseButton::Left
                        && hitbox.as_ref().is_some_and(|hb| hb.is_hovered(window))
                        && let Some((max_x, thumb_left, _, travel, track_left)) =
                            content_horizontal_metrics(bounds, &target)
                    {
                        const BEAD: f32 = 12.0;
                        let track_w = bounds.size.width.as_f32();
                        let travel_center = (track_w - BEAD).max(0.0);
                        let frac = if travel > 0.0 {
                            ((thumb_left - track_left) / travel).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        let bead_cx = track_left + BEAD * 0.5 + frac * travel_center;
                        let click_x = event.position.x.as_f32();
                        if (click_x - bead_cx).abs() <= BEAD * 0.5 {
                            *drag_offset.borrow_mut() = Some(click_x - bead_cx);
                            window.refresh();
                        } else {
                            *drag_offset.borrow_mut() = Some(0.0);
                            let center = click_x
                                .clamp(track_left + BEAD * 0.5, track_left + track_w - BEAD * 0.5);
                            let frac = if travel_center > 0.0 {
                                ((center - track_left - BEAD * 0.5) / travel_center).clamp(0.0, 1.0)
                            } else {
                                0.0
                            };
                            apply_horizontal_scroll(&target, frac, max_x, window, cx);
                        }
                        cx.stop_propagation();
                    }
                });
            }

            {
                let hitbox = hitbox.clone();
                let target = target.clone();
                let drag_offset = drag_offset.clone();
                let was_hovered = hovered;
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    if event.pressed_button == Some(MouseButton::Left)
                        && let Some(grab) = *drag_offset.borrow()
                    {
                        const BEAD: f32 = 12.0;
                        let track_w = bounds.size.width.as_f32();
                        let travel_center = (track_w - BEAD).max(0.0);
                        let center = (event.position.x.as_f32() - grab)
                            .clamp(track_left + BEAD * 0.5, track_left + track_w - BEAD * 0.5);
                        let frac = if travel_center > 0.0 {
                            ((center - track_left - BEAD * 0.5) / travel_center).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        apply_horizontal_scroll(&target, frac, max_x, window, cx);
                    } else if hitbox.as_ref().is_some_and(|hb| hb.is_hovered(window)) != was_hovered
                    {
                        window.refresh();
                    }
                });
            }

            {
                let drag_offset = drag_offset.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, _| {
                    if phase == DispatchPhase::Capture
                        && event.button == MouseButton::Left
                        && drag_offset.borrow().is_some()
                    {
                        *drag_offset.borrow_mut() = None;
                        window.refresh();
                    }
                });
            }
        },
    )
    .absolute()
    .bottom(px(4.))
    .left(gpui::px(inset_x))
    .right(gpui::px(inset_x))
    .h(px(14.))
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn horizontal_metrics_pages_positions_thumb_across_track() {
        let bounds = Bounds::new(
            point(gpui::px(20.0), gpui::px(0.0)),
            size(gpui::px(400.0), gpui::px(22.0)),
        );

        let first = horizontal_metrics(
            bounds,
            &ReaderBarMode::Pages {
                current: 0,
                count: 5,
            },
        )
        .expect("metrics for multi-page track");
        assert_eq!(first, (true, 20.0, 80.0, 320.0, 20.0));

        let middle = horizontal_metrics(
            bounds,
            &ReaderBarMode::Pages {
                current: 2,
                count: 5,
            },
        )
        .expect("metrics for middle page");
        assert_eq!(middle, (true, 180.0, 80.0, 320.0, 20.0));

        let last = horizontal_metrics(
            bounds,
            &ReaderBarMode::Pages {
                current: 4,
                count: 5,
            },
        )
        .expect("metrics for last page");
        assert_eq!(last, (true, 340.0, 80.0, 320.0, 20.0));
    }

    #[test]
    fn horizontal_metrics_single_page_or_sheet_is_non_scrollable() {
        let bounds = Bounds::new(
            point(gpui::px(10.0), gpui::px(0.0)),
            size(gpui::px(200.0), gpui::px(22.0)),
        );
        let single_page = horizontal_metrics(
            bounds,
            &ReaderBarMode::Pages {
                current: 0,
                count: 1,
            },
        )
        .expect("metrics for single page");
        assert_eq!(single_page, (false, 10.0, 200.0, 0.0, 10.0));

        let single_sheet = horizontal_metrics(
            bounds,
            &ReaderBarMode::Sheets {
                current: 0,
                count: 1,
            },
        )
        .expect("metrics for single sheet");
        assert_eq!(single_sheet, (false, 10.0, 200.0, 0.0, 10.0));
    }

    #[test]
    fn content_horizontal_metrics_handles_fit_and_overflow() {
        assert_eq!(
            compute_content_horizontal_metrics(400.0, 20.0, 900.0, 0.0, 0.0),
            None
        );
        let at_start = compute_content_horizontal_metrics(400.0, 20.0, 400.0, 400.0, 0.0)
            .expect("overflowing content must return metrics");
        assert_eq!(at_start, (400.0, 20.0, 200.0, 200.0, 20.0));

        let at_end = compute_content_horizontal_metrics(400.0, 20.0, 400.0, 400.0, 400.0)
            .expect("overflowing content must return metrics");
        assert_eq!(at_end, (400.0, 220.0, 200.0, 200.0, 20.0));
    }
}
