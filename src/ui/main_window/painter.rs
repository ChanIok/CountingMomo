use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D1_COLOR_F};
use windows::Win32::Graphics::Direct2D::{
    D2D1_ANTIALIAS_MODE_ALIASED, D2D1_DRAW_TEXT_OPTIONS_NONE, ID2D1DeviceContext,
};
use windows_numerics::Matrix3x2;

use crate::core::i18n;
use crate::core::{AppState, Error, arg};
use crate::features::catalog::CatalogStatus;
use crate::features::result;
use crate::features::scan::{Phase, ScanMode, Stage};
use crate::ui::button::{self, Accessory, Action, Glyph, Spec, Style, ThemeChoice};
use crate::ui::composition;
use crate::ui::drawing::{self, Alignment, DEFAULT_FONT, Weight, point_f, rect_f};
use crate::ui::main_window::layout::{self, METRIC_CARD_HEIGHT, WARNING_FONT_SIZE};
use crate::ui::main_window::{Page, State};
use crate::ui::theme::{self, Palette, radius};

const PROMPT_INSET_X: f32 = 16.0;

fn format_count(value: i32) -> String {
    result::format_count(i64::from(value))
}

fn format_elapsed(state: &AppState, seconds: i64) -> String {
    let secs = seconds.max(0);
    if secs < 60 {
        i18n::tr_with(state, "summary.elapsed_sec", vec![arg(secs)])
    } else {
        i18n::tr_with(
            state,
            "summary.elapsed_min",
            vec![arg(secs / 60), arg(secs % 60)],
        )
    }
}

fn stage_label(state: &AppState, stage: Stage) -> String {
    let key = match stage {
        Stage::Preparing => "scan.stage.preparing",
        Stage::DownloadingCatalog => "scan.stage.downloading_catalog",
        Stage::AdjustingWindow => "scan.stage.adjusting_window",
        Stage::WaitingForeground => "scan.stage.waiting_foreground",
        Stage::WaitingLayout => "scan.stage.waiting_layout",
        Stage::SwitchingCategory => "scan.stage.switching_category",
        Stage::Collecting => "scan.stage.collecting",
        Stage::Completed => "scan.stage.completed",
    };
    i18n::tr(state, key)
}

fn draw_island(target: &ID2D1DeviceContext, rect: D2D_RECT_F, colors: &Palette, px: f32) {
    drawing::fill(target, rect, colors.island, radius::SURFACE);
    if colors.high_contrast {
        drawing::outline(target, rect, colors.text, radius::SURFACE, px);
    }
}

fn draw_prompt_title(
    state: &AppState,
    target: &ID2D1DeviceContext,
    rect: D2D_RECT_F,
    key: &str,
    colors: &Palette,
) {
    drawing::text_single_line(
        state,
        target,
        &i18n::tr(state, key),
        rect,
        12.0,
        colors.muted,
        Alignment::Leading,
        DEFAULT_FONT,
    );
}

fn draw_wrapped_centered(
    state: &AppState,
    target: &ID2D1DeviceContext,
    rect: D2D_RECT_F,
    text: &str,
    size: f32,
    color: D2D1_COLOR_F,
) {
    let width = (rect.right - rect.left).max(1.0);
    let Some((layout, height)) = drawing::wrapped_text_layout(state, text, width, size) else {
        return;
    };
    let origin = point_f(rect.left, (rect.top + rect.bottom - height) * 0.5);
    if let Ok(brush) = unsafe { target.CreateSolidColorBrush(&color, None) } {
        unsafe { target.DrawTextLayout(origin, &layout, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE) };
    }
}

fn draw_failure_card(
    state: &AppState,
    target: &ID2D1DeviceContext,
    mut rect: D2D_RECT_F,
    message: &str,
    colors: &Palette,
) {
    let text_width = rect.right - rect.left - 2.0 * PROMPT_INSET_X;
    let Some((text, height)) = drawing::wrapped_text_layout(state, message, text_width, 13.0)
    else {
        return;
    };
    rect.bottom = rect.bottom.max(rect.top + height.ceil() + 24.0);
    drawing::fill(target, rect, colors.danger_bg, radius::CONTAINER);
    let origin = point_f(
        rect.left + PROMPT_INSET_X,
        (rect.top + rect.bottom - height) * 0.5,
    );
    if let Ok(brush) = unsafe { target.CreateSolidColorBrush(&colors.danger_fg, None) } {
        unsafe { target.DrawTextLayout(origin, &text, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE) };
    }
}

fn draw_metric_card(
    state: &AppState,
    target: &ID2D1DeviceContext,
    rect: D2D_RECT_F,
    label: &str,
    value: &str,
    value_muted: bool,
    colors: &Palette,
) {
    drawing::fill(target, rect, colors.sub, radius::CONTAINER);
    // Center the label and number together when a notice reduces the card height.
    let content_top = (rect.top + rect.bottom - METRIC_CARD_HEIGHT) * 0.5;
    drawing::text_single_line(
        state,
        target,
        label,
        rect_f(
            rect.left + 16.0,
            content_top + 16.0,
            rect.right - 16.0,
            content_top + 34.0,
        ),
        12.0,
        colors.muted,
        Alignment::Leading,
        DEFAULT_FONT,
    );
    let value_size = if value.len() >= 8 { 24.0 } else { 30.0 };
    drawing::text_tabular(
        state,
        target,
        value,
        rect_f(
            rect.left + 16.0,
            content_top + 40.0,
            rect.right - 16.0,
            content_top + METRIC_CARD_HEIGHT - 14.0,
        ),
        value_size,
        if value_muted && !colors.high_contrast {
            colors.muted
        } else {
            colors.text
        },
        Alignment::Leading,
        Weight::SemiBold,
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
    let mut specs = Vec::new();

    let mut push = |spec: Spec| {
        if spec.bounds.right > spec.bounds.left && spec.bounds.bottom > spec.bounds.top {
            specs.push(spec);
        }
    };

    if layout.title_update.right > layout.title_update.left {
        push(Spec {
            action: Action::InstallAppUpdate,
            label: layout::title_update_label(state, view),
            bounds: layout.title_update,
            clip: full_clip,
            style: Style::TitleUpdate,
            align: Alignment::Center,
            on_canvas: true,
            enabled: !active && !view.app_updating && !view.app_update_checking,
            selected: view.app_updating,
            focused: view.focused == Action::InstallAppUpdate,
            ..Default::default()
        });
    }

    push(Spec {
        action: Action::ToggleAlwaysOnTop,
        bounds: layout.title_pin,
        clip: full_clip,
        style: Style::Ghost,
        glyph: Glyph::Pin,
        align: Alignment::Center,
        on_canvas: true,
        enabled: true,
        selected: view.always_on_top,
        focused: view.focused == Action::ToggleAlwaysOnTop,
        subtle_text: true,
        ..Default::default()
    });

    push(Spec {
        action: Action::Settings,
        bounds: layout.title_settings,
        clip: full_clip,
        style: Style::Ghost,
        glyph: Glyph::Settings,
        align: Alignment::Center,
        on_canvas: true,
        enabled: !active,
        focused: view.focused == Action::Settings,
        subtle_text: true,
        ..Default::default()
    });

    push(Spec {
        action: Action::Minimize,
        bounds: layout.title_minimize,
        clip: full_clip,
        style: Style::Ghost,
        glyph: Glyph::Minimize,
        align: Alignment::Center,
        on_canvas: true,
        enabled: true,
        focused: view.focused == Action::Minimize,
        subtle_text: true,
        ..Default::default()
    });

    push(Spec {
        action: Action::Close,
        bounds: layout.title_close,
        clip: full_clip,
        style: Style::Close,
        glyph: Glyph::Close,
        align: Alignment::Center,
        on_canvas: true,
        enabled: true,
        focused: view.focused == Action::Close,
        ..Default::default()
    });

    if matches!(view.page, Page::Details | Page::Settings) {
        push(Spec {
            action: Action::Back,
            bounds: layout.back,
            clip: full_clip,
            style: Style::Ghost,
            glyph: Glyph::Back,
            enabled: true,
            focused: view.focused == Action::Back,
            ..Default::default()
        });
    }

    match view.page {
        Page::Main => {
            // Left navigation island: 6 collection modes.
            for mode in ScanMode::ALL {
                let idx = mode.index();
                let key = match mode {
                    ScanMode::Compendium => "mode.compendium",
                    ScanMode::Sketches => "mode.sketches",
                    ScanMode::Rejuvenate => "mode.rejuvenate",
                    ScanMode::Courses => "mode.courses",
                    ScanMode::Readables => "mode.readables",
                    ScanMode::Records => "mode.records",
                };
                push(Spec {
                    action: Action::SelectMode(mode),
                    label: i18n::tr(state, key),
                    accessory: if view.mode_ready[idx] {
                        Accessory::Checkmark
                    } else {
                        Accessory::None
                    },
                    bounds: layout.mode_buttons[idx],
                    clip: full_clip,
                    style: Style::NavItem,
                    align: Alignment::Leading,
                    enabled: !active,
                    selected: view.mode == mode,
                    focused: view.focused == Action::SelectMode(mode),
                    ..Default::default()
                });
            }

            if layout.nav_staging_clear.right > layout.nav_staging_clear.left {
                push(Spec {
                    action: Action::ClearAllCollections,
                    label: i18n::tr(state, "action.clear_all"),
                    bounds: layout.nav_staging_clear,
                    clip: full_clip,
                    style: Style::Ghost,
                    align: Alignment::Center,
                    enabled: !active,
                    focused: view.focused == Action::ClearAllCollections,
                    subtle_text: true,
                    ..Default::default()
                });
            }

            if layout.nav_copy.right > layout.nav_copy.left {
                push(Spec {
                    action: Action::CopyBundle,
                    label: if view.copied_bundle {
                        i18n::tr(state, "action.copied")
                    } else {
                        i18n::tr(state, "action.copy_bundle_short")
                    },
                    bounds: layout.nav_copy,
                    clip: full_clip,
                    style: Style::TitleUpdate,
                    align: Alignment::Center,
                    enabled: !active,
                    focused: view.focused == Action::CopyBundle,
                    ..Default::default()
                });
            }

            if layout.nav_save.right > layout.nav_save.left {
                push(Spec {
                    action: Action::SaveBundle,
                    label: i18n::tr(state, "action.save"),
                    bounds: layout.nav_save,
                    clip: full_clip,
                    style: Style::Secondary,
                    align: Alignment::Center,
                    enabled: !active,
                    focused: view.focused == Action::SaveBundle,
                    ..Default::default()
                });
            }

            push(Spec {
                action: Action::Website,
                label: i18n::tr(state, "action.website"),
                bounds: layout.nav_website,
                clip: full_clip,
                style: Style::Ghost,
                glyph: Glyph::External,
                align: Alignment::Leading,
                enabled: true,
                focused: view.focused == Action::Website,
                subtle_text: true,
                ..Default::default()
            });

            push(Spec {
                action: Action::Repository,
                label: i18n::tr(state, "action.github"),
                bounds: layout.nav_github,
                clip: full_clip,
                style: Style::Ghost,
                glyph: Glyph::External,
                align: Alignment::Leading,
                enabled: true,
                focused: view.focused == Action::Repository,
                subtle_text: true,
                ..Default::default()
            });

            // Right workspace island interactive controls.
            match view.phase {
                Phase::Ready | Phase::Stopped => {
                    push(Spec {
                        action: Action::Primary,
                        label: i18n::tr(state, "action.start"),
                        bounds: layout.primary,
                        clip: full_clip,
                        style: Style::Primary,
                        align: Alignment::Center,
                        enabled: !view.app_updating,
                        focused: view.focused == Action::Primary,
                        ..Default::default()
                    });
                }
                Phase::Running | Phase::Stopping => {
                    let label = if view.phase == Phase::Stopping {
                        i18n::tr(state, "action.stopping")
                    } else {
                        i18n::tr(state, "action.stop")
                    };
                    push(Spec {
                        action: Action::Primary,
                        label,
                        bounds: layout.primary,
                        clip: full_clip,
                        style: Style::Secondary,
                        align: Alignment::Center,
                        enabled: view.phase != Phase::Stopping,
                        focused: view.focused == Action::Primary,
                        ..Default::default()
                    });
                }
                Phase::Completed if view.has_success => {
                    if layout.details.right > layout.details.left {
                        push(Spec {
                            action: Action::Details,
                            label: i18n::tr(state, "action.details"),
                            bounds: layout.details,
                            clip: full_clip,
                            style: Style::Ghost,
                            glyph: Glyph::Chevron,
                            align: Alignment::Center,
                            enabled: true,
                            focused: view.focused == Action::Details,
                            subtle_text: true,
                            ..Default::default()
                        });
                    }

                    push(Spec {
                        action: Action::ClearMode,
                        label: i18n::tr(state, "action.clear_mode"),
                        bounds: layout.clear_mode,
                        clip: full_clip,
                        style: Style::Ghost,
                        align: Alignment::Center,
                        enabled: true,
                        focused: view.focused == Action::ClearMode,
                        subtle_text: true,
                        ..Default::default()
                    });

                    if !view.warning.is_empty() {
                        if view.diagnostic {
                            push(Spec {
                                action: Action::Diagnostic,
                                label: i18n::tr(state, "action.diagnostics_short"),
                                bounds: layout.warning_diag,
                                clip: full_clip,
                                style: Style::WarningLink,
                                align: Alignment::Center,
                                enabled: true,
                                focused: view.focused == Action::Diagnostic,
                                ..Default::default()
                            });
                        }
                        push(Spec {
                            action: Action::ReportIssue,
                            label: i18n::tr(state, "action.report_issue"),
                            bounds: layout.warning_feedback,
                            clip: full_clip,
                            style: Style::WarningLink,
                            glyph: Glyph::External,
                            align: Alignment::Center,
                            enabled: true,
                            focused: view.focused == Action::ReportIssue,
                            ..Default::default()
                        });
                    }

                    push(Spec {
                        action: Action::SaveBundle,
                        label: i18n::tr(state, "action.save_json"),
                        bounds: layout.save,
                        clip: full_clip,
                        style: Style::Ghost,
                        align: Alignment::Center,
                        enabled: true,
                        focused: view.focused == Action::SaveBundle,
                        subtle_text: true,
                        ..Default::default()
                    });

                    push(Spec {
                        action: Action::Secondary,
                        label: i18n::tr(state, "action.rescan"),
                        bounds: layout.secondary,
                        clip: full_clip,
                        style: Style::Ghost,
                        align: Alignment::Center,
                        enabled: !view.app_updating,
                        focused: view.focused == Action::Secondary,
                        subtle_text: true,
                        ..Default::default()
                    });

                    push(Spec {
                        action: Action::CopyBundle,
                        label: if view.copied_bundle {
                            i18n::tr(state, "action.copied")
                        } else {
                            i18n::tr_with(
                                state,
                                "action.copy_bundle",
                                vec![arg(view.ready_collection_count.max(1))],
                            )
                        },
                        bounds: layout.primary,
                        clip: full_clip,
                        style: Style::Primary,
                        align: Alignment::Center,
                        enabled: true,
                        focused: view.focused == Action::CopyBundle,
                        ..Default::default()
                    });
                }
                _ => {
                    if view.diagnostic {
                        push(Spec {
                            action: Action::Diagnostic,
                            label: i18n::tr(state, "action.open_logs"),
                            bounds: layout.diagnostic,
                            clip: full_clip,
                            style: Style::Ghost,
                            align: Alignment::Center,
                            enabled: true,
                            focused: view.focused == Action::Diagnostic,
                            subtle_text: true,
                            ..Default::default()
                        });
                    }
                    push(Spec {
                        action: Action::ReportIssue,
                        label: i18n::tr(state, "action.report_issue"),
                        bounds: layout.report_issue,
                        clip: full_clip,
                        style: Style::Ghost,
                        glyph: Glyph::External,
                        align: Alignment::Center,
                        enabled: true,
                        focused: view.focused == Action::ReportIssue,
                        subtle_text: true,
                        ..Default::default()
                    });
                    push(Spec {
                        action: Action::Primary,
                        label: i18n::tr(state, "action.rescan"),
                        bounds: layout.primary,
                        clip: full_clip,
                        style: Style::Primary,
                        align: Alignment::Center,
                        enabled: !view.app_updating,
                        focused: view.focused == Action::Primary,
                        ..Default::default()
                    });
                }
            }
        }
        Page::Details => {}
        Page::Settings => {
            push(Spec {
                action: Action::CheckAppUpdate,
                label: layout::settings_version_label(state, view),
                bounds: layout.settings_version_btn,
                clip: full_clip,
                style: Style::Ghost,
                align: Alignment::Center,
                enabled: !active && !view.app_updating && !view.app_update_checking,
                focused: view.focused == Action::CheckAppUpdate,
                subtle_text: true,
                ..Default::default()
            });

            let themes = [
                (ThemeChoice::System, "settings.theme_system"),
                (ThemeChoice::Light, "settings.theme_light"),
                (ThemeChoice::Dark, "settings.theme_dark"),
            ];
            for (idx, (choice, key)) in themes.into_iter().enumerate() {
                push(Spec {
                    action: Action::SetTheme(choice),
                    label: i18n::tr(state, key),
                    bounds: layout.theme_buttons[idx],
                    clip: full_clip,
                    style: Style::SegmentItem,
                    align: Alignment::Center,
                    enabled: true,
                    selected: view.theme == choice.as_str(),
                    focused: view.focused == Action::SetTheme(choice),
                    ..Default::default()
                });
            }

            push(Spec {
                action: Action::Language,
                label: view.language_label.clone(),
                bounds: layout.language_btn,
                clip: full_clip,
                style: Style::Secondary,
                align: Alignment::Center,
                enabled: true,
                focused: view.focused == Action::Language,
                ..Default::default()
            });

            push(Spec {
                action: Action::StopKey,
                label: view.stop_key_value.clone(),
                bounds: layout.stop_key_btn,
                clip: full_clip,
                style: Style::Secondary,
                align: Alignment::Center,
                enabled: !active,
                selected: view.recording_stop_key,
                accent_text: view.recording_stop_key,
                danger_text: !view.recording_stop_key && !view.hotkey_available,
                focused: view.focused == Action::StopKey,
                ..Default::default()
            });

            push(Spec {
                action: Action::DebugDiagnostics,
                accessory: Accessory::Switch(view.debug_diagnostics),
                bounds: layout.diag_switch,
                clip: full_clip,
                style: Style::Ghost,
                align: Alignment::Center,
                enabled: true,
                focused: view.focused == Action::DebugDiagnostics,
                ..Default::default()
            });

            push(Spec {
                action: Action::RefreshCatalog,
                label: view.catalog_action_label.clone(),
                bounds: layout.catalog_btn,
                clip: full_clip,
                style: Style::Secondary,
                align: Alignment::Center,
                enabled: !active && !view.catalog_checking && !view.app_updating,
                selected: view.catalog_checking,
                focused: view.focused == Action::RefreshCatalog,
                ..Default::default()
            });
        }
    }

    specs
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
        if window.redraw {
            let scroll_y = window.scroll_y;
            let view = window.view.clone();
            let layout = window.layout;
            let pixel_w = window.width;
            let pixel_h = window.height;
            let dpi = window.dpi;
            let mut canvas = colors.canvas;
            // Keep the backdrop attached so activation doesn't switch both composition targets.
            if window.active && window.acrylic.visible {
                canvas.a = if colors.dark { 0.88 } else { 0.90 };
            }

            composition::draw(
                state,
                &mut window.composition.content,
                pixel_w,
                pixel_h,
                dpi,
                |target, origin| {
                    unsafe { target.Clear(Some(&canvas)) };

                    let px = 96.0 / dpi as f32;

                    // Custom 40px titlebar brand.
                    drawing::app_icon(target, layout.brand_icon);
                    drawing::text_single_line(
                        state,
                        target,
                        &i18n::tr(state, "app.name"),
                        layout.brand_title,
                        12.0,
                        colors.muted,
                        Alignment::Leading,
                        DEFAULT_FONT,
                    );

                    match view.page {
                        Page::Main => {
                            draw_island(target, layout.nav_island, &colors, px);
                            draw_island(target, layout.work_island, &colors, px);

                            if layout.nav_staging_card.right > layout.nav_staging_card.left {
                                drawing::fill(
                                    target,
                                    layout.nav_staging_card,
                                    colors.sub,
                                    radius::CONTAINER,
                                );
                                let ready_text = i18n::tr_with(
                                    state,
                                    "bundle.ready_count",
                                    vec![arg(view.ready_collection_count)],
                                );
                                drawing::text_tabular(
                                    state,
                                    target,
                                    &ready_text,
                                    layout.nav_staging_label,
                                    11.5,
                                    colors.muted,
                                    Alignment::Leading,
                                    Weight::Normal,
                                );
                            }

                            match view.phase {
                                Phase::Ready | Phase::Stopped => {
                                    draw_prompt_title(
                                        state,
                                        target,
                                        layout.eyebrow,
                                        "scan.open_in_game",
                                        &colors,
                                    );
                                    drawing::fill(
                                        target,
                                        layout.content_box,
                                        colors.sub,
                                        radius::CONTAINER,
                                    );
                                    let path_key = match view.mode {
                                        ScanMode::Compendium => "scan.path.compendium",
                                        ScanMode::Sketches => "scan.path.sketches",
                                        ScanMode::Rejuvenate => "scan.path.rejuvenate",
                                        ScanMode::Courses => "scan.path.courses",
                                        ScanMode::Readables => "scan.path.readables",
                                        ScanMode::Records => "scan.path.records",
                                    };
                                    draw_wrapped_centered(
                                        state,
                                        target,
                                        rect_f(
                                            layout.content_box.left + PROMPT_INSET_X,
                                            layout.content_box.top + 8.0,
                                            layout.content_box.right - PROMPT_INSET_X,
                                            layout.content_box.bottom - 8.0,
                                        ),
                                        &i18n::tr(state, path_key),
                                        15.0,
                                        colors.text,
                                    );

                                    if layout.mode_tip.right > layout.mode_tip.left
                                        && view.mode == ScanMode::Courses
                                    {
                                        let tip = i18n::tr(state, "scan.hint.courses");
                                        draw_wrapped_centered(
                                            state,
                                            target,
                                            rect_f(
                                                layout.mode_tip.left + 2.0,
                                                layout.mode_tip.top,
                                                layout.mode_tip.right - 2.0,
                                                layout.mode_tip.bottom,
                                            ),
                                            &tip,
                                            13.5,
                                            colors.muted,
                                        );
                                    }

                                    let (hint_text, hint_color) = if !view.game_running {
                                        (i18n::tr(state, "scan.start_game"), colors.muted)
                                    } else if !view.hotkey_available {
                                        (
                                            i18n::tr_with(
                                                state,
                                                "scan.hotkey_unavailable",
                                                vec![arg(&view.stop_key_label)],
                                            ),
                                            colors.warn_fg,
                                        )
                                    } else {
                                        (
                                            i18n::tr_with(
                                                state,
                                                "scan.stop_hint",
                                                vec![arg(&view.stop_key_label)],
                                            ),
                                            colors.subtle,
                                        )
                                    };
                                    drawing::text_single_line(
                                        state,
                                        target,
                                        &hint_text,
                                        layout.action_hint,
                                        12.0,
                                        hint_color,
                                        Alignment::Leading,
                                        DEFAULT_FONT,
                                    );
                                }
                                Phase::Running | Phase::Stopping => {
                                    let heading = if view.phase == Phase::Stopping {
                                        i18n::tr(state, "scan.stage.finishing")
                                    } else if view.category.is_empty() {
                                        stage_label(state, view.stage)
                                    } else {
                                        i18n::tr_with(
                                            state,
                                            "scan.running_category",
                                            vec![arg(&view.category)],
                                        )
                                    };
                                    drawing::text_single_line_semibold(
                                        state,
                                        target,
                                        &heading,
                                        layout.header_left,
                                        14.0,
                                        colors.text,
                                        Alignment::Leading,
                                        DEFAULT_FONT,
                                    );
                                    if view.planned_categories > 0 {
                                        let ratio = format!(
                                            "{} / {}",
                                            view.completed_categories.min(view.planned_categories),
                                            view.planned_categories
                                        );
                                        drawing::text_tabular(
                                            state,
                                            target,
                                            &ratio,
                                            layout.header_right,
                                            12.5,
                                            colors.muted,
                                            Alignment::Trailing,
                                            Weight::Normal,
                                        );
                                    }

                                    let box_r = layout.content_box;
                                    drawing::fill(target, box_r, colors.sub, radius::CONTAINER);
                                    let count_text = i18n::tr_with(
                                        state,
                                        "scan.item_unit",
                                        vec![arg(format_count(view.category_count))],
                                    );
                                    drawing::text_tabular(
                                        state,
                                        target,
                                        &count_text,
                                        rect_f(
                                            box_r.left + 16.0,
                                            box_r.top + 14.0,
                                            box_r.right - 96.0,
                                            box_r.top + 44.0,
                                        ),
                                        20.0,
                                        colors.text,
                                        Alignment::Leading,
                                        Weight::SemiBold,
                                    );
                                    let elapsed_text = format_elapsed(state, view.elapsed);
                                    drawing::text_tabular(
                                        state,
                                        target,
                                        &elapsed_text,
                                        rect_f(
                                            box_r.right - 96.0,
                                            box_r.top + 16.0,
                                            box_r.right - 16.0,
                                            box_r.top + 42.0,
                                        ),
                                        12.5,
                                        colors.muted,
                                        Alignment::Trailing,
                                        Weight::Normal,
                                    );

                                    let track = rect_f(
                                        box_r.left + 16.0,
                                        box_r.bottom - 20.0,
                                        box_r.right - 16.0,
                                        box_r.bottom - 16.0,
                                    );
                                    let track_radius = (track.bottom - track.top) * 0.5;
                                    drawing::fill(target, track, colors.tab_active, track_radius);
                                    let frac = if view.planned_categories > 0 {
                                        (view.completed_categories as f32
                                            / view.planned_categories as f32)
                                            .clamp(0.04, 1.0)
                                    } else {
                                        0.12
                                    };
                                    let fill_w = ((track.right - track.left) * frac).max(8.0);
                                    drawing::fill(
                                        target,
                                        rect_f(
                                            track.left,
                                            track.top,
                                            track.left + fill_w,
                                            track.bottom,
                                        ),
                                        colors.accent,
                                        track_radius,
                                    );

                                    let stop_hint = if view.hotkey_available {
                                        i18n::tr_with(
                                            state,
                                            "scan.overlay_stop",
                                            vec![arg(&view.stop_key_label)],
                                        )
                                    } else {
                                        i18n::tr(state, "scan.overlay_switch_stop")
                                    };
                                    drawing::text_single_line(
                                        state,
                                        target,
                                        &stop_hint,
                                        layout.action_hint,
                                        12.0,
                                        colors.subtle,
                                        Alignment::Leading,
                                        DEFAULT_FONT,
                                    );
                                }
                                Phase::Completed if view.has_success => {
                                    let elapsed_text = format_elapsed(
                                        state,
                                        view.completed_seconds.round() as i64,
                                    );
                                    let header_total = if view.total > 0 {
                                        view.total
                                    } else {
                                        view.owned
                                    };
                                    let top_meta = i18n::tr_with(
                                        state,
                                        "summary.total_elapsed",
                                        vec![arg(format_count(header_total)), arg(elapsed_text)],
                                    );
                                    drawing::text_tabular(
                                        state,
                                        target,
                                        &top_meta,
                                        layout.header_left,
                                        12.5,
                                        colors.muted,
                                        Alignment::Leading,
                                        Weight::Normal,
                                    );

                                    let (
                                        first_label,
                                        first_val,
                                        second_label,
                                        second_val,
                                        second_muted,
                                    ) = match view.result_mode {
                                        ScanMode::Rejuvenate => (
                                            i18n::tr(state, "summary.glowed_up"),
                                            format_count(view.owned),
                                            i18n::tr(state, "summary.not_glowed_up"),
                                            format_count((view.total - view.owned).max(0)),
                                            true,
                                        ),
                                        ScanMode::Courses if view.total > 0 => (
                                            i18n::tr(state, "summary.completed"),
                                            format_count(view.owned),
                                            i18n::tr(state, "summary.uncompleted"),
                                            format_count((view.total - view.owned).max(0)),
                                            true,
                                        ),
                                        ScanMode::Courses => (
                                            i18n::tr(state, "summary.courses_recorded"),
                                            format_count(view.owned),
                                            i18n::tr(state, "summary.stages_completed"),
                                            format_count(view.courses_stages),
                                            false,
                                        ),
                                        _ => (
                                            i18n::tr(state, "summary.owned"),
                                            format_count(view.owned),
                                            i18n::tr(state, "summary.unowned"),
                                            format_count((view.total - view.owned).max(0)),
                                            true,
                                        ),
                                    };
                                    draw_metric_card(
                                        state,
                                        target,
                                        layout.metric_left,
                                        &first_label,
                                        &first_val,
                                        false,
                                        &colors,
                                    );
                                    draw_metric_card(
                                        state,
                                        target,
                                        layout.metric_right,
                                        &second_label,
                                        &second_val,
                                        second_muted,
                                        &colors,
                                    );

                                    if layout.summary_card.right > layout.summary_card.left {
                                        let card = layout.summary_card;
                                        drawing::fill(target, card, colors.sub, radius::CONTAINER);
                                        let hint_key = if view.ready_collection_count
                                            >= ScanMode::COUNT
                                        {
                                            "bundle.staging_complete"
                                        } else {
                                            "bundle.staging_hint"
                                        };
                                        let hint = i18n::tr(state, hint_key);
                                        drawing::text_single_line(
                                            state,
                                            target,
                                            &hint,
                                            rect_f(
                                                card.left + 14.0,
                                                card.top,
                                                card.right - 14.0,
                                                card.bottom,
                                            ),
                                            12.0,
                                            colors.muted,
                                            Alignment::Leading,
                                            DEFAULT_FONT,
                                        );
                                    }

                                    if !view.warning.is_empty() {
                                        drawing::fill(
                                            target,
                                            layout.warning_strip,
                                            colors.warn_bg,
                                            radius::CONTAINER,
                                        );
                                        let rect = layout.warning_text;
                                        if let Some((text, _)) = drawing::wrapped_text_layout(
                                            state,
                                            &view.warning,
                                            rect.right - rect.left,
                                            WARNING_FONT_SIZE,
                                        ) && let Ok(brush) = unsafe {
                                            target.CreateSolidColorBrush(&colors.warn_fg, None)
                                        } {
                                            unsafe {
                                                target.DrawTextLayout(
                                                    point_f(rect.left, rect.top),
                                                    &text,
                                                    &brush,
                                                    D2D1_DRAW_TEXT_OPTIONS_NONE,
                                                );
                                            }
                                        }
                                    }
                                }
                                _ => {
                                    draw_prompt_title(
                                        state,
                                        target,
                                        layout.eyebrow,
                                        "scan.failed",
                                        &colors,
                                    );
                                    draw_failure_card(
                                        state,
                                        target,
                                        layout.content_box,
                                        &view.message,
                                        &colors,
                                    );
                                }
                            }
                        }
                        Page::Details => {
                            draw_island(target, layout.full_island, &colors, px);

                            let pct = if view.total > 0 {
                                ((view.owned as f64 / view.total as f64) * 100.0).round() as i32
                            } else {
                                0
                            };
                            let meta = format!(
                                "{} / {} ・ {}%",
                                format_count(view.owned),
                                format_count(view.total),
                                pct
                            );
                            drawing::text_tabular(
                                state,
                                target,
                                &meta,
                                layout.subpage_meta,
                                12.0,
                                colors.muted,
                                Alignment::Trailing,
                                Weight::Normal,
                            );

                            let vp = layout.scroll_viewport;
                            let scrolled =
                                Matrix3x2::translation(origin.m31, origin.m32 - scroll_y);
                            unsafe {
                                target.PushAxisAlignedClip(&vp, D2D1_ANTIALIAS_MODE_ALIASED);
                                target.SetTransform(&scrolled);
                            }

                            if let Some(last) = state.result.borrow().get(view.mode) {
                                let col_gap = 8.0;
                                let row_gap = 8.0;
                                let cell_h = 46.0;
                                let total_w = (layout.details_grid_right - vp.left).max(120.0);
                                let col_w = ((total_w - col_gap) * 0.5).floor();

                                for (idx, summary) in last.summaries.iter().enumerate() {
                                    let row = idx / 2;
                                    let col = idx % 2;
                                    let x = vp.left + col as f32 * (col_w + col_gap);
                                    let y = vp.top + row as f32 * (cell_h + row_gap);
                                    let cell = rect_f(x, y, x + col_w, y + cell_h);

                                    drawing::fill(target, cell, colors.sub, radius::CONTROL);
                                    let cat_label = super::category_label(state, &summary.id);
                                    drawing::text_single_line(
                                        state,
                                        target,
                                        &cat_label,
                                        rect_f(
                                            cell.left + 12.0,
                                            cell.top + 8.0,
                                            cell.right - 74.0,
                                            cell.top + 26.0,
                                        ),
                                        12.5,
                                        colors.text,
                                        Alignment::Leading,
                                        DEFAULT_FONT,
                                    );
                                    let counts = format!("{}/{}", summary.owned, summary.count);
                                    drawing::text_tabular(
                                        state,
                                        target,
                                        &counts,
                                        rect_f(
                                            cell.right - 72.0,
                                            cell.top + 8.0,
                                            cell.right - 12.0,
                                            cell.top + 26.0,
                                        ),
                                        11.5,
                                        colors.muted,
                                        Alignment::Trailing,
                                        Weight::Normal,
                                    );

                                    let bar = rect_f(
                                        cell.left + 12.0,
                                        cell.bottom - 11.0,
                                        cell.right - 12.0,
                                        cell.bottom - 8.0,
                                    );
                                    let bar_radius = (bar.bottom - bar.top) * 0.5;
                                    drawing::fill(target, bar, colors.tab_active, bar_radius);
                                    if summary.count > 0 && summary.owned > 0 {
                                        let frac = (summary.owned as f32 / summary.count as f32)
                                            .clamp(0.0, 1.0);
                                        let fw = ((bar.right - bar.left) * frac).max(3.0);
                                        drawing::fill(
                                            target,
                                            rect_f(bar.left, bar.top, bar.left + fw, bar.bottom),
                                            colors.accent,
                                            bar_radius,
                                        );
                                    }
                                }
                            }

                            unsafe {
                                target.SetTransform(&origin);
                                target.PopAxisAlignedClip();
                            }

                            let vp = layout.scroll_viewport;
                            let max_scroll = layout.max_scroll();
                            if max_scroll > 0.5 {
                                let vp_h = (vp.bottom - vp.top).max(1.0);
                                let total_h =
                                    (layout.content_height - layout.content_top).max(vp_h);
                                let thumb_h = (vp_h * vp_h / total_h).clamp(24.0, vp_h);
                                let frac = (scroll_y / max_scroll).clamp(0.0, 1.0);
                                let thumb_top = vp.top + frac * (vp_h - thumb_h);
                                let thumb_r = vp.right;
                                let thumb_l = thumb_r - 4.0;
                                drawing::fill(
                                    target,
                                    rect_f(thumb_l, thumb_top, thumb_r, thumb_top + thumb_h),
                                    colors.scrollbar,
                                    (thumb_r - thumb_l) * 0.5,
                                );
                            }
                        }
                        Page::Settings => {
                            draw_island(target, layout.full_island, &colors, px);

                            if !view.app_update_note.is_empty() {
                                let note_color = if view.app_update_note_warn {
                                    colors.warn_fg
                                } else {
                                    colors.muted
                                };
                                drawing::text_single_line(
                                    state,
                                    target,
                                    &view.app_update_note,
                                    layout.settings_version_note,
                                    12.0,
                                    note_color,
                                    Alignment::Trailing,
                                    DEFAULT_FONT,
                                );
                            }

                            let labels = [
                                "settings.theme",
                                "settings.language",
                                "settings.stop_key",
                                "settings.diag_log",
                                "settings.catalog",
                            ];
                            for (row, key) in layout.settings_rows.iter().zip(labels) {
                                drawing::fill(target, *row, colors.sub, radius::CONTROL);
                                drawing::text_single_line(
                                    state,
                                    target,
                                    &i18n::tr(state, key),
                                    rect_f(row.left + 14.0, row.top, row.left + 180.0, row.bottom),
                                    13.0,
                                    colors.text,
                                    Alignment::Leading,
                                    DEFAULT_FONT,
                                );
                            }

                            // Stop key conflict warning inline.
                            if layout.stop_key_warn.right > layout.stop_key_warn.left {
                                drawing::text_single_line(
                                    state,
                                    target,
                                    &i18n::tr_with(
                                        state,
                                        "settings.hotkey_unavailable",
                                        vec![arg(&view.stop_key_label)],
                                    ),
                                    layout.stop_key_warn,
                                    12.0,
                                    colors.danger_fg,
                                    Alignment::Trailing,
                                    DEFAULT_FONT,
                                );
                            }

                            // Catalog version / status inline note.
                            if !view.catalog_status_note.is_empty() {
                                let note_color = if view.exe_update_required.is_some()
                                    || matches!(
                                        view.catalog_status,
                                        CatalogStatus::Missing
                                            | CatalogStatus::Invalid
                                            | CatalogStatus::CatalogTooOld { .. }
                                    ) {
                                    colors.warn_fg
                                } else {
                                    colors.muted
                                };
                                drawing::text_single_line(
                                    state,
                                    target,
                                    &view.catalog_status_note,
                                    layout.catalog_note,
                                    12.0,
                                    note_color,
                                    Alignment::Trailing,
                                    DEFAULT_FONT,
                                );
                            }
                        }
                    }

                    if !view.notice.is_empty() {
                        drawing::fill(target, layout.notice, colors.tab_active, radius::CONTAINER);
                        drawing::text_single_line(
                            state,
                            target,
                            &view.notice,
                            rect_f(
                                layout.notice.left + 12.0,
                                layout.notice.top,
                                layout.notice.right - 12.0,
                                layout.notice.bottom,
                            ),
                            12.0,
                            colors.text,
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
