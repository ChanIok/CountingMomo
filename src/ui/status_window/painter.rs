use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct2D::{D2D1_DRAW_TEXT_OPTIONS_NONE, ID2D1DeviceContext};
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

use crate::core::i18n;
use crate::core::{AppState, Error, arg};
use crate::features::scan::Phase;
use crate::ui::button::{self, Action, Spec, Style};
use crate::ui::composition;
use crate::ui::drawing::{self, Alignment, DEFAULT_FONT, Weight, point_f, rect_f};
use crate::ui::theme::{self, Palette, radius};

use super::{ACTIVE_HEIGHT, CARD_WIDTH, View};

const INSET: f32 = 16.0;
const TITLE_TOP: f32 = 12.0;
const TITLE_BOTTOM: f32 = 36.0;
const INDICATOR_SIZE: f32 = 8.0;
const INDICATOR_GAP: f32 = 12.0;
const CONTENT_GAP: f32 = 16.0;
const CONTENT_TOP: f32 = TITLE_BOTTOM + CONTENT_GAP;
const TRACK_HEIGHT: f32 = 4.0;
const DETAIL_SIZE: f32 = 12.5;
const META_SIZE: f32 = 12.0;
const ACTION_HEIGHT: f32 = 28.0;
const ACTION_GAP: f32 = 8.0;
const BOTTOM_PAD: f32 = 12.0;

pub(super) fn card_height(state: &AppState, view: &View) -> i32 {
    if view.active() {
        return ACTIVE_HEIGHT;
    }
    let body_bottom = if view.detail.is_empty() {
        TITLE_BOTTOM
    } else {
        let height = drawing::wrapped_text_layout(
            state,
            &view.detail,
            CARD_WIDTH as f32 - 2.0 * INSET,
            DETAIL_SIZE,
        )
        .map_or(0.0, |(_, height)| height.ceil());
        CONTENT_TOP + height
    };
    (body_bottom + CONTENT_GAP + ACTION_HEIGHT + BOTTOM_PAD) as i32
}

fn draw_card(
    state: &AppState,
    target: &ID2D1DeviceContext,
    view: &View,
    width: f32,
    height: f32,
    colors: &Palette,
) {
    let right = width - INSET;
    let mut title_right = right;
    if let Some(progress) = view.progress {
        let ratio = i18n::tr_with(
            state,
            "scan.overlay_progress",
            vec![arg(progress.completed), arg(progress.total)],
        );
        let ratio_width =
            drawing::single_line_width(state, &ratio, META_SIZE).unwrap_or_default() + 4.0;
        let ratio_left = right - ratio_width;
        title_right = ratio_left - 8.0;
        drawing::text_tabular(
            state,
            target,
            &ratio,
            rect_f(ratio_left, TITLE_TOP, right, TITLE_BOTTOM),
            META_SIZE,
            colors.muted,
            Alignment::Trailing,
            Weight::Normal,
        );

        let track = rect_f(INSET, CONTENT_TOP, right, CONTENT_TOP + TRACK_HEIGHT);
        drawing::fill(target, track, colors.tab_active, TRACK_HEIGHT * 0.5);
        let fill_width = (right - INSET) * progress.fraction();
        if fill_width > 0.0 {
            drawing::fill(
                target,
                rect_f(INSET, track.top, INSET + fill_width, track.bottom),
                colors.accent,
                TRACK_HEIGHT.min(fill_width) * 0.5,
            );
        }
    }

    drawing::text_single_line(
        state,
        target,
        &view.title,
        rect_f(
            INSET + INDICATOR_SIZE + INDICATOR_GAP,
            TITLE_TOP,
            title_right,
            TITLE_BOTTOM,
        ),
        14.0,
        colors.text,
        Alignment::Leading,
        DEFAULT_FONT,
    );

    if view.active() {
        let footer_bottom = height - INSET;
        let footer_top = footer_bottom - 24.0;
        let hint_width =
            drawing::single_line_width(state, &view.hint, META_SIZE).unwrap_or_default();
        let hint_left = right - hint_width;
        drawing::text_single_line(
            state,
            target,
            &view.hint,
            rect_f(hint_left, footer_top, right, footer_bottom),
            META_SIZE,
            colors.muted,
            Alignment::Trailing,
            DEFAULT_FONT,
        );
        if !view.detail.is_empty() {
            drawing::text_single_line(
                state,
                target,
                &view.detail,
                rect_f(INSET, footer_top, hint_left - 8.0, footer_bottom),
                META_SIZE,
                colors.muted,
                Alignment::Leading,
                DEFAULT_FONT,
            );
        }
    } else if !view.detail.is_empty()
        && let Some((text, _)) = drawing::wrapped_text_layout(
            state,
            &view.detail,
            CARD_WIDTH as f32 - 2.0 * INSET,
            DETAIL_SIZE,
        )
        && let Ok(brush) = unsafe { target.CreateSolidColorBrush(&colors.muted, None) }
    {
        unsafe {
            target.DrawTextLayout(
                point_f(INSET, CONTENT_TOP),
                &text,
                &brush,
                D2D1_DRAW_TEXT_OPTIONS_NONE,
            )
        };
    }
}

fn result_buttons(state: &AppState, view: &View, width: f32, height: f32) -> Vec<Spec> {
    if view.active() || view.phase == Phase::Ready {
        return Vec::new();
    }

    let clip = rect_f(0.0, 0.0, width, height);
    let bottom = height - BOTTOM_PAD;
    let top = bottom - ACTION_HEIGHT;
    let right = width - INSET;
    let mut details = Spec {
        action: Action::View,
        label: i18n::tr(state, "action.view"),
        clip,
        align: Alignment::Center,
        enabled: true,
        ..Default::default()
    };

    if view.phase == Phase::Completed {
        let center = width * 0.5;
        details.style = Style::Secondary;
        details.bounds = rect_f(INSET, top, center - ACTION_GAP * 0.5, bottom);
        let copy_key = if view.copied {
            "action.copied"
        } else {
            "action.copy"
        };
        let copy = Spec {
            action: Action::Copy,
            label: i18n::tr(state, copy_key),
            bounds: rect_f(center + ACTION_GAP * 0.5, top, right, bottom),
            clip,
            style: Style::Primary,
            align: Alignment::Center,
            enabled: true,
            ..Default::default()
        };
        return vec![details, copy];
    }

    details.style = Style::Primary;
    let width = button::text_button_width(state, &details.label, details.style);
    details.bounds = rect_f(right - width, top, right, bottom);
    vec![details]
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
        let indicator_top = (TITLE_TOP + TITLE_BOTTOM - INDICATOR_SIZE) * 0.5;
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
                    draw_card(state, target, view, width, height, &colors);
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
                (INSET * scale).round(),
                (indicator_top * scale).round(),
                rect_f(0.0, 0.0, size as f32, size as f32),
            )?;
        }

        let pulsing = view.active() && window.visible;
        composition::pulse(state, &mut window.indicator.node, pulsing)?;

        let specs = result_buttons(state, view, width, height);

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
    use windows::Win32::Graphics::DirectWrite::{DWRITE_FACTORY_TYPE_SHARED, DWriteCreateFactory};

    #[test]
    fn completion_actions_fill_the_row_without_moving_after_copy() {
        let state = AppState::default();
        let mut view = View {
            phase: Phase::Completed,
            ..View::default()
        };
        let width = CARD_WIDTH as f32;
        let height = card_height(&state, &view) as f32;
        let actions = result_buttons(&state, &view, width, height);
        assert_eq!(actions.len(), 2);
        let details = &actions[0];
        let copy = &actions[1];
        assert_eq!(
            (details.action, details.style),
            (Action::View, Style::Secondary)
        );
        assert_eq!((copy.action, copy.style), (Action::Copy, Style::Primary));
        assert_eq!(details.bounds.left, INSET);
        assert_eq!(copy.bounds.right, width - INSET);
        assert_eq!(copy.bounds.left - details.bounds.right, ACTION_GAP);
        assert_eq!(
            details.bounds.right - details.bounds.left,
            copy.bounds.right - copy.bounds.left
        );

        view.copied = true;
        let copied = result_buttons(&state, &view, width, height);
        assert_eq!(copied[0].bounds, details.bounds);
        assert_eq!(copied[1].bounds, copy.bounds);
    }

    #[test]
    fn active_card_stays_fixed_and_long_failure_text_grows_above_actions() {
        let state = AppState::default();
        state.shared_render_resources.borrow_mut().write = Some(
            unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }
                .expect("DirectWrite factory"),
        );
        let mut view = View {
            phase: Phase::Completed,
            ..View::default()
        };
        assert!(card_height(&state, &view) < ACTIVE_HEIGHT);

        view.phase = Phase::Failed;
        view.detail = "Game window not found".to_string();
        let short_height = card_height(&state, &view);
        view.detail = "The game window did not respond while checking the current screen. The scan stopped before reading the current category.".to_string();
        let long_height = card_height(&state, &view);
        assert!(long_height > short_height);
        let (_, text_height) = drawing::wrapped_text_layout(
            &state,
            &view.detail,
            CARD_WIDTH as f32 - 2.0 * INSET,
            DETAIL_SIZE,
        )
        .expect("wrapped error layout");
        let actions = result_buttons(&state, &view, CARD_WIDTH as f32, long_height as f32);
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].action, Action::View);
        assert!(actions[0].bounds.top >= CONTENT_TOP + text_height + CONTENT_GAP);

        view.phase = Phase::Running;
        assert_eq!(card_height(&state, &view), ACTIVE_HEIGHT);
        view.detail.clear();
        assert_eq!(card_height(&state, &view), ACTIVE_HEIGHT);
    }
}
