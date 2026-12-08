use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;

use crate::core::AppState;
use crate::core::i18n::{self, Language};
use crate::features::scan::{Phase, catalog::CatalogStatus};
use crate::ui::drawing::rect_f;
use crate::ui::main_window::Page;

pub const HEADER_BOTTOM: f32 = 46.0;
pub const CARD_TOP: f32 = 50.0;
pub const FOOTER_HEIGHT: f32 = 32.0;

#[derive(Debug, Clone, Copy, Default)]
pub struct Layout {
    pub content_top: f32,
    pub content_height: f32,
    pub body_bottom: f32,
    pub scroll_viewport: D2D_RECT_F,
    pub inner_scroll: bool,
    pub divider_y: f32,
    pub catalog_bar: D2D_RECT_F,
    pub header_action: D2D_RECT_F,
    pub settings: D2D_RECT_F,
    pub card: D2D_RECT_F,
    pub mode_track: D2D_RECT_F,
    pub mode_buttons: [D2D_RECT_F; 3],
    pub heading: D2D_RECT_F,
    pub description: D2D_RECT_F,
    pub description_note: D2D_RECT_F,
    pub metrics: D2D_RECT_F,
    pub warning: D2D_RECT_F,
    pub elapsed: D2D_RECT_F,
    pub action_description: D2D_RECT_F,
    pub primary: D2D_RECT_F,
    pub secondary: D2D_RECT_F,
    pub details: D2D_RECT_F,
    pub save: D2D_RECT_F,
    pub diagnostic: D2D_RECT_F,
    pub theme: D2D_RECT_F,
    pub repository: D2D_RECT_F,
    pub language: D2D_RECT_F,
    pub stop_key: D2D_RECT_F,
    pub hotkey_status: D2D_RECT_F,
    pub debug_diagnostics: D2D_RECT_F,
    pub catalog_refresh: D2D_RECT_F,
    pub summary: D2D_RECT_F,
    pub footer: D2D_RECT_F,
    pub notice: D2D_RECT_F,
}

impl Layout {
    pub fn max_scroll(&self) -> f32 {
        (self.content_height - self.scroll_viewport.bottom).max(0.0)
    }
}

fn measure(
    state: &AppState,
    view: &crate::ui::main_window::View,
    width: f32,
    viewport: f32,
) -> Layout {
    let mut result = Layout::default();

    let hotkey_warning = view.page == Page::Main && !view.hotkey_available;
    let footer_actions = view.has_success
        || (view.diagnostic && matches!(view.phase, Phase::Failed | Phase::Stopped));
    let extra_footer = if hotkey_warning {
        if footer_actions { 44.0 } else { 12.0 }
    } else {
        0.0
    };
    let footer_top = (HEADER_BOTTOM + 16.0).max(viewport - 18.0 - FOOTER_HEIGHT - extra_footer);
    let hint_top = footer_top
        + if hotkey_warning && footer_actions {
            FOOTER_HEIGHT
        } else {
            0.0
        };
    result.footer = rect_f(
        24.0,
        hint_top,
        width - 24.0,
        hint_top + if hotkey_warning { 44.0 } else { FOOTER_HEIGHT },
    );
    result.body_bottom = footer_top - 14.0;

    let chinese = i18n::current(state) == Language::ZhCn;
    let settings_width = if chinese { 72.0 } else { 96.0 };
    result.settings = rect_f(width - 24.0 - settings_width, 8.0, width - 24.0, 40.0);
    let show_download = view.page != Page::Settings
        && !view.catalog_checking
        && matches!(
            view.catalog_status,
            CatalogStatus::Missing | CatalogStatus::Invalid | CatalogStatus::CatalogTooOld { .. }
        );
    let catalog_bar_right = if view.exe_update_required.is_some() || show_download {
        let action_w = if chinese { 92.0 } else { 104.0 };
        let action_r = result.settings.left - 6.0;
        result.header_action = rect_f(action_r - action_w, 8.0, action_r, 40.0);
        result.header_action.left - 10.0
    } else {
        result.settings.left - 12.0
    };
    result.catalog_bar = rect_f(24.0, 12.0, catalog_bar_right, 36.0);

    let left = 44.0;
    let right = width - 44.0;
    let mut cursor = CARD_TOP + 20.0;
    let next_row =
        |cursor: &mut f32, r_left: f32, r_right: f32, height: f32, gap: f32| -> D2D_RECT_F {
            let r = rect_f(r_left, *cursor, r_right, *cursor + height);
            *cursor += height + gap;
            r
        };

    let show_modes =
        view.page == Page::Main && !matches!(view.phase, Phase::Running | Phase::Stopping);
    if show_modes {
        cursor = CARD_TOP + 18.0;
        let track_h = 38.0;
        result.mode_track = rect_f(left, cursor, right, cursor + track_h);
        // Distribute exact integer widths inside the recessed track so no segment sits on fractional DIPs.
        let inner_l = left + 3.0;
        let inner_r = right - 3.0;
        let gap = 4.0;
        let avail = (inner_r - inner_l - gap * 2.0).max(3.0).round();
        let w0 = (avail / 3.0).floor();
        let w1 = ((avail - w0) / 2.0).floor();
        let w2 = avail - w0 - w1;
        let widths = [w0, w1, w2];
        let mut x = inner_l;
        for (slot, w) in result.mode_buttons.iter_mut().zip(widths) {
            *slot = rect_f(x, cursor + 3.0, x + w, cursor + track_h - 3.0);
            x += w + gap;
        }
        cursor += track_h + 16.0;
    }

    let alternate = view.page != Page::Main;
    let mut card_bottom = 304.0f32.max(result.body_bottom);
    result.content_top = HEADER_BOTTOM;
    result.scroll_viewport = rect_f(0.0, HEADER_BOTTOM, width, result.body_bottom);

    if view.page == Page::Settings {
        cursor = CARD_TOP + 16.0;
        result.heading = next_row(&mut cursor, left, right, 24.0, 10.0);
        result.theme = next_row(&mut cursor, left, right, 44.0, 6.0);
        result.language = next_row(&mut cursor, left, right, 44.0, 6.0);
        result.stop_key = next_row(
            &mut cursor,
            left,
            right,
            44.0,
            if view.hotkey_available { 6.0 } else { 4.0 },
        );
        if !view.hotkey_available {
            result.hotkey_status = next_row(&mut cursor, left, right, 32.0, 6.0);
        }
        result.debug_diagnostics = next_row(&mut cursor, left, right, 52.0, 6.0);
        result.catalog_refresh = next_row(&mut cursor, left, right, 52.0, 0.0);
        card_bottom = cursor + 16.0;
        result.content_height = card_bottom;
    } else if view.page == Page::Details {
        result.inner_scroll = true;
        cursor = CARD_TOP + 16.0;
        result.heading = next_row(&mut cursor, left, right, 26.0, 10.0);
        let scroll_top = cursor;
        let has_warning = !view.warning.is_empty();
        let warn_h = if has_warning { 72.0 + 12.0 } else { 0.0 };
        let list_height = view.summary_count as f32 * 52.0;
        let natural_bottom = scroll_top + warn_h + list_height + 18.0;
        card_bottom = natural_bottom.min(result.body_bottom).max(CARD_TOP + 160.0);
        let scroll_bottom = (card_bottom - 14.0).max(scroll_top + 40.0);
        let overflows = scroll_top + warn_h + list_height + 4.0 > scroll_bottom;
        let item_right = if overflows { right - 10.0 } else { right };

        if has_warning {
            result.warning = next_row(&mut cursor, left, item_right, 72.0, 12.0);
        }
        result.summary = next_row(&mut cursor, left, item_right, list_height, 0.0);
        result.content_top = scroll_top;
        result.content_height = cursor + 4.0;
        result.scroll_viewport =
            rect_f(24.0 + 12.0, scroll_top, width - 24.0 - 12.0, scroll_bottom);
    } else if view.phase == Phase::Completed && view.has_success {
        result.heading = next_row(&mut cursor, left, right - 156.0, 28.0, 0.0);
        result.elapsed = rect_f(
            right - 140.0,
            result.heading.top,
            right,
            result.heading.bottom,
        );
        cursor += 12.0;
        let has_warning = !view.warning.is_empty();
        result.metrics = next_row(
            &mut cursor,
            left,
            right,
            if has_warning { 62.0 } else { 68.0 },
            0.0,
        );
        if has_warning {
            cursor += 10.0;
            result.warning = next_row(&mut cursor, left, right, 52.0, 0.0);
            card_bottom = card_bottom.max(cursor + 88.0);
        }
        result.divider_y = card_bottom - 80.0;
        result.content_height = card_bottom;
    } else if matches!(view.phase, Phase::Running | Phase::Stopping) {
        result.heading = next_row(&mut cursor, left, right, 28.0, 8.0);
        result.description = next_row(&mut cursor, left, right, 26.0, 8.0);
        result.metrics = next_row(&mut cursor, left, right, 56.0, 0.0);
        result.content_height = card_bottom;
    } else if view.phase == Phase::Ready {
        result.heading = next_row(&mut cursor, left, right, 28.0, 14.0);
        result.description = next_row(&mut cursor, left, right, 26.0, 4.0);
        result.description_note = next_row(&mut cursor, left, right, 36.0, 0.0);
        result.content_height = card_bottom;
    } else {
        result.heading = next_row(&mut cursor, left, right, 28.0, 16.0);
        result.description = next_row(&mut cursor, left, right, 56.0, 0.0);
        result.content_height = card_bottom;
    }

    result.card = rect_f(24.0, CARD_TOP, width - 24.0, card_bottom);
    if !alternate {
        result.primary = rect_f(right - 144.0, card_bottom - 66.0, right, card_bottom - 22.0);
        result.action_description = rect_f(
            left,
            result.primary.top,
            result.primary.left - 20.0,
            result.primary.bottom,
        );
    }

    let notice_bottom = if alternate {
        result.body_bottom - 12.0
    } else {
        card_bottom - 22.0
    };
    let notice_right = if alternate {
        width - 72.0
    } else {
        result.primary.left - 16.0
    };
    result.notice = rect_f(left, notice_bottom - 48.0, notice_right, notice_bottom);

    let footer_button = |x: f32, button_width: f32| {
        rect_f(x, footer_top, x + button_width, footer_top + FOOTER_HEIGHT)
    };
    let details_w: f32 = if chinese { 94.0 } else { 88.0 };
    let save_w: f32 = if chinese { 104.0 } else { 106.0 };
    let diag_w: f32 = if chinese { 96.0 } else { 114.0 };
    let secondary_w: f32 = if chinese { 100.0 } else { 112.0 };

    result.details = footer_button(20.0, details_w);
    result.save = footer_button(result.details.right + 6.0, save_w);
    result.diagnostic = if view.page == Page::Main && view.phase == Phase::Completed {
        let avail = (width - 20.0 - secondary_w - 6.0 - (result.save.right + 6.0)).max(84.0);
        footer_button(result.save.right + 6.0, diag_w.min(avail))
    } else {
        footer_button(20.0, diag_w)
    };
    result.secondary = footer_button(width - 20.0 - secondary_w, secondary_w);

    if view.page == Page::Settings {
        let repository_width = if chinese { 128.0 } else { 164.0 };
        result.repository = footer_button(width - 20.0 - repository_width, repository_width);
    }
    if view.page == Page::Details {
        result.save = footer_button(width - 20.0 - save_w, save_w);
    } else if view.page == Page::Main && view.phase != Phase::Completed && view.has_success {
        let prev_w = if chinese { 160.0 } else { 184.0 };
        result.secondary = footer_button(width - 20.0 - prev_w, prev_w);
    }

    result
}

pub fn update(state: &AppState) {
    let (width, height, dpi, view) = {
        let mw = state.main_window.borrow();
        (mw.width, mw.height, mw.dpi, mw.view.clone())
    };
    let scale = 96.0 / dpi as f32;
    let next_layout = measure(state, &view, width as f32 * scale, height as f32 * scale);

    let mut mw = state.main_window.borrow_mut();
    mw.layout = next_layout;
    let max_scroll = mw.layout.max_scroll();
    mw.scroll_y = mw.scroll_y.clamp(0.0, max_scroll);
}
