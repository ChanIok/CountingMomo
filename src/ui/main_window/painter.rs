use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D1_COLOR_F};
use windows::Win32::Graphics::Direct2D::{D2D1_ANTIALIAS_MODE_ALIASED, ID2D1DeviceContext};
use windows_numerics::Matrix3x2;

use crate::core::i18n::{self, Language};
use crate::core::{AppState, Error, arg};
use crate::features::scan::Phase;
use crate::ui::button::{self, Action, Spec, Style};
use crate::ui::composition;
use crate::ui::drawing::{self, Alignment, DEFAULT_FONT, point_f, rect_f};
use crate::ui::main_window::layout::{HEADER_BOTTOM, WINDOW_ITEM_GAP, WINDOW_ITEM_HEIGHT};
use crate::ui::main_window::{Page, State};
use crate::ui::theme::{self, Palette};

fn format_count(value: i32) -> String {
    let raw = value.to_string();
    let negative = raw.starts_with('-');
    let digits = if negative { &raw[1..] } else { &raw[..] };
    let mut out = String::with_capacity(raw.len() + digits.len() / 3);
    if negative {
        out.push('-');
    }
    let len = digits.len();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn draw_metrics(
    state: &AppState,
    target: &ID2D1DeviceContext,
    rect: D2D_RECT_F,
    first_label: &str,
    first_value: &str,
    second_label: &str,
    second_value: &str,
    colors: &Palette,
    value_size: f32,
) {
    let middle = (rect.left + rect.right) * 0.5;
    drawing::text(
        state,
        target,
        first_label,
        rect_f(rect.left, rect.top, middle - 20.0, rect.top + 20.0),
        13.0,
        colors.muted,
        Alignment::Leading,
        DEFAULT_FONT,
    );
    drawing::text(
        state,
        target,
        first_value,
        rect_f(rect.left, rect.top + 24.0, middle - 20.0, rect.bottom),
        value_size,
        colors.text,
        Alignment::Leading,
        DEFAULT_FONT,
    );
    drawing::text(
        state,
        target,
        second_label,
        rect_f(middle + 24.0, rect.top, rect.right, rect.top + 20.0),
        13.0,
        colors.muted,
        Alignment::Leading,
        DEFAULT_FONT,
    );
    drawing::text(
        state,
        target,
        second_value,
        rect_f(middle + 24.0, rect.top + 24.0, rect.right, rect.bottom),
        value_size,
        colors.text,
        Alignment::Leading,
        DEFAULT_FONT,
    );
}

fn build_buttons(state: &AppState, window: &State) -> Vec<Spec> {
    let view = &window.view;
    let layout = &window.layout;
    let active = matches!(view.phase, Phase::Running | Phase::Stopping);
    let mut result = Vec::new();

    let mut add = |action: Action,
                   label: String,
                   bounds: D2D_RECT_F,
                   style: Style,
                   enabled: bool,
                   body: bool,
                   icon: &str| {
        let mut adjusted = bounds;
        let mut clip = rect_f(
            0.0,
            0.0,
            window.width as f32 * 96.0 / window.dpi as f32,
            window.height as f32 * 96.0 / window.dpi as f32,
        );
        if body {
            adjusted.top -= window.scroll_y;
            adjusted.bottom -= window.scroll_y;
            clip.top = HEADER_BOTTOM;
            clip.bottom = layout.body_bottom;
        }
        result.push(Spec {
            action,
            label,
            subtitle: String::new(),
            bounds: adjusted,
            clip,
            style,
            enabled,
            icon: icon.to_string(),
            focused: view.focused == action,
            selected: false,
        });
    };

    let make_option =
        |action: Action, label: String, subtitle: String, bounds: D2D_RECT_F, selected: bool| {
            let mut adjusted = bounds;
            adjusted.top -= window.scroll_y;
            adjusted.bottom -= window.scroll_y;
            let clip = rect_f(
                0.0,
                HEADER_BOTTOM,
                window.width as f32 * 96.0 / window.dpi as f32,
                layout.body_bottom,
            );
            Spec {
                action,
                label,
                subtitle,
                bounds: adjusted,
                clip,
                style: Style::Secondary,
                enabled: true,
                icon: String::new(),
                focused: view.focused == action,
                selected,
            }
        };

    if view.page == Page::Main {
        add(
            Action::WindowPicker,
            i18n::tr(state, "action.select_window"),
            layout.window_picker,
            Style::Quiet,
            !active,
            false,
            "\u{E7F4}",
        );
        add(
            Action::Settings,
            i18n::tr(state, "action.settings"),
            layout.settings,
            Style::Quiet,
            !active,
            false,
            "\u{E713}",
        );
        let label = match view.phase {
            Phase::Stopping => i18n::tr(state, "action.stopping"),
            Phase::Running => i18n::tr(state, "action.stop"),
            Phase::Completed => {
                if view.copied {
                    i18n::tr(state, "action.copied")
                } else {
                    i18n::tr(state, "action.copy")
                }
            }
            Phase::Ready => i18n::tr(state, "action.start"),
            Phase::Stopped | Phase::Failed => i18n::tr(state, "action.retry"),
        };
        add(
            Action::Primary,
            label,
            layout.primary,
            Style::Primary,
            view.phase != Phase::Stopping,
            true,
            "",
        );
        if !active && view.has_success {
            let secondary_label = if view.phase == Phase::Completed {
                i18n::tr(state, "action.scan_again")
            } else if view.copied {
                i18n::tr(state, "action.previous_copied")
            } else {
                i18n::tr(state, "action.copy_previous")
            };
            add(
                Action::Secondary,
                secondary_label,
                layout.secondary,
                Style::Quiet,
                true,
                false,
                "",
            );
        }
        if view.phase == Phase::Completed {
            add(
                Action::Details,
                i18n::tr(state, "action.details"),
                layout.details,
                Style::Quiet,
                true,
                false,
                "",
            );
            add(
                Action::Save,
                i18n::tr(state, "action.save"),
                layout.save,
                Style::Quiet,
                true,
                false,
                "",
            );
        }
    } else {
        add(
            Action::Back,
            i18n::tr(state, "action.back"),
            layout.settings,
            Style::Quiet,
            true,
            false,
            "\u{E72B}",
        );
        if view.page == Page::Settings {
            add(
                Action::Theme,
                view.theme_label.clone(),
                layout.theme,
                Style::Secondary,
                true,
                true,
                "",
            );
            add(
                Action::Language,
                view.language_label.clone(),
                layout.language,
                Style::Secondary,
                true,
                true,
                "",
            );
            add(
                Action::StopKey,
                view.stop_key_button_label.clone(),
                layout.stop_key,
                Style::Secondary,
                !active,
                true,
                "",
            );
        } else if view.page == Page::Windows {
            let mut options = Vec::with_capacity(window.window_candidates.len() + 1);
            options.push(make_option(
                Action::SelectAutoWindow,
                i18n::tr(state, "window.auto_title"),
                i18n::tr(state, "window.auto_subtitle"),
                layout.auto_window,
                !view.target_selected,
            ));
            for (idx, item) in window.window_candidates.iter().enumerate() {
                let top =
                    layout.window_list_top + idx as f32 * (WINDOW_ITEM_HEIGHT + WINDOW_ITEM_GAP);
                let bounds = rect_f(
                    layout.auto_window.left,
                    top,
                    layout.auto_window.right,
                    top + WINDOW_ITEM_HEIGHT,
                );
                let source = if item.process_name.is_empty() {
                    format!("PID {}", item.pid)
                } else {
                    item.process_name.clone()
                };
                let subtitle = if item.minimized {
                    i18n::tr_with(
                        state,
                        "window.item_subtitle_minimized",
                        vec![arg(source), arg(item.width), arg(item.height)],
                    )
                } else {
                    i18n::tr_with(
                        state,
                        "window.item_subtitle",
                        vec![arg(source), arg(item.width), arg(item.height)],
                    )
                };
                let selected = view.target_selected && view.selected_hwnd == item.hwnd.0 as isize;
                options.push(make_option(
                    Action::SelectWindow(idx),
                    item.title.clone(),
                    subtitle,
                    bounds,
                    selected,
                ));
            }
            drop(add);
            result.extend(options);
            result.push(Spec {
                action: Action::RefreshWindows,
                label: i18n::tr(state, "action.refresh"),
                bounds: layout.refresh_windows,
                clip: rect_f(
                    0.0,
                    0.0,
                    window.width as f32 * 96.0 / window.dpi as f32,
                    window.height as f32 * 96.0 / window.dpi as f32,
                ),
                style: Style::Quiet,
                enabled: true,
                icon: "\u{E72C}".to_string(),
                focused: view.focused == Action::RefreshWindows,
                ..Default::default()
            });
            return result;
        } else {
            add(
                Action::Save,
                i18n::tr(state, "action.save"),
                layout.save,
                Style::Quiet,
                true,
                false,
                "",
            );
        }
    }

    let failed = matches!(view.phase, Phase::Failed | Phase::Stopped);
    if view.diagnostic && (view.page == Page::Settings || (view.page == Page::Main && failed)) {
        add(
            Action::Diagnostic,
            i18n::tr(state, "action.diagnostics"),
            layout.diagnostic,
            Style::Quiet,
            !active,
            false,
            "",
        );
    }
    if view.page == Page::Settings {
        add(
            Action::Repository,
            view.repository_label.clone(),
            layout.repository,
            Style::Quiet,
            true,
            false,
            "",
        );
    }
    result
}

pub fn paint(state: &AppState) -> Result<(), Error> {
    let colors = theme::resolve(state);
    let (hwnd, dpi) = {
        let window = state.main_window.borrow();
        (window.hwnd, window.dpi)
    };
    let cursor = button::cursor_position(hwnd, dpi);
    let capture_op = {
        let mut window = state.main_window.borrow_mut();
        composition::create(state, &mut window.composition, hwnd)?;

        let width = window.width as f32 * 96.0 / window.dpi as f32;
        if window.redraw {
            let material = window.material;
            let scroll_y = window.scroll_y;
            let view = window.view.clone();
            let layout = window.layout;
            let pixel_w = window.width;
            let pixel_h = window.height;
            let dpi = window.dpi;

            composition::draw(
                state,
                &mut window.composition.content,
                pixel_w,
                pixel_h,
                dpi,
                |target, origin| {
                    let clear_color = if material {
                        D2D1_COLOR_F {
                            r: 0.0,
                            g: 0.0,
                            b: 0.0,
                            a: 0.0,
                        }
                    } else {
                        colors.background
                    };
                    unsafe { target.Clear(Some(&clear_color)) };

                    drawing::text(
                        state,
                        target,
                        &i18n::tr(state, "app.name"),
                        layout.title,
                        20.0,
                        colors.text,
                        Alignment::Leading,
                        DEFAULT_FONT,
                    );
                    if i18n::current(state) == Language::ZhCn {
                        drawing::fill(target, layout.title_separator, colors.muted, 1.0);
                        drawing::text(
                            state,
                            target,
                            "CountingMomo",
                            layout.product_name,
                            13.0,
                            colors.muted,
                            Alignment::Leading,
                            DEFAULT_FONT,
                        );
                    }

                    let clip_rect = rect_f(0.0, HEADER_BOTTOM, width, layout.body_bottom);
                    let scrolled = Matrix3x2::translation(origin.m31, origin.m32 - scroll_y);
                    unsafe {
                        target.PushAxisAlignedClip(&clip_rect, D2D1_ANTIALIAS_MODE_ALIASED);
                        target.SetTransform(&scrolled);
                    }

                    drawing::fill(target, layout.card, colors.card, 8.0);
                    if layout.divider_y > 0.0 {
                        drawing::line(
                            target,
                            point_f(layout.card.left + 24.0, layout.divider_y),
                            point_f(layout.card.right - 24.0, layout.divider_y),
                            colors.line,
                            1.0,
                        );
                    }

                    if view.page == Page::Settings {
                        drawing::text(
                            state,
                            target,
                            &i18n::tr(state, "settings.heading"),
                            layout.heading,
                            16.0,
                            colors.text,
                            Alignment::Leading,
                            DEFAULT_FONT,
                        );
                        if !view.hotkey_available {
                            drawing::text(
                                state,
                                target,
                                &i18n::tr(state, "settings.hotkey_unavailable"),
                                layout.hotkey_status,
                                13.0,
                                colors.danger,
                                Alignment::Leading,
                                DEFAULT_FONT,
                            );
                        }
                    } else if view.page == Page::Windows {
                        drawing::text(
                            state,
                            target,
                            &i18n::tr(state, "window.picker_heading"),
                            layout.heading,
                            16.0,
                            colors.text,
                            Alignment::Leading,
                            DEFAULT_FONT,
                        );
                        if view.window_count == 0 {
                            drawing::text(
                                state,
                                target,
                                &i18n::tr(state, "window.picker_empty"),
                                layout.description,
                                13.0,
                                colors.muted,
                                Alignment::Leading,
                                DEFAULT_FONT,
                            );
                        }
                    } else if view.page == Page::Details {
                        drawing::text(
                            state,
                            target,
                            &i18n::tr(state, "action.details"),
                            layout.heading,
                            16.0,
                            colors.text,
                            Alignment::Leading,
                            DEFAULT_FONT,
                        );
                        if let Some(last) = state.result.borrow().last_success.as_ref() {
                            let mut top = layout.summary.top;
                            for summary in &last.summaries {
                                drawing::text(
                                    state,
                                    target,
                                    &i18n::tr(state, &format!("category.{}", summary.id)),
                                    rect_f(
                                        layout.summary.left,
                                        top,
                                        layout.summary.right,
                                        top + 24.0,
                                    ),
                                    14.0,
                                    colors.text,
                                    Alignment::Leading,
                                    DEFAULT_FONT,
                                );
                                drawing::text(
                                    state,
                                    target,
                                    &i18n::tr_with(
                                        state,
                                        "summary.category_counts",
                                        vec![arg(summary.owned), arg(summary.count)],
                                    ),
                                    rect_f(
                                        layout.summary.left,
                                        top + 24.0,
                                        layout.summary.right,
                                        top + 46.0,
                                    ),
                                    13.0,
                                    colors.muted,
                                    Alignment::Leading,
                                    DEFAULT_FONT,
                                );
                                top += 56.0;
                            }
                        }
                        if !view.warning.is_empty() {
                            drawing::text(
                                state,
                                target,
                                &view.warning,
                                layout.description,
                                13.0,
                                colors.danger,
                                Alignment::Leading,
                                DEFAULT_FONT,
                            );
                        }
                    } else if view.phase == Phase::Completed && view.has_success {
                        drawing::text(
                            state,
                            target,
                            &i18n::tr(state, "scan.completed"),
                            layout.heading,
                            16.0,
                            colors.text,
                            Alignment::Leading,
                            DEFAULT_FONT,
                        );
                        drawing::text(
                            state,
                            target,
                            &i18n::tr_with(
                                state,
                                "summary.elapsed",
                                vec![arg(format!("{:.1}", view.completed_seconds))],
                            ),
                            layout.elapsed,
                            13.0,
                            colors.muted,
                            Alignment::Trailing,
                            DEFAULT_FONT,
                        );
                        draw_metrics(
                            state,
                            target,
                            layout.metrics,
                            &i18n::tr(state, "summary.owned"),
                            &format_count(view.owned),
                            &i18n::tr(state, "summary.unowned"),
                            &format_count(view.total - view.owned),
                            &colors,
                            30.0,
                        );
                        drawing::text(
                            state,
                            target,
                            &i18n::tr_with(
                                state,
                                "summary.total",
                                vec![arg(format_count(view.total))],
                            ),
                            layout.action_description,
                            13.0,
                            colors.muted,
                            Alignment::Leading,
                            DEFAULT_FONT,
                        );
                    } else if matches!(view.phase, Phase::Running | Phase::Stopping) {
                        drawing::text(
                            state,
                            target,
                            &i18n::tr(
                                state,
                                if view.phase == Phase::Stopping {
                                    "scan.stopping"
                                } else {
                                    "scan.running"
                                },
                            ),
                            layout.heading,
                            16.0,
                            colors.text,
                            Alignment::Leading,
                            DEFAULT_FONT,
                        );
                        let category = if view.phase == Phase::Stopping {
                            i18n::tr(state, "scan.finishing")
                        } else if view.category.is_empty() {
                            i18n::tr(state, "scan.preparing")
                        } else {
                            view.category.clone()
                        };
                        drawing::text(
                            state,
                            target,
                            &category,
                            layout.description,
                            14.0,
                            colors.muted,
                            Alignment::Leading,
                            DEFAULT_FONT,
                        );
                        let elapsed = view.elapsed;
                        draw_metrics(
                            state,
                            target,
                            layout.metrics,
                            &i18n::tr(state, "scan.items_read"),
                            &i18n::tr_with(
                                state,
                                "scan.item_count",
                                vec![arg(view.category_count)],
                            ),
                            &i18n::tr(state, "scan.elapsed"),
                            &format!("{:02}:{:02}", elapsed / 60, elapsed % 60),
                            &colors,
                            22.0,
                        );
                        if view.phase == Phase::Running {
                            let hint = if view.hotkey_available {
                                i18n::tr_with(
                                    state,
                                    "scan.stop_hint",
                                    vec![arg(&view.stop_key_label)],
                                )
                            } else {
                                i18n::tr(state, "scan.switch_window_hint")
                            };
                            drawing::text(
                                state,
                                target,
                                &hint,
                                layout.action_description,
                                13.0,
                                colors.muted,
                                Alignment::Leading,
                                DEFAULT_FONT,
                            );
                        }
                    } else if view.phase == Phase::Ready {
                        drawing::text(
                            state,
                            target,
                            &i18n::tr(state, "scan.heading"),
                            layout.heading,
                            16.0,
                            colors.text,
                            Alignment::Leading,
                            DEFAULT_FONT,
                        );
                        drawing::text(
                            state,
                            target,
                            &i18n::tr(state, "scan.instructions"),
                            layout.description,
                            14.0,
                            colors.muted,
                            Alignment::Leading,
                            DEFAULT_FONT,
                        );
                        if view.target_selected {
                            let (status_text, status_color) = if view.target_valid {
                                (
                                    i18n::tr_with(
                                        state,
                                        "window.selected_status",
                                        vec![arg(&view.target_label)],
                                    ),
                                    colors.muted,
                                )
                            } else {
                                (
                                    i18n::tr(state, "window.selected_unavailable"),
                                    colors.danger,
                                )
                            };
                            drawing::text_single_line(
                                state,
                                target,
                                &status_text,
                                layout.action_description,
                                13.0,
                                status_color,
                                Alignment::Leading,
                                DEFAULT_FONT,
                            );
                        } else {
                            drawing::text(
                                state,
                                target,
                                &i18n::tr(
                                    state,
                                    if view.target_valid {
                                        "scan.game_running"
                                    } else {
                                        "scan.start_game"
                                    },
                                ),
                                layout.action_description,
                                13.0,
                                colors.muted,
                                Alignment::Leading,
                                DEFAULT_FONT,
                            );
                        }
                    } else {
                        drawing::text(
                            state,
                            target,
                            &i18n::tr(
                                state,
                                if view.phase == Phase::Stopped {
                                    "scan.stopped"
                                } else {
                                    "scan.failed"
                                },
                            ),
                            layout.heading,
                            16.0,
                            colors.text,
                            Alignment::Leading,
                            DEFAULT_FONT,
                        );
                        drawing::text(
                            state,
                            target,
                            &view.message,
                            layout.description,
                            14.0,
                            colors.danger,
                            Alignment::Leading,
                            DEFAULT_FONT,
                        );
                        if view.target_selected {
                            let (status_text, status_color) = if view.target_valid {
                                (
                                    i18n::tr_with(
                                        state,
                                        "window.selected_status",
                                        vec![arg(&view.target_label)],
                                    ),
                                    colors.muted,
                                )
                            } else {
                                (
                                    i18n::tr(state, "window.selected_unavailable"),
                                    colors.danger,
                                )
                            };
                            drawing::text_single_line(
                                state,
                                target,
                                &status_text,
                                layout.action_description,
                                13.0,
                                status_color,
                                Alignment::Leading,
                                DEFAULT_FONT,
                            );
                        }
                    }

                    unsafe { target.SetTransform(&origin) };
                    if !view.notice.is_empty() {
                        drawing::fill(target, layout.notice, colors.soft, 8.0);
                        drawing::outline(target, layout.notice, colors.line, 8.0, 1.0);
                        drawing::text(
                            state,
                            target,
                            &view.notice,
                            rect_f(
                                layout.notice.left + 12.0,
                                layout.notice.top + 4.0,
                                layout.notice.right - 12.0,
                                layout.notice.bottom - 4.0,
                            ),
                            13.0,
                            colors.text,
                            Alignment::Leading,
                            DEFAULT_FONT,
                        );
                    }
                    unsafe { target.PopAxisAlignedClip() };

                    if view.page == Page::Windows {
                        drawing::text_single_line(
                            state,
                            target,
                            &i18n::tr_with(
                                state,
                                "window.picker_count",
                                vec![arg(view.window_count)],
                            ),
                            layout.footer,
                            13.0,
                            colors.muted,
                            Alignment::Leading,
                            DEFAULT_FONT,
                        );
                    } else if view.page == Page::Main
                        && (!view.hotkey_available || view.phase == Phase::Ready)
                    {
                        let footer_text = if view.hotkey_available {
                            i18n::tr(state, "scan.footer")
                        } else {
                            view.hotkey_warning.clone()
                        };
                        drawing::text(
                            state,
                            target,
                            &footer_text,
                            layout.footer,
                            13.0,
                            if view.hotkey_available {
                                colors.muted
                            } else {
                                colors.danger
                            },
                            Alignment::Leading,
                            DEFAULT_FONT,
                        );
                    }
                },
            )?;
        }

        let specs = build_buttons(state, &window);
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
        let mut window = state.main_window.borrow_mut();
        window.redraw = false;
        window.repaint_buttons = false;
    }
    Ok(())
}
