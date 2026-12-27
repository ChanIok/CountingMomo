use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;

use crate::core::i18n::{self, Language};
use crate::core::{AppState, arg};
use crate::features::scan::{Phase, ScanMode};
use crate::ui::button::{self, Style};
use crate::ui::drawing::{self, rect_f};
use crate::ui::main_window::Page;

pub const WINDOW_WIDTH: f32 = 520.0;
pub const WINDOW_HEIGHT: f32 = 456.0;
pub const TITLEBAR_HEIGHT: f32 = 40.0;

const OUTER_PAD: f32 = 6.0;
const ISLAND_TOP: f32 = 42.0;
const ISLAND_GAP: f32 = 4.0;
const NAV_WIDTH: f32 = 148.0;
/// 岛内内容距岛边的统一内边距，所有页面共用，保证左右边缘对齐。
const CONTENT_INSET: f32 = 16.0;
const WARNING_INSET: f32 = 12.0;
pub(super) const METRIC_CARD_HEIGHT: f32 = 100.0;
pub(super) const WARNING_FONT_SIZE: f32 = 12.0;

#[derive(Debug, Clone, Copy, Default)]
pub struct Layout {
    pub titlebar_height: f32,
    pub brand_icon: D2D_RECT_F,
    pub brand_title: D2D_RECT_F,
    pub title_update: D2D_RECT_F,
    pub title_pin: D2D_RECT_F,
    pub title_settings: D2D_RECT_F,
    pub title_minimize: D2D_RECT_F,
    pub title_close: D2D_RECT_F,

    pub nav_island: D2D_RECT_F,
    pub work_island: D2D_RECT_F,
    pub full_island: D2D_RECT_F,

    pub mode_buttons: [D2D_RECT_F; ScanMode::COUNT],
    pub nav_staging_card: D2D_RECT_F,
    pub nav_staging_label: D2D_RECT_F,
    pub nav_staging_clear: D2D_RECT_F,
    pub nav_copy: D2D_RECT_F,
    pub nav_save: D2D_RECT_F,
    pub nav_website: D2D_RECT_F,
    pub nav_github: D2D_RECT_F,

    pub eyebrow: D2D_RECT_F,
    pub header_left: D2D_RECT_F,
    pub header_right: D2D_RECT_F,
    pub content_box: D2D_RECT_F,
    pub mode_tip: D2D_RECT_F,
    pub metric_left: D2D_RECT_F,
    pub metric_right: D2D_RECT_F,
    pub staging_hint: D2D_RECT_F,
    pub warning_strip: D2D_RECT_F,
    pub warning_text: D2D_RECT_F,
    pub warning_diag: D2D_RECT_F,
    pub warning_feedback: D2D_RECT_F,

    pub action_hint: D2D_RECT_F,
    pub primary: D2D_RECT_F,
    pub secondary: D2D_RECT_F,
    pub save: D2D_RECT_F,
    pub clear_mode: D2D_RECT_F,
    pub details: D2D_RECT_F,
    pub diagnostic: D2D_RECT_F,
    pub report_issue: D2D_RECT_F,
    pub notice: D2D_RECT_F,

    pub back: D2D_RECT_F,
    pub subpage_meta: D2D_RECT_F,

    pub settings_version_note: D2D_RECT_F,
    pub settings_version_btn: D2D_RECT_F,

    pub settings_rows: [D2D_RECT_F; 5],
    pub theme_buttons: [D2D_RECT_F; 3],
    pub language_btn: D2D_RECT_F,
    pub stop_key_btn: D2D_RECT_F,
    pub stop_key_warn: D2D_RECT_F,
    pub diag_switch: D2D_RECT_F,
    pub catalog_note: D2D_RECT_F,
    pub catalog_btn: D2D_RECT_F,

    pub scroll_viewport: D2D_RECT_F,
    pub content_top: f32,
    pub content_height: f32,
    pub details_grid_right: f32,
}

impl Layout {
    pub fn max_scroll(&self) -> f32 {
        (self.content_height - self.scroll_viewport.bottom).max(0.0)
    }

    pub fn is_titlebar_button(&self, x: f32, y: f32) -> bool {
        let hit = |r: D2D_RECT_F| {
            r.right > r.left
                && r.bottom > r.top
                && x >= r.left
                && x < r.right
                && y >= r.top
                && y < r.bottom
        };
        hit(self.title_update)
            || hit(self.title_pin)
            || hit(self.title_settings)
            || hit(self.title_minimize)
            || hit(self.title_close)
    }
}

pub(super) fn title_update_label(state: &AppState, view: &crate::ui::main_window::View) -> String {
    if view.app_updating {
        format!("{}%", view.app_update_percent)
    } else {
        i18n::tr(state, "action.update")
    }
}

pub(super) fn settings_version_label(
    state: &AppState,
    view: &crate::ui::main_window::View,
) -> String {
    if view.app_update_checking {
        i18n::tr(state, "app_update.checking")
    } else {
        format!("v{}", env!("COUNTING_MOMO_VERSION"))
    }
}

fn show_title_update(view: &crate::ui::main_window::View) -> bool {
    view.app_update_available.is_some() || view.app_updating
}

fn measure_titlebar(
    state: &AppState,
    layout: &mut Layout,
    view: &crate::ui::main_window::View,
    width: f32,
    chinese: bool,
) {
    layout.titlebar_height = TITLEBAR_HEIGHT;
    layout.brand_icon = rect_f(14.0, 12.0, 30.0, 28.0);

    let close_r = width - 6.0;
    let close_l = close_r - 34.0;
    layout.title_close = rect_f(close_l, 6.0, close_r, 34.0);

    let min_r = close_l - 2.0;
    let min_l = min_r - 34.0;
    layout.title_minimize = rect_f(min_l, 6.0, min_r, 34.0);

    let set_r = min_l - 6.0;
    let set_l = set_r - 28.0;
    layout.title_settings = rect_f(set_l, 6.0, set_r, 34.0);

    let pin_r = set_l - 2.0;
    let pin_l = pin_r - 28.0;
    layout.title_pin = rect_f(pin_l, 6.0, pin_r, 34.0);
    let mut left_edge = pin_l;

    if show_title_update(view) {
        let min_w: f32 = if chinese { 48.0 } else { 58.0 };
        let pct_w = button::text_button_width(state, "100%", Style::TitleUpdate).ceil();
        let upd_w = min_w.max(pct_w);
        let upd_r = left_edge - 8.0;
        let upd_l = upd_r - upd_w;
        layout.title_update = rect_f(upd_l, 8.0, upd_r, 32.0);
        left_edge = upd_l;
    }

    layout.brand_title = rect_f(42.0, 0.0, (left_edge - 10.0).max(120.0), TITLEBAR_HEIGHT);
}

fn place_warning(
    layout: &mut Layout,
    cards: D2D_RECT_F,
    text_height: f32,
    feedback_w: f32,
    logs_w: Option<f32>,
    has_notice: bool,
) -> f32 {
    const BLOCK_PAD: f32 = 10.0;
    const ROW_GAP: f32 = 2.0;
    const ACTION_H: f32 = 24.0;
    let warning_h = text_height + ROW_GAP + ACTION_H + 2.0 * BLOCK_PAD;
    let mut card_b = cards.bottom;
    let mut warn_t = card_b + 12.0;

    if has_notice && warn_t + warning_h + 4.0 > layout.notice.top {
        // Fit the transient notice between the warning and footer without covering either.
        layout.notice.bottom = layout.primary.top - 4.0;
        layout.notice.top = layout.notice.bottom - 20.0;
        warn_t = warn_t.min(layout.notice.top - 4.0 - warning_h);
        card_b = card_b.min(warn_t - 4.0);
    }

    let text_top = warn_t + BLOCK_PAD;
    let text_bottom = text_top + text_height;
    let action_top = text_bottom + ROW_GAP;
    let action_bottom = action_top + ACTION_H;
    let content_r = cards.right - WARNING_INSET;
    layout.warning_strip = rect_f(cards.left, warn_t, cards.right, warn_t + warning_h);
    layout.warning_text = rect_f(cards.left + WARNING_INSET, text_top, content_r, text_bottom);
    let feedback_l = content_r - feedback_w;
    layout.warning_feedback = rect_f(feedback_l, action_top, content_r, action_bottom);
    if let Some(logs_w) = logs_w {
        let logs_r = feedback_l - 4.0;
        layout.warning_diag = rect_f(logs_r - logs_w, action_top, logs_r, action_bottom);
    }
    card_b
}

fn measure_main(
    state: &AppState,
    layout: &mut Layout,
    view: &crate::ui::main_window::View,
    width: f32,
    height: f32,
    chinese: bool,
) {
    let bottom = (height - OUTER_PAD).max(ISLAND_TOP + 200.0);
    let nav_l = OUTER_PAD;
    let nav_r = nav_l + NAV_WIDTH;
    layout.nav_island = rect_f(nav_l, ISLAND_TOP, nav_r, bottom);

    let nav_inner_l = nav_l + 8.0;
    let nav_inner_r = nav_r - 8.0;
    let mut y = ISLAND_TOP + 8.0;
    for slot in &mut layout.mode_buttons {
        *slot = rect_f(nav_inner_l, y, nav_inner_r, y + 30.0);
        y += 33.0;
    }

    layout.nav_github = rect_f(nav_inner_l, bottom - 8.0 - 26.0, nav_inner_r, bottom - 8.0);
    layout.nav_website = rect_f(
        nav_inner_l,
        layout.nav_github.top - 2.0 - 26.0,
        nav_inner_r,
        layout.nav_github.top - 2.0,
    );

    if view.ready_collection_count > 0 {
        let workspace_shows_bundle_export = view.phase == Phase::Completed && view.has_success;
        let card_b = layout.nav_website.top - 8.0;
        if workspace_shows_bundle_export {
            let card_t = card_b - 36.0;
            layout.nav_staging_card = rect_f(nav_inner_l, card_t, nav_inner_r, card_b);
            let clear_w = 44.0;
            layout.nav_staging_clear = rect_f(
                nav_inner_r - 4.0 - clear_w,
                card_t + 6.0,
                nav_inner_r - 4.0,
                card_b - 6.0,
            );
            layout.nav_staging_label = rect_f(
                nav_inner_l + 8.0,
                card_t + 6.0,
                layout.nav_staging_clear.left - 4.0,
                card_b - 6.0,
            );
        } else {
            let card_t = card_b - 68.0;
            layout.nav_staging_card = rect_f(nav_inner_l, card_t, nav_inner_r, card_b);
            let clear_w = 44.0;
            layout.nav_staging_clear = rect_f(
                nav_inner_r - 4.0 - clear_w,
                card_t + 5.0,
                nav_inner_r - 4.0,
                card_t + 27.0,
            );
            layout.nav_staging_label = rect_f(
                nav_inner_l + 8.0,
                card_t + 6.0,
                layout.nav_staging_clear.left - 4.0,
                card_t + 26.0,
            );
            let btn_t = card_t + 32.0;
            let btn_b = card_b - 8.0;
            let btn_l = nav_inner_l + 6.0;
            let btn_r = nav_inner_r - 6.0;
            let save_w = 48.0;
            layout.nav_save = rect_f(btn_r - save_w, btn_t, btn_r, btn_b);
            layout.nav_copy = rect_f(btn_l, btn_t, layout.nav_save.left - 4.0, btn_b);
        }
    }

    let work_l = nav_r + ISLAND_GAP;
    let work_r = (width - OUTER_PAD).max(work_l + 240.0);
    layout.work_island = rect_f(work_l, ISLAND_TOP, work_r, bottom);

    let inner_l = work_l + CONTENT_INSET;
    let inner_r = work_r - CONTENT_INSET;
    let inner_t = ISLAND_TOP + 18.0;
    let inner_b = bottom - 18.0;

    let action_h = 34.0;
    let action_t = inner_b - action_h;
    let default_primary_w = if chinese { 104.0 } else { 116.0 };
    layout.primary = rect_f(inner_r - default_primary_w, action_t, inner_r, inner_b);
    layout.action_hint = rect_f(inner_l, action_t, layout.primary.left - 12.0, inner_b);

    layout.notice = rect_f(inner_l, action_t - 40.0, inner_r, action_t - 8.0);

    let prompt_title = rect_f(inner_l, inner_t, inner_r, inner_t + 20.0);
    let prompt_top = prompt_title.bottom + 8.0;
    let prompt_box = rect_f(inner_l, prompt_top, inner_r, prompt_top + 64.0);

    match view.phase {
        Phase::Ready | Phase::Stopped => {
            layout.eyebrow = prompt_title;
            layout.content_box = prompt_box;
            if view.mode == ScanMode::Courses {
                layout.mode_tip = rect_f(
                    inner_l,
                    prompt_box.bottom + 12.0,
                    inner_r,
                    prompt_box.bottom + 54.0,
                );
            }
        }
        Phase::Running | Phase::Stopping => {
            layout.header_left = rect_f(inner_l, inner_t, inner_r - 68.0, inner_t + 24.0);
            layout.header_right = rect_f(inner_r - 64.0, inner_t, inner_r, inner_t + 24.0);
            layout.content_box = rect_f(inner_l, inner_t + 32.0, inner_r, inner_t + 114.0);
        }
        Phase::Completed if view.has_success => {
            let show_details = view.summary_count > 0;
            let clear_label = i18n::tr(state, "action.clear_mode");
            let clear_w = button::text_button_width(state, &clear_label, Style::Ghost)
                .ceil()
                .max(48.0);

            let right_edge = if show_details {
                let details_label = i18n::tr(state, "action.details");
                let details_w = button::chevron_button_width(state, &details_label, Style::Ghost)
                    .ceil()
                    .max(48.0);
                layout.details =
                    rect_f(inner_r - details_w, inner_t - 2.0, inner_r, inner_t + 24.0);
                layout.details.left - 2.0
            } else {
                inner_r
            };
            layout.clear_mode = rect_f(
                right_edge - clear_w,
                inner_t - 2.0,
                right_edge,
                inner_t + 24.0,
            );
            layout.header_left = rect_f(
                inner_l,
                inner_t,
                (layout.clear_mode.left - 8.0).max(inner_l),
                inner_t + 22.0,
            );

            let card_t = inner_t + 32.0;
            let mut card_b = card_t + METRIC_CARD_HEIGHT;
            if !view.warning.is_empty() {
                let text_w = inner_r - inner_l - 2.0 * WARNING_INSET;
                let text_h =
                    drawing::wrapped_text_layout(state, &view.warning, text_w, WARNING_FONT_SIZE)
                        .map_or(0.0, |(_, height)| height.ceil());
                let feedback = i18n::tr(state, "action.report_issue");
                let feedback_w = button::external_link_width(state, &feedback, Style::WarningLink);
                let logs_w = view.diagnostic.then_some(if chinese { 40.0 } else { 44.0 });
                card_b = place_warning(
                    layout,
                    rect_f(inner_l, card_t, inner_r, card_b),
                    text_h,
                    feedback_w,
                    logs_w,
                    !view.notice.is_empty(),
                );
            } else if view.ready_collection_count > 0 {
                layout.staging_hint =
                    rect_f(inner_l, card_b + 14.0, inner_r, layout.notice.top - 8.0);
            }

            let gap = 10.0;
            let col_w = ((inner_r - inner_l - gap) * 0.5).floor();
            layout.metric_left = rect_f(inner_l, card_t, inner_l + col_w, card_b);
            layout.metric_right = rect_f(inner_l + col_w + gap, card_t, inner_r, card_b);

            let rescan_label = i18n::tr(state, "action.rescan");
            let rescan_w = button::text_button_width(state, &rescan_label, Style::Ghost)
                .ceil()
                .max(if chinese { 72.0 } else { 64.0 });
            let copied_label = i18n::tr(state, "action.copied");
            let bundle_label = i18n::tr_with(
                state,
                "action.copy_bundle",
                vec![arg(view.ready_collection_count.max(1))],
            );
            let primary_w = button::text_button_width(state, &bundle_label, Style::Primary)
                .max(button::text_button_width(
                    state,
                    &copied_label,
                    Style::Primary,
                ))
                .ceil()
                .max(if chinese { 116.0 } else { 120.0 });
            layout.primary = rect_f(inner_r - primary_w, action_t, inner_r, inner_b);

            let save_label = i18n::tr(state, "action.save_json");
            let save_w = button::text_button_width(state, &save_label, Style::Ghost).ceil();
            layout.save = rect_f(inner_l, action_t, inner_l + save_w, inner_b);
            layout.secondary = rect_f(
                layout.save.right + 4.0,
                action_t,
                layout.save.right + 4.0 + rescan_w,
                inner_b,
            );
        }
        _ => {
            layout.eyebrow = prompt_title;
            layout.content_box = prompt_box;

            let mut x = inner_l;
            if view.diagnostic {
                let diag_w = if chinese { 76.0 } else { 90.0 };
                layout.diagnostic = rect_f(x, action_t, x + diag_w, inner_b);
                x = layout.diagnostic.right + 4.0;
            }
            let feedback = i18n::tr(state, "action.report_issue");
            let feedback_w = button::external_link_width(state, &feedback, Style::Ghost);
            layout.report_issue = rect_f(x, action_t, x + feedback_w, inner_b);
        }
    }
}

fn measure_subpage(layout: &mut Layout, width: f32, height: f32) {
    let bottom = (height - OUTER_PAD).max(ISLAND_TOP + 200.0);
    let island_l = OUTER_PAD;
    let island_r = (width - OUTER_PAD).max(island_l + 320.0);
    layout.full_island = rect_f(island_l, ISLAND_TOP, island_r, bottom);

    let back_l = island_l + CONTENT_INSET;
    let back_t = ISLAND_TOP + 10.0;
    let back_size = 32.0;
    layout.back = rect_f(back_l, back_t, back_l + back_size, back_t + back_size);
    layout.subpage_meta = rect_f(
        layout.back.right + 12.0,
        ISLAND_TOP + 12.0,
        island_r - CONTENT_INSET,
        ISLAND_TOP + 40.0,
    );
}

fn measure_details(layout: &mut Layout, view: &crate::ui::main_window::View) {
    let island_l = layout.full_island.left;
    let island_r = layout.full_island.right;
    let bottom = layout.full_island.bottom;

    let vp_l = island_l + CONTENT_INSET;
    let vp_r = island_r - CONTENT_INSET;
    let vp_b = bottom - 12.0;

    let vp_t = ISLAND_TOP + 50.0;
    layout.scroll_viewport = rect_f(vp_l, vp_t, vp_r, vp_b);
    layout.content_top = vp_t;

    let rows = (view.summary_count.max(0) as usize).div_ceil(2);
    let grid_h = if rows == 0 {
        0.0
    } else {
        rows as f32 * 46.0 + (rows.saturating_sub(1) as f32) * 8.0
    };
    layout.content_height = vp_t + grid_h + 4.0;
    let overflows = layout.content_height > vp_b;
    layout.details_grid_right = if overflows { vp_r - 10.0 } else { vp_r };
    layout.notice = rect_f(vp_l, bottom - 44.0, vp_r, bottom - 12.0);
}

fn measure_settings(
    state: &AppState,
    layout: &mut Layout,
    view: &crate::ui::main_window::View,
    chinese: bool,
) {
    let island_l = layout.full_island.left;
    let island_r = layout.full_island.right;
    let bottom = layout.full_island.bottom;

    let version_label = settings_version_label(state, view);
    let version_w = button::text_button_width(state, &version_label, Style::Ghost)
        .ceil()
        .max(52.0);
    layout.settings_version_btn = rect_f(
        layout.subpage_meta.right - version_w,
        layout.subpage_meta.top,
        layout.subpage_meta.right,
        layout.subpage_meta.bottom,
    );
    layout.settings_version_note = rect_f(
        layout.back.right + 12.0,
        layout.subpage_meta.top,
        layout.settings_version_btn.left - 10.0,
        layout.subpage_meta.bottom,
    );

    let row_l = island_l + CONTENT_INSET;
    let row_r = island_r - CONTENT_INSET;
    let mut y = ISLAND_TOP + 50.0;
    for slot in &mut layout.settings_rows {
        *slot = rect_f(row_l, y, row_r, y + 44.0);
        y += 50.0;
    }

    // Row 0: Appearance 3-segment control.
    let r0 = layout.settings_rows[0];
    let button_w = if chinese { 58.0 } else { 60.0 };
    let gap = 2.0;
    let count = layout.theme_buttons.len() as f32;
    let group_w = button_w * count + gap * (count - 1.0);
    let mut x = r0.right - 13.0 - group_w;
    for slot in &mut layout.theme_buttons {
        *slot = rect_f(x, r0.top + 8.0, x + button_w, r0.bottom - 8.0);
        x += button_w + gap;
    }

    // Row 1: Language toggle button.
    let r1 = layout.settings_rows[1];
    let lang_w = 88.0;
    layout.language_btn = rect_f(
        r1.right - 10.0 - lang_w,
        r1.top + 8.0,
        r1.right - 10.0,
        r1.bottom - 8.0,
    );

    // Row 2: Stop shortcut keycap.
    let r2 = layout.settings_rows[2];
    let key_w = if view.recording_stop_key {
        if chinese { 116.0 } else { 128.0 }
    } else {
        56.0
    };
    layout.stop_key_btn = rect_f(
        r2.right - 10.0 - key_w,
        r2.top + 8.0,
        r2.right - 10.0,
        r2.bottom - 8.0,
    );
    if !view.hotkey_available && !view.recording_stop_key {
        layout.stop_key_warn = rect_f(
            r2.left + 120.0,
            r2.top,
            layout.stop_key_btn.left - 10.0,
            r2.bottom,
        );
    }

    // Row 3: Diagnostic log switch.
    let r3 = layout.settings_rows[3];
    layout.diag_switch = rect_f(
        r3.right - 10.0 - 42.0,
        r3.top + 8.0,
        r3.right - 10.0,
        r3.bottom - 8.0,
    );

    // Row 4: Recognition data status + Check updates button.
    let r4 = layout.settings_rows[4];
    let cat_w = if chinese { 82.0 } else { 104.0 };
    layout.catalog_btn = rect_f(
        r4.right - 10.0 - cat_w,
        r4.top + 8.0,
        r4.right - 10.0,
        r4.bottom - 8.0,
    );
    layout.catalog_note = rect_f(
        r4.left + if chinese { 88.0 } else { 132.0 },
        r4.top,
        layout.catalog_btn.left - 10.0,
        r4.bottom,
    );

    layout.scroll_viewport = rect_f(island_l, ISLAND_TOP, island_r, bottom);
    layout.content_top = ISLAND_TOP;
    layout.content_height = bottom;
    layout.notice = rect_f(row_l, bottom - 44.0, row_r, bottom - 12.0);
}

fn measure(
    state: &AppState,
    view: &crate::ui::main_window::View,
    width: f32,
    height: f32,
) -> Layout {
    let mut layout = Layout::default();
    let chinese = i18n::current(state) == Language::ZhCn;

    measure_titlebar(state, &mut layout, view, width, chinese);
    if matches!(view.page, Page::Details | Page::Settings) {
        measure_subpage(&mut layout, width, height);
    }
    match view.page {
        Page::Main => measure_main(state, &mut layout, view, width, height, chinese),
        Page::Details => measure_details(&mut layout, view),
        Page::Settings => measure_settings(state, &mut layout, view, chinese),
    }

    layout
}

pub fn update(state: &AppState) {
    let (width, height, dpi, view) = {
        let mw = state.main_window.borrow();
        (mw.width, mw.height, mw.dpi, mw.view.clone())
    };
    let scale = 96.0 / dpi as f32;
    let logical_w = if width > 0 {
        width as f32 * scale
    } else {
        WINDOW_WIDTH
    };
    let logical_h = if height > 0 {
        height as f32 * scale
    } else {
        WINDOW_HEIGHT
    };
    let next_layout = measure(state, &view, logical_w, logical_h);

    let mut mw = state.main_window.borrow_mut();
    mw.layout = next_layout;
    let max_scroll = mw.layout.max_scroll();
    mw.scroll_y = mw.scroll_y.clamp(0.0, max_scroll);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::main_window::View;

    #[test]
    fn failed_scan_uses_ready_scan_prompt_geometry() {
        let state = AppState::default();
        let measure = |phase| {
            let mut layout = Layout::default();
            let view = View {
                phase,
                ..View::default()
            };
            measure_main(
                &state,
                &mut layout,
                &view,
                WINDOW_WIDTH,
                WINDOW_HEIGHT,
                true,
            );
            layout
        };
        let ready = measure(Phase::Ready);
        let failed = measure(Phase::Failed);
        assert_eq!(ready.eyebrow, failed.eyebrow);
        assert_eq!(ready.content_box, failed.content_box);
        assert_eq!(failed.content_box.top - failed.eyebrow.bottom, 8.0);
        assert_eq!(failed.content_box.bottom - failed.content_box.top, 64.0);
    }

    #[test]
    fn nav_island_elements_never_overlap_for_six_modes_and_staging_card() {
        let state = AppState::default();
        let mut layout = Layout::default();
        let view = View {
            mode: ScanMode::Courses,
            phase: Phase::Ready,
            ready_collection_count: 3,
            ..View::default()
        };
        measure_main(
            &state,
            &mut layout,
            &view,
            WINDOW_WIDTH,
            WINDOW_HEIGHT,
            false,
        );

        for i in 0..5 {
            assert!(layout.mode_buttons[i].bottom < layout.mode_buttons[i + 1].top);
        }
        assert!(layout.mode_buttons[5].bottom < layout.nav_staging_card.top);
        assert!(layout.nav_staging_card.bottom < layout.nav_website.top);
        assert!(layout.nav_website.bottom < layout.nav_github.top);
        assert!(layout.nav_github.bottom <= layout.nav_island.bottom);
        assert!(layout.nav_copy.right < layout.nav_save.left);
    }

    #[test]
    fn completed_collection_footer_and_header_do_not_overlap() {
        for lang in [Language::ZhCn, Language::EnUs] {
            let state = AppState::default();
            i18n::set_language(&state, lang);
            let mut layout = Layout::default();
            let view = View {
                mode: ScanMode::Compendium,
                phase: Phase::Completed,
                has_success: true,
                summary_count: 28,
                ready_collection_count: 6,
                ..View::default()
            };
            measure_main(
                &state,
                &mut layout,
                &view,
                WINDOW_WIDTH,
                WINDOW_HEIGHT,
                lang == Language::ZhCn,
            );
            assert!(layout.header_left.right < layout.clear_mode.left);
            assert!(layout.clear_mode.right < layout.details.left);
            assert!(layout.metric_left.bottom < layout.staging_hint.top);
            assert!(layout.staging_hint.bottom < layout.notice.top);
            assert_eq!(layout.staging_hint.left, layout.metric_left.left);
            assert_eq!(layout.staging_hint.right, layout.metric_right.right);
            assert!(layout.save.right < layout.secondary.left);
            assert!(layout.secondary.right < layout.primary.left);
            assert_eq!(layout.nav_copy.right, 0.0);
        }
    }

    #[test]
    fn multiline_warning_leaves_room_for_notice_and_footer() {
        let mut layout = Layout::default();
        let view = View {
            phase: Phase::Completed,
            has_success: true,
            ..View::default()
        };
        measure_main(
            &AppState::default(),
            &mut layout,
            &view,
            WINDOW_WIDTH,
            WINDOW_HEIGHT,
            false,
        );
        let cards = rect_f(
            layout.metric_left.left,
            layout.metric_left.top,
            layout.metric_right.right,
            layout.metric_left.bottom,
        );
        let card_b = place_warning(&mut layout, cards, 46.0, 105.0, Some(44.0), true);

        assert!(card_b < layout.warning_strip.top);
        assert_eq!(layout.warning_text.top - layout.warning_strip.top, 10.0);
        assert_eq!(
            layout.warning_strip.bottom - layout.warning_feedback.bottom,
            10.0
        );
        assert_eq!(layout.warning_text.right, layout.warning_feedback.right);
        assert!(layout.warning_text.bottom < layout.warning_feedback.top);
        assert_eq!(layout.warning_diag.top, layout.warning_feedback.top);
        assert!(layout.warning_diag.right < layout.warning_feedback.left);
        assert!(layout.warning_strip.bottom < layout.notice.top);
        assert!(layout.notice.bottom < layout.primary.top);
    }
}
