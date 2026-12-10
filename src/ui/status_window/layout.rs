use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;

use crate::core::AppState;
use crate::core::i18n;
use crate::features::scan::Phase;
use crate::ui::button::{self, Style};
use crate::ui::drawing::{self, rect_f};

use super::{View, progress_text};

pub(super) const CARD_WIDTH: f32 = 336.0;
pub(super) const INDICATOR_SIZE: f32 = 8.0;
pub(super) const TRACK_HEIGHT: f32 = 4.0;
pub(super) const TITLE_SIZE: f32 = 14.0;
pub(super) const DETAIL_SIZE: f32 = 12.5;
pub(super) const META_SIZE: f32 = 12.0;

const PADDING: f32 = 16.0;
const INDICATOR_GAP: f32 = 12.0;
const SECTION_GAP: f32 = 14.0;
// Solid button tops have no font leading, so add a small optical offset to match text-to-text spacing.
const ACTION_OPTICAL_OFFSET: f32 = 2.0;
const ACTION_HEIGHT: f32 = 30.0;
const ACTION_GAP: f32 = 8.0;
const INLINE_GAP: f32 = 8.0;
const RATIO_EXTRA_WIDTH: f32 = 4.0;
// Matches Microsoft YaHei UI vertical line metrics when DirectWrite is unavailable in headless tests.
const LINE_HEIGHT_RATIO: f32 = 1.32;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) enum Actions {
    #[default]
    None,
    Single(D2D_RECT_F),
    Pair {
        secondary: D2D_RECT_F,
        primary: D2D_RECT_F,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Body {
    Active {
        track: Option<D2D_RECT_F>,
        detail: Option<D2D_RECT_F>,
        hint: Option<D2D_RECT_F>,
    },
    Terminal {
        detail: Option<D2D_RECT_F>,
        actions: Actions,
    },
}

impl Default for Body {
    fn default() -> Self {
        Self::Terminal {
            detail: None,
            actions: Actions::None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct Layout {
    pub height: f32,
    pub indicator: D2D_RECT_F,
    pub title: D2D_RECT_F,
    pub progress_ratio: Option<D2D_RECT_F>,
    pub body: Body,
}

fn line_height(state: &AppState, size: f32) -> f32 {
    drawing::single_line_height(state, size).unwrap_or_else(|| (size * LINE_HEIGHT_RATIO).ceil())
}

pub(super) fn measure(state: &AppState, view: &View) -> Layout {
    let left = PADDING;
    let right = CARD_WIDTH - PADDING;
    let content_width = right - left;

    let header_top = PADDING;
    let header_h = line_height(state, TITLE_SIZE);
    let header_bottom = header_top + header_h;
    // Use the single-line result card height as the unified baseline across active and terminal states.
    let base_height = PADDING
        + header_h
        + SECTION_GAP
        + line_height(state, DETAIL_SIZE)
        + SECTION_GAP
        + ACTION_OPTICAL_OFFSET
        + ACTION_HEIGHT
        + PADDING;
    let indicator_top = (header_top + header_bottom - INDICATOR_SIZE) * 0.5;
    let indicator = rect_f(
        left,
        indicator_top,
        left + INDICATOR_SIZE,
        indicator_top + INDICATOR_SIZE,
    );

    let mut title_right = right;
    let progress_ratio = view.progress.map(|progress| {
        let ratio = progress_text(state, progress);
        let ratio_w = drawing::single_line_width(state, &ratio, META_SIZE).unwrap_or_default()
            + RATIO_EXTRA_WIDTH;
        let ratio_left = (right - ratio_w).max(left);
        title_right = (ratio_left - INLINE_GAP).max(left);
        rect_f(ratio_left, header_top, right, header_bottom)
    });

    let title_left = left + INDICATOR_SIZE + INDICATOR_GAP;
    let title = rect_f(
        title_left,
        header_top,
        title_right.max(title_left),
        header_bottom,
    );

    if view.active() {
        let height = base_height;
        let footer_bottom = height - PADDING;
        let footer_top = footer_bottom - line_height(state, META_SIZE);
        let track_top = ((header_bottom + footer_top - TRACK_HEIGHT) * 0.5).round();
        let track = view
            .progress
            .map(|_| rect_f(left, track_top, right, track_top + TRACK_HEIGHT));

        let mut detail_right = right;
        let hint = if view.hint.is_empty() {
            None
        } else {
            let hint_w =
                drawing::single_line_width(state, &view.hint, META_SIZE).unwrap_or_default();
            let hint_left = (right - hint_w).max(left);
            detail_right = (hint_left - INLINE_GAP).max(left);
            Some(rect_f(hint_left, footer_top, right, footer_bottom))
        };

        let detail = if view.detail.is_empty() {
            None
        } else {
            Some(rect_f(
                left,
                footer_top,
                detail_right.max(left),
                footer_bottom,
            ))
        };

        return Layout {
            height,
            indicator,
            title,
            progress_ratio,
            body: Body::Active {
                track,
                detail,
                hint,
            },
        };
    }

    let mut y = header_bottom;
    let detail = if view.detail.is_empty() {
        None
    } else {
        let detail_top = y + SECTION_GAP;
        let detail_h =
            drawing::wrapped_text_layout(state, &view.detail, content_width, DETAIL_SIZE)
                .map_or_else(|| line_height(state, DETAIL_SIZE), |(_, h)| h.ceil());
        let rect = rect_f(left, detail_top, right, detail_top + detail_h);
        y = rect.bottom;
        Some(rect)
    };

    let (height, actions) = if view.phase == Phase::Ready {
        (base_height, Actions::None)
    } else {
        let natural_height = y + SECTION_GAP + ACTION_OPTICAL_OFFSET + ACTION_HEIGHT + PADDING;
        let height = natural_height.max(base_height);
        let action_bottom = height - PADDING;
        let action_top = action_bottom - ACTION_HEIGHT;
        let actions = if view.phase == Phase::Completed {
            let center = CARD_WIDTH * 0.5;
            Actions::Pair {
                secondary: rect_f(left, action_top, center - ACTION_GAP * 0.5, action_bottom),
                primary: rect_f(center + ACTION_GAP * 0.5, action_top, right, action_bottom),
            }
        } else {
            let label = i18n::tr(state, "action.view");
            let button_w = button::text_button_width(state, &label, Style::Primary);
            Actions::Single(rect_f(
                (right - button_w).max(left),
                action_top,
                right,
                action_bottom,
            ))
        };
        (height, actions)
    };

    Layout {
        height,
        indicator,
        title,
        progress_ratio,
        body: Body::Terminal { detail, actions },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::status_window::CategoryProgress;
    use windows::Win32::Graphics::DirectWrite::{DWRITE_FACTORY_TYPE_SHARED, DWriteCreateFactory};

    fn state_with_dwrite() -> AppState {
        let state = AppState::default();
        state.shared_render_resources.borrow_mut().write = Some(
            unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }
                .expect("DirectWrite factory"),
        );
        state
    }

    #[test]
    fn terminal_card_uses_uniform_padding_and_optical_action_gap() {
        let state = state_with_dwrite();
        let view = View {
            phase: Phase::Completed,
            title: "扫描完成".to_string(),
            detail: "识别到 849 张设计图".to_string(),
            ..View::default()
        };

        let layout = measure(&state, &view);
        assert_eq!(layout.title.top, PADDING);
        assert_eq!(layout.indicator.left, PADDING);

        let Body::Terminal {
            detail: Some(detail),
            actions: Actions::Pair { secondary, primary },
        } = layout.body
        else {
            panic!("expected terminal layout with detail and paired actions");
        };

        assert_eq!(detail.left, PADDING);
        assert_eq!(detail.right, CARD_WIDTH - PADDING);
        assert_eq!(detail.top - layout.title.bottom, SECTION_GAP);
        assert_eq!(
            secondary.top - detail.bottom,
            SECTION_GAP + ACTION_OPTICAL_OFFSET
        );
        assert_eq!(secondary.left, PADDING);
        assert_eq!(primary.right, CARD_WIDTH - PADDING);
        assert_eq!(primary.left - secondary.right, ACTION_GAP);
        assert_eq!(
            secondary.right - secondary.left,
            primary.right - primary.left
        );
        assert_eq!(layout.height - secondary.bottom, PADDING);
        assert_eq!(layout.height - primary.bottom, PADDING);
    }

    #[test]
    fn active_and_single_line_terminal_cards_share_baseline_height() {
        let state = state_with_dwrite();
        let completed = View {
            phase: Phase::Completed,
            title: "扫描完成".to_string(),
            detail: "识别到 849 张设计图".to_string(),
            ..View::default()
        };
        let empty_completed = View {
            phase: Phase::Completed,
            title: "扫描完成".to_string(),
            ..View::default()
        };
        let collecting = View {
            phase: Phase::Running,
            title: "发型".to_string(),
            detail: "本类 42 件".to_string(),
            hint: "F10 或切窗停止".to_string(),
            progress: CategoryProgress::new(8, 28),
            ..View::default()
        };
        let preparing = View {
            phase: Phase::Running,
            title: "正在准备".to_string(),
            hint: "F10 或切窗停止".to_string(),
            ..View::default()
        };
        let stopping = View {
            phase: Phase::Stopping,
            title: "正在停止".to_string(),
            ..View::default()
        };

        let completed_layout = measure(&state, &completed);
        let empty_completed_layout = measure(&state, &empty_completed);
        let collecting_layout = measure(&state, &collecting);
        let preparing_layout = measure(&state, &preparing);
        let stopping_layout = measure(&state, &stopping);

        assert_eq!(collecting_layout.height, completed_layout.height);
        assert_eq!(preparing_layout.height, completed_layout.height);
        assert_eq!(stopping_layout.height, completed_layout.height);
        assert_eq!(empty_completed_layout.height, completed_layout.height);

        let Body::Active {
            track: Some(track),
            detail: Some(detail),
            hint: Some(collecting_hint),
        } = collecting_layout.body
        else {
            panic!("expected full active layout");
        };
        let Body::Active {
            track: None,
            detail: None,
            hint: Some(preparing_hint),
        } = preparing_layout.body
        else {
            panic!("expected preparing layout without track or detail");
        };

        assert_eq!(collecting_layout.height - detail.bottom, PADDING);
        assert_eq!(collecting_hint.top, preparing_hint.top);
        assert_eq!(collecting_hint.bottom, preparing_hint.bottom);
        let top_gap = track.top - collecting_layout.title.bottom;
        let bottom_gap = detail.top - track.bottom;
        assert!((top_gap - bottom_gap).abs() <= 1.0);
    }

    #[test]
    fn long_failure_text_grows_above_single_action_button() {
        let state = state_with_dwrite();
        let mut view = View {
            phase: Phase::Failed,
            detail: "Game window not found".to_string(),
            ..View::default()
        };
        let short = measure(&state, &view);

        view.detail = "The game window did not respond while checking the current screen. The scan stopped before reading the current category.".to_string();
        let long = measure(&state, &view);
        assert!(long.height > short.height);

        let Body::Terminal {
            detail: Some(detail),
            actions: Actions::Single(action),
        } = long.body
        else {
            panic!("expected failed terminal layout");
        };
        assert_eq!(
            action.top - detail.bottom,
            SECTION_GAP + ACTION_OPTICAL_OFFSET
        );
        assert_eq!(action.right, CARD_WIDTH - PADDING);
        assert_eq!(long.height - action.bottom, PADDING);
    }
}
