use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D1_COLOR_F};
use windows::Win32::Graphics::Direct2D::{D2D1_ANTIALIAS_MODE_ALIASED, ID2D1DeviceContext};
use windows_numerics::Matrix3x2;

use crate::core::i18n;
use crate::core::{AppState, Error, arg};
use crate::features::scan::catalog::{self, CatalogStatus};
use crate::features::scan::{Phase, ScanMode};
use crate::ui::button::{self, Accessory, Action, Spec, Style};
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
    let full_clip = rect_f(
        0.0,
        0.0,
        window.width as f32 * 96.0 / window.dpi as f32,
        window.height as f32 * 96.0 / window.dpi as f32,
    );
    let mut result = Vec::new();

    let make_button = |action: Action,
                       label: String,
                       bounds: D2D_RECT_F,
                       style: Style,
                       enabled: bool,
                       body: bool,
                       icon: &str| {
        let mut adjusted = bounds;
        let clip = if body {
            adjusted.top -= window.scroll_y;
            adjusted.bottom -= window.scroll_y;
            layout.scroll_viewport
        } else {
            full_clip
        };
        Spec {
            action,
            label,
            subtitle: String::new(),
            value: String::new(),
            accessory: Accessory::None,
            bounds: adjusted,
            clip,
            style,
            enabled,
            icon: icon.to_string(),
            focused: view.focused == action,
            selected: false,
        }
    };

    let make_setting_value = |action: Action,
                              label: String,
                              value: String,
                              bounds: D2D_RECT_F,
                              enabled: bool,
                              selected: bool| {
        let mut adjusted = bounds;
        adjusted.top -= window.scroll_y;
        adjusted.bottom -= window.scroll_y;
        Spec {
            action,
            label,
            subtitle: String::new(),
            value,
            accessory: Accessory::Value,
            bounds: adjusted,
            clip: layout.scroll_viewport,
            style: Style::Secondary,
            enabled,
            icon: String::new(),
            focused: view.focused == action,
            selected,
        }
    };

    let make_setting_switch =
        |action: Action, label: String, subtitle: String, bounds: D2D_RECT_F, on: bool| {
            let mut adjusted = bounds;
            adjusted.top -= window.scroll_y;
            adjusted.bottom -= window.scroll_y;
            Spec {
                action,
                label,
                subtitle,
                value: String::new(),
                accessory: Accessory::Switch(on),
                bounds: adjusted,
                clip: layout.scroll_viewport,
                style: Style::Secondary,
                enabled: true,
                icon: String::new(),
                focused: view.focused == action,
                selected: false,
            }
        };

    let make_option =
        |action: Action, label: String, subtitle: String, bounds: D2D_RECT_F, selected: bool| {
            let mut adjusted = bounds;
            adjusted.top -= window.scroll_y;
            adjusted.bottom -= window.scroll_y;
            Spec {
                action,
                label,
                subtitle,
                value: String::new(),
                accessory: Accessory::None,
                bounds: adjusted,
                clip: layout.scroll_viewport,
                style: Style::Secondary,
                enabled: true,
                icon: String::new(),
                focused: view.focused == action,
                selected,
            }
        };

    // Push buttons in natural visual order (Header -> Mode tabs -> Card body -> Footer) for Tab navigation.
    if view.page == Page::Main {
        result.push(make_button(
            Action::WindowPicker,
            i18n::tr(state, "action.select_window"),
            layout.window_picker,
            Style::Quiet,
            !active,
            false,
            "\u{E7F4}",
        ));
        result.push(make_button(
            Action::Settings,
            i18n::tr(state, "action.settings"),
            layout.settings,
            Style::Quiet,
            !active,
            false,
            "\u{E713}",
        ));
        if !active {
            let modes = [
                (ScanMode::Compendium, "mode.compendium"),
                (ScanMode::Sketches, "mode.sketches"),
                (ScanMode::Rejuvenate, "mode.rejuvenate"),
            ];
            for (idx, (mode, key)) in modes.into_iter().enumerate() {
                let mut bounds = layout.mode_buttons[idx];
                bounds.top -= window.scroll_y;
                bounds.bottom -= window.scroll_y;
                result.push(Spec {
                    action: Action::SelectMode(mode),
                    label: i18n::tr(state, key),
                    subtitle: String::new(),
                    value: String::new(),
                    accessory: Accessory::None,
                    bounds,
                    clip: layout.scroll_viewport,
                    style: Style::Segment,
                    enabled: true,
                    icon: String::new(),
                    focused: view.focused == Action::SelectMode(mode),
                    selected: view.mode == mode,
                });
            }
        }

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
        result.push(make_button(
            Action::Primary,
            label,
            layout.primary,
            Style::Primary,
            view.phase != Phase::Stopping,
            true,
            "",
        ));

        if view.phase == Phase::Completed {
            result.push(make_button(
                Action::Details,
                i18n::tr(state, "action.details"),
                layout.details,
                Style::Quiet,
                true,
                false,
                "\u{E8FD}",
            ));
            result.push(make_button(
                Action::Save,
                i18n::tr(state, "action.save"),
                layout.save,
                Style::Quiet,
                true,
                false,
                "\u{E74E}",
            ));
        }
        let show_diag_on_main = matches!(
            view.phase,
            Phase::Failed | Phase::Stopped | Phase::Completed
        );
        if view.diagnostic && show_diag_on_main {
            result.push(make_button(
                Action::Diagnostic,
                i18n::tr(state, "action.diagnostics"),
                layout.diagnostic,
                Style::Quiet,
                !active,
                false,
                "\u{E8B7}",
            ));
        }
        if !active && view.has_success {
            let (secondary_label, secondary_icon) = if view.phase == Phase::Completed {
                (i18n::tr(state, "action.scan_again"), "\u{E72C}")
            } else if view.copied {
                (i18n::tr(state, "action.previous_copied"), "")
            } else {
                (i18n::tr(state, "action.copy_previous"), "")
            };
            result.push(make_button(
                Action::Secondary,
                secondary_label,
                layout.secondary,
                Style::Quiet,
                true,
                false,
                secondary_icon,
            ));
        }
    } else {
        result.push(make_button(
            Action::Back,
            i18n::tr(state, "action.back"),
            layout.settings,
            Style::Quiet,
            true,
            false,
            "\u{E72B}",
        ));
        if view.page == Page::Settings {
            result.push(make_setting_value(
                Action::Theme,
                i18n::tr(state, "settings.theme"),
                view.theme_label.clone(),
                layout.theme,
                true,
                false,
            ));
            result.push(make_setting_value(
                Action::Language,
                i18n::tr(state, "settings.language"),
                view.language_label.clone(),
                layout.language,
                true,
                false,
            ));
            result.push(make_setting_value(
                Action::StopKey,
                i18n::tr(state, "settings.stop_key"),
                view.stop_key_value.clone(),
                layout.stop_key,
                !active,
                view.recording_stop_key,
            ));
            result.push(make_setting_switch(
                Action::DebugDiagnostics,
                i18n::tr(state, "settings.debug_diagnostics"),
                i18n::tr(state, "settings.debug_diagnostics_desc"),
                layout.debug_diagnostics,
                view.debug_diagnostics,
            ));
            if view.diagnostic {
                result.push(make_button(
                    Action::Diagnostic,
                    i18n::tr(state, "action.diagnostics"),
                    layout.diagnostic,
                    Style::Quiet,
                    !active,
                    false,
                    "\u{E8B7}",
                ));
            }
            result.push(make_button(
                Action::Repository,
                view.repository_label.clone(),
                layout.repository,
                Style::Quiet,
                true,
                false,
                "\u{E8A7}",
            ));
        } else if view.page == Page::Windows {
            result.push(make_option(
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
                result.push(make_option(
                    Action::SelectWindow(idx),
                    item.title.clone(),
                    subtitle,
                    bounds,
                    selected,
                ));
            }
            result.push(Spec {
                action: Action::RefreshWindows,
                label: i18n::tr(state, "action.refresh"),
                bounds: layout.refresh_windows,
                clip: full_clip,
                style: Style::Quiet,
                enabled: true,
                icon: "\u{E72C}".to_string(),
                focused: view.focused == Action::RefreshWindows,
                ..Default::default()
            });
            return result;
        } else {
            result.push(make_button(
                Action::Save,
                i18n::tr(state, "action.save"),
                layout.save,
                Style::Quiet,
                true,
                false,
                "\u{E74E}",
            ));
        }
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

                    let px = 96.0 / dpi as f32;
                    let half_px = 0.5 * px;

                    let bar = layout.catalog_bar;
                    let bar_w = (bar.right - bar.left).max(0.0);
                    match &view.catalog_status {
                        CatalogStatus::Ready(meta) => {
                            let badge_text = i18n::tr_with(
                                state,
                                "catalog.version_badge",
                                vec![arg(&meta.game_version)],
                            );
                            let updated_text = i18n::tr_with(
                                state,
                                "catalog.updated",
                                vec![arg(catalog::format_local_timestamp(meta.generated_at))],
                            );
                            let measured = drawing::measure_text_width(
                                state,
                                &badge_text,
                                12.0,
                                true,
                                DEFAULT_FONT,
                            );
                            let pill_w = (measured + 16.0).clamp(48.0, bar_w);
                            let pill = rect_f(bar.left, bar.top, bar.left + pill_w, bar.bottom);
                            drawing::fill(target, pill, colors.accent, 4.0);
                            drawing::text_single_line_semibold(
                                state,
                                target,
                                &badge_text,
                                pill,
                                12.0,
                                colors.accent_text,
                                Alignment::Center,
                                DEFAULT_FONT,
                            );
                            let detail_left = pill.right + 8.0;
                            if detail_left + 12.0 < bar.right {
                                drawing::text_single_line(
                                    state,
                                    target,
                                    &updated_text,
                                    rect_f(detail_left, bar.top, bar.right, bar.bottom),
                                    12.5,
                                    colors.muted,
                                    Alignment::Leading,
                                    DEFAULT_FONT,
                                );
                            }
                        }
                        CatalogStatus::Missing | CatalogStatus::Invalid => {
                            let (badge_text, detail_text) =
                                if view.catalog_status == CatalogStatus::Missing {
                                    (
                                        i18n::tr(state, "catalog.missing_badge"),
                                        i18n::tr(state, "catalog.missing_detail"),
                                    )
                                } else {
                                    (
                                        i18n::tr(state, "catalog.invalid_badge"),
                                        i18n::tr(state, "catalog.invalid_detail"),
                                    )
                                };
                            let measured = drawing::measure_text_width(
                                state,
                                &badge_text,
                                12.0,
                                true,
                                DEFAULT_FONT,
                            );
                            let pill_w = (measured + 16.0).clamp(48.0, bar_w);
                            let pill = rect_f(
                                bar.left + half_px,
                                bar.top + half_px,
                                (bar.left + pill_w - half_px).max(bar.left + half_px),
                                bar.bottom - half_px,
                            );
                            drawing::fill(target, pill, colors.soft, 4.0);
                            drawing::outline(target, pill, colors.danger, 4.0, px);
                            drawing::text_single_line_semibold(
                                state,
                                target,
                                &badge_text,
                                rect_f(bar.left, bar.top, bar.left + pill_w, bar.bottom),
                                12.0,
                                colors.danger,
                                Alignment::Center,
                                DEFAULT_FONT,
                            );
                            let detail_left = bar.left + pill_w + 8.0;
                            if detail_left + 12.0 < bar.right {
                                drawing::text_single_line(
                                    state,
                                    target,
                                    &detail_text,
                                    rect_f(detail_left, bar.top, bar.right, bar.bottom),
                                    12.5,
                                    colors.danger,
                                    Alignment::Leading,
                                    DEFAULT_FONT,
                                );
                            }
                        }
                    }

                    let max_scroll = layout.max_scroll();

                    if layout.inner_scroll {
                        // Fixed rounded card with pinned heading; only inner list viewport scrolls.
                        drawing::fill(target, layout.card, colors.card, 8.0);
                        let heading_key = if view.page == Page::Windows {
                            "window.picker_heading"
                        } else {
                            "action.details"
                        };
                        drawing::text_semibold(
                            state,
                            target,
                            &i18n::tr(state, heading_key),
                            layout.heading,
                            16.0,
                            colors.text,
                            Alignment::Leading,
                            DEFAULT_FONT,
                        );

                        let vp = layout.scroll_viewport;
                        let scrolled = Matrix3x2::translation(origin.m31, origin.m32 - scroll_y);
                        unsafe {
                            target.PushAxisAlignedClip(&vp, D2D1_ANTIALIAS_MODE_ALIASED);
                            target.SetTransform(&scrolled);
                        }

                        if view.page == Page::Windows {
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
                            if !view.warning.is_empty() {
                                drawing::fill(target, layout.warning, colors.soft, 6.0);
                                drawing::outline(target, layout.warning, colors.danger, 6.0, px);
                                drawing::text(
                                    state,
                                    target,
                                    &view.warning,
                                    rect_f(
                                        layout.warning.left + 10.0,
                                        layout.warning.top + 6.0,
                                        layout.warning.right - 10.0,
                                        layout.warning.bottom - 6.0,
                                    ),
                                    12.5,
                                    colors.danger,
                                    Alignment::Leading,
                                    DEFAULT_FONT,
                                );
                            }
                            if let Some(last) = state.result.borrow().get(view.mode) {
                                let count_key = if last.mode == ScanMode::Rejuvenate {
                                    "summary.rejuv_category_counts"
                                } else {
                                    "summary.category_counts"
                                };
                                let mut top = layout.summary.top;
                                for (idx, summary) in last.summaries.iter().enumerate() {
                                    if idx > 0 {
                                        drawing::line(
                                            target,
                                            point_f(layout.summary.left, top - half_px),
                                            point_f(layout.summary.right, top - half_px),
                                            colors.line,
                                            px,
                                        );
                                    }
                                    drawing::text(
                                        state,
                                        target,
                                        &i18n::tr(state, &format!("category.{}", summary.id)),
                                        rect_f(
                                            layout.summary.left,
                                            top + 4.0,
                                            layout.summary.right,
                                            top + 26.0,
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
                                            count_key,
                                            vec![arg(summary.owned), arg(summary.count)],
                                        ),
                                        rect_f(
                                            layout.summary.left,
                                            top + 26.0,
                                            layout.summary.right,
                                            top + 46.0,
                                        ),
                                        12.5,
                                        colors.muted,
                                        Alignment::Leading,
                                        DEFAULT_FONT,
                                    );
                                    top += 52.0;
                                }
                            }
                        }

                        unsafe {
                            target.SetTransform(&origin);
                            target.PopAxisAlignedClip();
                        }

                        // Subtle inner boundary hairlines & rounded thumb when list overflows.
                        if max_scroll > 0.5 {
                            if scroll_y > 0.5 {
                                drawing::line(
                                    target,
                                    point_f(layout.card.left + 16.0, vp.top + half_px),
                                    point_f(layout.card.right - 16.0, vp.top + half_px),
                                    colors.line,
                                    px,
                                );
                            }
                            if scroll_y < max_scroll - 0.5 {
                                drawing::line(
                                    target,
                                    point_f(layout.card.left + 16.0, vp.bottom - half_px),
                                    point_f(layout.card.right - 16.0, vp.bottom - half_px),
                                    colors.line,
                                    px,
                                );
                            }
                            let vp_h = (vp.bottom - vp.top).max(1.0);
                            let total_h = (layout.content_height - layout.content_top).max(vp_h);
                            let thumb_h = (vp_h * vp_h / total_h).clamp(24.0, vp_h);
                            let frac = (scroll_y / max_scroll).clamp(0.0, 1.0);
                            let thumb_top = vp.top + frac * (vp_h - thumb_h);
                            let thumb_r = layout.card.right - 8.0;
                            let thumb_l = thumb_r - 4.0;
                            drawing::fill(
                                target,
                                rect_f(thumb_l, thumb_top, thumb_r, thumb_top + thumb_h),
                                colors.scrollbar,
                                2.0,
                            );
                        }

                        if !view.notice.is_empty() {
                            drawing::fill(target, layout.notice, colors.soft, 8.0);
                            drawing::outline(target, layout.notice, colors.line, 8.0, px);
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
                    } else {
                        let clip_rect = rect_f(0.0, HEADER_BOTTOM, width, layout.body_bottom);
                        let scrolled = Matrix3x2::translation(origin.m31, origin.m32 - scroll_y);
                        unsafe {
                            target.PushAxisAlignedClip(&clip_rect, D2D1_ANTIALIAS_MODE_ALIASED);
                            target.SetTransform(&scrolled);
                        }

                        drawing::fill(target, layout.card, colors.card, 8.0);
                        if layout.mode_track.bottom > layout.mode_track.top {
                            let tr = rect_f(
                                layout.mode_track.left + half_px,
                                layout.mode_track.top + half_px,
                                layout.mode_track.right - half_px,
                                layout.mode_track.bottom - half_px,
                            );
                            drawing::fill(target, tr, colors.track, 7.0);
                            drawing::outline(target, tr, colors.line, 7.0, px);
                        }
                        if layout.divider_y > 0.0 {
                            drawing::line(
                                target,
                                point_f(layout.card.left + 24.0, layout.divider_y),
                                point_f(layout.card.right - 24.0, layout.divider_y),
                                colors.line,
                                px,
                            );
                        }

                        if view.page == Page::Settings {
                            drawing::text_semibold(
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
                        } else if view.phase == Phase::Completed && view.has_success {
                            let has_warning = !view.warning.is_empty();
                            drawing::text_semibold(
                                state,
                                target,
                                &i18n::tr(
                                    state,
                                    if has_warning {
                                        "scan.completed_warning"
                                    } else {
                                        "scan.completed"
                                    },
                                ),
                                layout.heading,
                                16.0,
                                if has_warning {
                                    colors.danger
                                } else {
                                    colors.text
                                },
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
                            let (first_label, first_val, second_label, second_val, bottom_text) =
                                match view.result_mode {
                                    ScanMode::Compendium => (
                                        i18n::tr(state, "summary.owned"),
                                        format_count(view.owned),
                                        i18n::tr(state, "summary.unowned"),
                                        format_count(view.total - view.owned),
                                        i18n::tr_with(
                                            state,
                                            "summary.total",
                                            vec![arg(format_count(view.total))],
                                        ),
                                    ),
                                    ScanMode::Sketches => (
                                        i18n::tr(state, "summary.sketches_owned"),
                                        format_count(view.owned),
                                        i18n::tr(state, "summary.unowned"),
                                        format_count((view.total - view.owned).max(0)),
                                        i18n::tr_with(
                                            state,
                                            "summary.total",
                                            vec![arg(format_count(view.total))],
                                        ),
                                    ),
                                    ScanMode::Rejuvenate => (
                                        i18n::tr(state, "summary.rejuv_scanned"),
                                        format_count(view.total),
                                        i18n::tr(state, "summary.rejuv_refreshed"),
                                        format_count(view.owned),
                                        i18n::tr_with(
                                            state,
                                            "summary.rejuv_categories",
                                            vec![arg(view.summary_count)],
                                        ),
                                    ),
                                };
                            draw_metrics(
                                state,
                                target,
                                layout.metrics,
                                &first_label,
                                &first_val,
                                &second_label,
                                &second_val,
                                &colors,
                                if has_warning { 28.0 } else { 30.0 },
                            );
                            if has_warning {
                                drawing::fill(target, layout.warning, colors.soft, 6.0);
                                drawing::outline(target, layout.warning, colors.danger, 6.0, px);
                                let banner_text = if view.warning_summary.is_empty() {
                                    &view.warning
                                } else {
                                    &view.warning_summary
                                };
                                drawing::text(
                                    state,
                                    target,
                                    banner_text,
                                    rect_f(
                                        layout.warning.left + 10.0,
                                        layout.warning.top + 6.0,
                                        layout.warning.right - 10.0,
                                        layout.warning.bottom - 6.0,
                                    ),
                                    12.5,
                                    colors.danger,
                                    Alignment::Leading,
                                    DEFAULT_FONT,
                                );
                            }
                            let action_desc = if has_warning {
                                i18n::tr(state, "scan.completed_warning_hint")
                            } else {
                                bottom_text
                            };
                            drawing::text(
                                state,
                                target,
                                &action_desc,
                                layout.action_description,
                                13.0,
                                if has_warning {
                                    colors.danger
                                } else {
                                    colors.muted
                                },
                                Alignment::Leading,
                                DEFAULT_FONT,
                            );
                        } else if matches!(view.phase, Phase::Running | Phase::Stopping) {
                            drawing::text_semibold(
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
                            let (heading_key, instr_key, note_key) = match view.mode {
                                ScanMode::Compendium => ("scan.heading", "scan.instructions", None),
                                ScanMode::Sketches => (
                                    "scan.heading.sketches",
                                    "scan.instructions.sketches",
                                    Some("scan.note.sketches"),
                                ),
                                ScanMode::Rejuvenate => (
                                    "scan.heading.rejuvenate",
                                    "scan.instructions.rejuvenate",
                                    None,
                                ),
                            };
                            drawing::text_semibold(
                                state,
                                target,
                                &i18n::tr(state, heading_key),
                                layout.heading,
                                16.0,
                                colors.text,
                                Alignment::Leading,
                                DEFAULT_FONT,
                            );
                            drawing::text(
                                state,
                                target,
                                &i18n::tr(state, instr_key),
                                layout.description,
                                14.0,
                                colors.muted,
                                Alignment::Leading,
                                DEFAULT_FONT,
                            );
                            if let Some(key) = note_key {
                                drawing::text(
                                    state,
                                    target,
                                    &i18n::tr(state, key),
                                    layout.description_note,
                                    13.0,
                                    colors.muted,
                                    Alignment::Leading,
                                    DEFAULT_FONT,
                                );
                            }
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
                            drawing::text_semibold(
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
                            drawing::outline(target, layout.notice, colors.line, 8.0, px);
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
                    }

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
