use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;

use crate::core::AppState;
use crate::core::i18n::{self, Language};
use crate::features::scan::Phase;
use crate::ui::drawing::rect_f;
use crate::ui::main_window::Page;

pub const HEADER_BOTTOM: f32 = 64.0;
pub const FOOTER_HEIGHT: f32 = 32.0;
pub const WINDOW_ITEM_HEIGHT: f32 = 56.0;
pub const WINDOW_ITEM_GAP: f32 = 8.0;

#[derive(Debug, Clone, Copy, Default)]
pub struct Layout {
    pub content_height: f32,
    pub body_bottom: f32,
    pub divider_y: f32,
    pub title: D2D_RECT_F,
    pub title_separator: D2D_RECT_F,
    pub product_name: D2D_RECT_F,
    pub window_picker: D2D_RECT_F,
    pub settings: D2D_RECT_F,
    pub card: D2D_RECT_F,
    pub heading: D2D_RECT_F,
    pub description: D2D_RECT_F,
    pub metrics: D2D_RECT_F,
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
    pub auto_window: D2D_RECT_F,
    pub window_list_top: f32,
    pub refresh_windows: D2D_RECT_F,
    pub summary: D2D_RECT_F,
    pub footer: D2D_RECT_F,
    pub notice: D2D_RECT_F,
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
    let footer_top = (HEADER_BOTTOM + 16.0).max(viewport - 24.0 - FOOTER_HEIGHT - extra_footer);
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
    result.body_bottom = footer_top - 16.0;

    let chinese = i18n::current(state) == Language::ZhCn;
    let settings_width = if chinese { 72.0 } else { 96.0 };
    result.settings = rect_f(width - 24.0 - settings_width, 16.0, width - 24.0, 48.0);
    let window_picker_width = if chinese { 96.0 } else { 92.0 };
    result.window_picker = rect_f(
        result.settings.left - 8.0 - window_picker_width,
        16.0,
        result.settings.left - 8.0,
        48.0,
    );
    let header_right = if view.page == Page::Main {
        result.window_picker.left - 12.0
    } else {
        result.settings.left - 16.0
    };
    result.title = rect_f(24.0, 16.0, if chinese { 136.0 } else { header_right }, 48.0);
    let title_text_right = result.title.left + 100.0;
    let separator_top = (result.title.top + result.title.bottom) * 0.5 - 1.0;
    result.title_separator = rect_f(
        title_text_right + 8.0,
        separator_top,
        title_text_right + 10.0,
        separator_top + 2.0,
    );
    result.product_name = rect_f(result.title_separator.right + 8.0, 18.0, header_right, 50.0);

    let left = 48.0;
    let right = width - 48.0;
    let mut cursor = 96.0;
    let next_row = |cursor: &mut f32, height: f32, gap: f32| -> D2D_RECT_F {
        let r = rect_f(left, *cursor, right, *cursor + height);
        *cursor += height + gap;
        r
    };

    result.heading = next_row(&mut cursor, 28.0, 0.0);
    let alternate = view.page != Page::Main;
    let mut card_bottom = 296.0f32.max(result.body_bottom);

    if view.page == Page::Settings {
        cursor += 20.0;
        result.theme = next_row(&mut cursor, 44.0, 10.0);
        result.language = next_row(&mut cursor, 44.0, 10.0);
        result.stop_key = next_row(
            &mut cursor,
            44.0,
            if view.hotkey_available { 0.0 } else { 4.0 },
        );
        if !view.hotkey_available {
            result.hotkey_status = next_row(&mut cursor, 44.0, 0.0);
        }
        card_bottom = cursor + 24.0;
    } else if view.page == Page::Windows {
        cursor += 16.0;
        result.auto_window = next_row(&mut cursor, WINDOW_ITEM_HEIGHT, 10.0);
        result.window_list_top = cursor;
        if view.window_count > 0 {
            let count = view.window_count as f32;
            cursor += count * WINDOW_ITEM_HEIGHT + (count - 1.0).max(0.0) * WINDOW_ITEM_GAP;
        } else {
            result.description = next_row(&mut cursor, 36.0, 0.0);
        }
        card_bottom = cursor + 24.0;
    } else if view.page == Page::Details {
        cursor += 20.0;
        let warning = !view.warning.is_empty();
        let list_height = view.summary_count as f32 * 56.0;
        result.summary = next_row(&mut cursor, list_height, if warning { 16.0 } else { 0.0 });
        if warning {
            result.description = next_row(&mut cursor, 44.0, 0.0);
        }
        card_bottom = cursor + 24.0;
    } else if view.phase == Phase::Completed && view.has_success {
        result.heading.right = right - 156.0;
        result.elapsed = rect_f(
            right - 140.0,
            result.heading.top,
            right,
            result.heading.bottom,
        );
        cursor += 28.0;
        result.metrics = next_row(&mut cursor, 68.0, 0.0);
        result.divider_y = card_bottom - 88.0;
    } else if matches!(view.phase, Phase::Running | Phase::Stopping) {
        cursor += 8.0;
        result.description = next_row(&mut cursor, 26.0, 8.0);
        result.metrics = next_row(&mut cursor, 56.0, 0.0);
    } else if view.phase == Phase::Ready {
        cursor += 8.0;
        result.description = next_row(&mut cursor, 48.0, 0.0);
    } else {
        cursor += 16.0;
        result.description = next_row(&mut cursor, 56.0, 0.0);
    }

    result.card = rect_f(24.0, 72.0, width - 24.0, card_bottom);
    if !alternate {
        result.primary = rect_f(right - 144.0, card_bottom - 68.0, right, card_bottom - 24.0);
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
        card_bottom - 24.0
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
    result.diagnostic = footer_button(20.0, 116.0);
    result.details = footer_button(20.0, 76.0);
    result.save = footer_button(104.0, 94.0);
    result.secondary = footer_button(width - 120.0, 100.0);

    if view.page == Page::Settings {
        let repository_width = if chinese { 132.0 } else { 172.0 };
        result.repository = footer_button(width - 20.0 - repository_width, repository_width);
    } else if view.page == Page::Windows {
        let refresh_width = if chinese { 104.0 } else { 96.0 };
        result.refresh_windows = footer_button(width - 20.0 - refresh_width, refresh_width);
        result.footer = rect_f(
            24.0,
            footer_top,
            result.refresh_windows.left - 12.0,
            footer_top + FOOTER_HEIGHT,
        );
    }
    if view.page == Page::Details {
        result.save = footer_button(width - 106.0, 86.0);
    } else if view.page == Page::Main && view.phase != Phase::Completed && view.has_success {
        result.secondary = footer_button(width - 204.0, 184.0);
    }

    result.content_height = card_bottom;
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
    let max_scroll = (mw.layout.content_height - mw.layout.body_bottom).max(0.0);
    mw.scroll_y = mw.scroll_y.clamp(0.0, max_scroll);
}
