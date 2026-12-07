use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

use crate::core::i18n;
use crate::core::{AppState, Error};
use crate::ui::button::{self, Action, Spec, Style};
use crate::ui::composition;
use crate::ui::drawing::{self, Alignment, DEFAULT_FONT, rect_f};
use crate::ui::theme;

pub fn paint(state: &AppState) -> Result<(), Error> {
    let colors = theme::resolve(state);
    let (hwnd, dpi) = {
        let window = state.status_window.borrow();
        (window.hwnd, window.dpi)
    };
    let cursor = button::cursor_position(hwnd, dpi);
    let capture_op = {
        let mut window = state.status_window.borrow_mut();
        composition::create(state, &mut window.composition, hwnd)?;

        let mut client = RECT::default();
        let _ = unsafe { GetClientRect(hwnd, &mut client) };
        let width = client.right as f32 * 96.0 / window.dpi as f32;
        let height = client.bottom as f32 * 96.0 / window.dpi as f32;
        let title_rect = rect_f(40.0, 14.0, width - 20.0, 42.0);
        const INDICATOR_SIZE: f32 = 8.0;
        let indicator_top = (title_rect.top + title_rect.bottom - INDICATOR_SIZE) * 0.5 + 1.0;

        if window.redraw {
            let material = window.material;
            let title = window.title.clone();
            let detail = window.detail.clone();
            let hint = window.hint.clone();
            let active = window.active;
            let dpi = window.dpi;

            composition::draw(
                state,
                &mut window.composition.content,
                client.right as u32,
                client.bottom as u32,
                dpi,
                |target, _| {
                    let clear_color = if material {
                        D2D1_COLOR_F {
                            r: 0.0,
                            g: 0.0,
                            b: 0.0,
                            a: 0.0,
                        }
                    } else {
                        colors.card
                    };
                    unsafe { target.Clear(Some(&clear_color)) };

                    let mut background = colors.card;
                    background.a = if material { 0.72 } else { 1.0 };
                    drawing::fill(target, rect_f(0.0, 0.0, width, height), background, 8.0);
                    drawing::text(
                        state,
                        target,
                        &title,
                        title_rect,
                        15.0,
                        colors.text,
                        Alignment::Leading,
                        DEFAULT_FONT,
                    );
                    drawing::text(
                        state,
                        target,
                        &detail,
                        rect_f(20.0, 49.0, width - 20.0, 77.0),
                        13.0,
                        colors.muted,
                        Alignment::Leading,
                        DEFAULT_FONT,
                    );
                    if active {
                        drawing::text(
                            state,
                            target,
                            &hint,
                            rect_f(20.0, 87.0, width - 20.0, 118.0),
                            12.0,
                            colors.muted,
                            Alignment::Leading,
                            DEFAULT_FONT,
                        );
                    }
                },
            )?;
        }

        if window.indicator.node.visual.is_none() {
            let root_visual = window.composition.root.visual.as_ref().unwrap().clone();
            composition::attach(state, &mut window.indicator.node, Some(&root_visual))?;
        }

        if window.redraw || window.repaint_buttons || window.indicator.surface.is_none() {
            let size = (INDICATOR_SIZE * window.dpi as f32 / 96.0).ceil() as u32;
            let dot_color = if window.failed {
                colors.danger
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
                20.0 * scale,
                indicator_top * scale,
                rect_f(0.0, 0.0, INDICATOR_SIZE * scale, INDICATOR_SIZE * scale),
            )?;
        }

        let pulsing = window.active && window.visible;
        composition::pulse(state, &mut window.indicator.node, pulsing)?;

        let mut specs = Vec::new();
        let clip = rect_f(0.0, 0.0, width, height);
        let action_right = width - 20.0;
        let action_bottom = height - 18.0;
        let action_top = action_bottom - 32.0;

        if !window.active {
            if window.success {
                specs.push(Spec {
                    action: Action::View,
                    label: i18n::tr(state, "action.view"),
                    bounds: rect_f(20.0, action_top, action_right - 112.0, action_bottom),
                    clip,
                    style: Style::Primary,
                    enabled: true,
                    ..Default::default()
                });
                specs.push(Spec {
                    action: Action::Copy,
                    label: if window.copied {
                        i18n::tr(state, "action.copied")
                    } else {
                        i18n::tr(state, "action.copy")
                    },
                    bounds: rect_f(
                        action_right - 100.0,
                        action_top,
                        action_right,
                        action_bottom,
                    ),
                    clip,
                    style: Style::Secondary,
                    enabled: true,
                    ..Default::default()
                });
            } else {
                specs.push(Spec {
                    action: Action::View,
                    label: i18n::tr(state, "action.view"),
                    bounds: rect_f(
                        action_right - 120.0,
                        action_top,
                        action_right,
                        action_bottom,
                    ),
                    clip,
                    style: Style::Primary,
                    enabled: true,
                    ..Default::default()
                });
            }
        }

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
