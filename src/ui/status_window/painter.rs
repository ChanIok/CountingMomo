use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct2D::{D2D1_DRAW_TEXT_OPTIONS_NONE, ID2D1DeviceContext};
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

use crate::core::i18n;
use crate::core::{AppState, Error};
use crate::features::scan::Phase;
use crate::ui::button::{self, Action, Spec, Style};
use crate::ui::composition;
use crate::ui::drawing::{self, Alignment, DEFAULT_FONT, Weight, point_f, rect_f};
use crate::ui::theme::{self, Palette, radius};

use super::layout::{
    self, Actions, Body, DETAIL_SIZE, INDICATOR_SIZE, Layout, META_SIZE, TITLE_SIZE, TRACK_HEIGHT,
};
use super::{View, progress_text};

fn draw_card(
    state: &AppState,
    target: &ID2D1DeviceContext,
    view: &View,
    layout: &Layout,
    colors: &Palette,
) {
    if let (Some(progress), Some(ratio_rect)) = (view.progress, layout.progress_ratio) {
        let ratio = progress_text(state, progress);
        drawing::text_tabular(
            state,
            target,
            &ratio,
            ratio_rect,
            META_SIZE,
            colors.muted,
            Alignment::Trailing,
            Weight::Normal,
        );
    }

    drawing::text_single_line(
        state,
        target,
        &view.title,
        layout.title,
        TITLE_SIZE,
        colors.text,
        Alignment::Leading,
        DEFAULT_FONT,
    );

    match layout.body {
        Body::Active {
            track,
            detail,
            hint,
        } => {
            if let (Some(progress), Some(track_rect)) = (view.progress, track) {
                drawing::fill(target, track_rect, colors.tab_active, TRACK_HEIGHT * 0.5);
                let fill_width = (track_rect.right - track_rect.left) * progress.fraction();
                if fill_width > 0.0 {
                    drawing::fill(
                        target,
                        rect_f(
                            track_rect.left,
                            track_rect.top,
                            track_rect.left + fill_width,
                            track_rect.bottom,
                        ),
                        colors.accent,
                        TRACK_HEIGHT.min(fill_width) * 0.5,
                    );
                }
            }
            if let Some(hint_rect) = hint {
                drawing::text_single_line(
                    state,
                    target,
                    &view.hint,
                    hint_rect,
                    META_SIZE,
                    colors.muted,
                    Alignment::Trailing,
                    DEFAULT_FONT,
                );
            }
            if let Some(detail_rect) = detail {
                drawing::text_single_line(
                    state,
                    target,
                    &view.detail,
                    detail_rect,
                    META_SIZE,
                    colors.muted,
                    Alignment::Leading,
                    DEFAULT_FONT,
                );
            }
        }
        Body::Terminal { detail, .. } => {
            if let Some(detail_rect) = detail
                && let Some((text, _)) = drawing::wrapped_text_layout(
                    state,
                    &view.detail,
                    detail_rect.right - detail_rect.left,
                    DETAIL_SIZE,
                )
                && let Ok(brush) = unsafe { target.CreateSolidColorBrush(&colors.muted, None) }
            {
                unsafe {
                    target.DrawTextLayout(
                        point_f(detail_rect.left, detail_rect.top),
                        &text,
                        &brush,
                        D2D1_DRAW_TEXT_OPTIONS_NONE,
                    )
                };
            }
        }
    }
}

fn result_buttons(
    state: &AppState,
    view: &View,
    layout: &Layout,
    width: f32,
    height: f32,
) -> Vec<Spec> {
    let Body::Terminal { actions, .. } = layout.body else {
        return Vec::new();
    };
    let clip = rect_f(0.0, 0.0, width, height);

    match actions {
        Actions::None => Vec::new(),
        Actions::Single(bounds) => vec![Spec {
            action: Action::View,
            label: i18n::tr(state, "action.view"),
            bounds,
            clip,
            style: Style::Primary,
            align: Alignment::Center,
            enabled: true,
            ..Default::default()
        }],
        Actions::Pair { secondary, primary } => {
            let copy_key = if view.copied {
                "action.copied"
            } else {
                "action.copy"
            };
            vec![
                Spec {
                    action: Action::Copy,
                    label: i18n::tr(state, copy_key),
                    bounds: secondary,
                    clip,
                    style: Style::Secondary,
                    align: Alignment::Center,
                    enabled: true,
                    ..Default::default()
                },
                Spec {
                    action: Action::View,
                    label: i18n::tr(state, "action.view"),
                    bounds: primary,
                    clip,
                    style: Style::Primary,
                    align: Alignment::Center,
                    enabled: true,
                    ..Default::default()
                },
            ]
        }
    }
}

pub fn paint(state: &AppState) -> Result<(), Error> {
    let colors = theme::resolve(state);
    let (hwnd, dpi) = {
        let window = state.status_window.borrow();
        (window.hwnd, window.dpi)
    };
    let cursor = button::cursor_position(hwnd, dpi);
    let capture_op = {
        let mut window = state.status_window.borrow_mut();
        let window = &mut *window;
        composition::create(state, &mut window.composition, hwnd)?;

        let mut client = RECT::default();
        let _ = unsafe { GetClientRect(hwnd, &mut client) };
        let width = client.right as f32 * 96.0 / window.dpi as f32;
        let height = client.bottom as f32 * 96.0 / window.dpi as f32;
        if window.layout.height == 0.0 {
            window.layout = layout::measure(state, &window.view);
        }
        let layout = window.layout;
        let view = &window.view;

        if window.redraw {
            let dpi = window.dpi;

            composition::draw(
                state,
                &mut window.composition.content,
                client.right as u32,
                client.bottom as u32,
                dpi,
                |target, _| {
                    let px = 96.0 / dpi as f32;
                    // DWM owns the outer contour of the window.
                    unsafe { target.Clear(Some(&colors.island)) };
                    if colors.high_contrast {
                        drawing::outline(
                            target,
                            rect_f(0.5 * px, 0.5 * px, width - 0.5 * px, height - 0.5 * px),
                            colors.text,
                            radius::SURFACE - 0.5 * px,
                            px,
                        );
                    }
                    draw_card(state, target, view, &layout, &colors);
                },
            )?;
        }

        if window.indicator.node.visual.is_none() {
            let root_visual = window.composition.root.visual.as_ref().unwrap().clone();
            composition::attach(state, &mut window.indicator.node, Some(&root_visual))?;
        }

        if window.redraw || window.repaint_buttons || window.indicator.surface.is_none() {
            let size = (INDICATOR_SIZE * window.dpi as f32 / 96.0).ceil() as u32;
            let dot_color = if view.phase == Phase::Failed {
                colors.danger_fg
            } else if view.warning {
                colors.warn_fg
            } else if view.phase == Phase::Stopped {
                colors.muted
            } else {
                colors.accent
            };
            let dpi = window.dpi;
            composition::draw(
                state,
                &mut window.indicator,
                size,
                size,
                dpi,
                |target, _| {
                    drawing::fill(
                        target,
                        rect_f(0.0, 0.0, INDICATOR_SIZE, INDICATOR_SIZE),
                        dot_color,
                        INDICATOR_SIZE * 0.5,
                    );
                },
            )?;
            let scale = window.dpi as f32 / 96.0;
            composition::place(
                &window.indicator.node,
                (layout.indicator.left * scale).round(),
                (layout.indicator.top * scale).round(),
                rect_f(0.0, 0.0, size as f32, size as f32),
            )?;
        }

        let pulsing = view.active() && window.visible;
        composition::pulse(state, &mut window.indicator.node, pulsing)?;

        let specs = result_buttons(state, view, &layout, width, height);

        let root_visual = window.composition.root.visual.as_ref().unwrap().clone();
        let dpi = window.dpi;
        let repaint_buttons = window.repaint_buttons;
        button::sync(
            state,
            &mut window.buttons,
            hwnd,
            &root_visual,
            specs,
            &colors,
            dpi,
            repaint_buttons,
            cursor,
        )?
    };

    button::apply_capture_op(hwnd, capture_op);

    composition::commit(state)?;
    {
        let mut window = state.status_window.borrow_mut();
        window.redraw = false;
        window.repaint_buttons = false;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completion_actions_fill_the_row_without_moving_after_copy() {
        let state = AppState::default();
        let mut view = View {
            phase: Phase::Completed,
            ..View::default()
        };
        let measured = layout::measure(&state, &view);
        let actions = result_buttons(
            &state,
            &view,
            &measured,
            layout::CARD_WIDTH,
            measured.height,
        );
        assert_eq!(actions.len(), 2);
        let copy = &actions[0];
        let details = &actions[1];
        assert_eq!((copy.action, copy.style), (Action::Copy, Style::Secondary));
        assert_eq!(
            (details.action, details.style),
            (Action::View, Style::Primary)
        );
        assert!(copy.bounds.right < details.bounds.left);

        view.copied = true;
        let copied_layout = layout::measure(&state, &view);
        let copied = result_buttons(
            &state,
            &view,
            &copied_layout,
            layout::CARD_WIDTH,
            copied_layout.height,
        );
        assert_eq!(copied[0].bounds, copy.bounds);
        assert_eq!(copied[1].bounds, details.bounds);
    }
}
