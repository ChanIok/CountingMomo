use windows::Win32::Foundation::POINT;

use crate::features::scan::shared::UiTransform;
use crate::features::scan::types::BoxRect;

/// Target borderless capture dimensions (1:2 portrait).
pub(super) const COURSES_WIDTH: i32 = 1360;
pub(super) const COURSES_HEIGHT: i32 = 2720;

/// GPU stability tolerances absorbing subtle glow/glint animations on entrance and scrapbook panels.
pub(super) const CHANNEL_TOLERANCE: u8 = 24;
pub(super) const MAX_DIFF_FRACTION: f64 = 0.03;

pub(super) const VK_E: u16 = 0x45;

/// Full-width top header band in 1920x1080 design coordinates (top-anchored).
pub(super) const TOP_BAR_X0: f64 = 360.0;
pub(super) const TOP_BAR_W: f64 = 1200.0;
pub(super) const TOP_BAR_Y0: f64 = 8.0;
pub(super) const TOP_BAR_Y1: f64 = 94.0;

/// Top-left back button in 1920x1080 design coordinates.
pub(super) const BACK_BTN_X: f64 = 56.0;
pub(super) const BACK_BTN_Y: f64 = 56.0;

/// Neutral cursor parking spot clear of top header, entrance badges, and scrapbook cards.
pub(super) const PARK_X: f64 = 200.0;
pub(super) const PARK_Y: f64 = 120.0;

/// Five theme badge boxes `[x0, y0, x1, y1]` for book 1 in 1920x1080 centered design space.
pub(super) const BOOK1_BADGE_BOXES: [[f64; 4]; 5] = [
    [706.0, 764.0, 937.0, 1002.0],
    [993.0, 721.0, 1232.0, 959.0],
    [1275.0, 599.0, 1508.0, 836.0],
    [1464.0, 355.0, 1694.0, 592.0],
    [1593.0, 93.0, 1833.0, 331.0],
];

/// Five theme badge icon centers `(cx, cy)` for book 4 in 1920x1080 centered design space.
const BOOK4_BADGE_CENTERS: [(f64, f64); 5] = [
    (821.5, 879.7),
    (1112.0, 819.3),
    (1384.0, 691.3),
    (1576.0, 475.3),
    (1712.0, 215.3),
];

/// Five theme badge icon centers `(cx, cy)` for book 5+ in 1920x1080 centered design space.
const BOOK5_BADGE_CENTERS: [(f64, f64); 5] = [
    (819.7, 873.6),
    (1110.2, 832.9),
    (1368.2, 713.6),
    (1574.2, 488.9),
    (1710.2, 228.9),
];

/// Two special book cards (Star Sea and Home) in 1920x1080 centered design space
/// (scaled 0.8x around viewport center), plus their inner icon centers.
pub(super) const SPECIAL_CARD_CENTERS: [(f64, f64); 2] = [(731.2, 536.0), (1261.6, 536.0)];
const SPECIAL_ICON_CENTERS: [(f64, f64); 2] = [(724.8, 519.2), (1255.2, 519.2)];
const SPECIAL_ICON_SIDE: f64 = 225.6;

/// Right scrapbook scroll area in design coordinates (0.9x scaled container centered in frame).
pub(super) const SCRAPBOOK_X0: f64 = 628.0;
pub(super) const SCRAPBOOK_X1: f64 = 1898.0;

/// The centered 0.9x scrapbook moves each edge by 5% of the extra design height.
pub(super) fn viewport_top(ui: &UiTransform) -> f64 {
    (ui.design_h - 900.0) * 0.05
}

pub(super) fn viewport_bottom(ui: &UiTransform) -> f64 {
    ui.design_h - viewport_top(ui)
}

/// Circular story number badge horizontal band in design coordinates.
pub(super) const STORY_NUM_X0: f64 = 612.0;
pub(super) const STORY_NUM_X1: f64 = 776.0;

/// Left and right column origins in the 2-column card layout (design coordinates).
pub(super) const COL_LEFT_X: f64 = 768.0;
pub(super) const COL_RIGHT_X: f64 = 1288.0;

/// Horizontal probes strictly inside the inter-column gutter between left and right card banners.
pub(super) const INTER_COLUMN_GUTTER_X: [f64; 4] = [1230.0, 1244.0, 1258.0, 1272.0];

/// Shared `-1.5` degree card tilt (`sin(-1.5 deg)`) and stage-dot center spacing in design px.
pub(super) const CARD_TILT_SIN: f64 = -0.02618;
pub(super) const STAGE_DOT_PITCH_DESIGN: f64 = 19.8;

/// 3-digit `#NNN` stamp dimensions and offsets relative to `(col_x, y_banner)`.
pub(super) const DIGIT_W_DESIGN: f64 = 35.0;
pub(super) const DIGIT_H_DESIGN: f64 = 41.0;
pub(super) const DIGIT_OFF_X: [f64; 3] = [35.0, 67.0, 99.0];
pub(super) const DIGIT_OFF_Y: [f64; 3] = [-33.0, -39.0, -45.0];

pub(super) const MAX_THEME_SCROLLS: usize = 32;

pub(super) fn column_origin_x(column: u8) -> f64 {
    if column == 2 { COL_RIGHT_X } else { COL_LEFT_X }
}

/// Return `(cx, cy, icon_side)` in 1920x1080 centered design coordinates for a theme's entrance icon.
pub(super) fn badge_icon_geometry(
    ach_id: u8,
    is_special: bool,
    slot_index: u8,
    special_index: u8,
) -> (f64, f64, f64) {
    if is_special {
        let idx = (special_index as usize).min(SPECIAL_ICON_CENTERS.len() - 1);
        let (cx, cy) = SPECIAL_ICON_CENTERS[idx];
        return (cx, cy, SPECIAL_ICON_SIDE);
    }

    let idx = (slot_index as usize).min(4);
    match ach_id {
        1 => {
            let [x0, y0, x1, y1] = BOOK1_BADGE_BOXES[idx];
            ((x0 + x1) * 0.5, (y0 + y1) * 0.5, 230.4)
        }
        4 => {
            let (cx, cy) = BOOK4_BADGE_CENTERS[idx];
            (cx, cy, 140.4)
        }
        _ => {
            let (cx, cy) = BOOK5_BADGE_CENTERS[idx];
            (cx, cy, 158.4)
        }
    }
}

pub(super) fn theme_badge_click_point(
    ui: &UiTransform,
    ach_id: u8,
    slot_index: u8,
    jitter_y: f64,
) -> POINT {
    let (cx, cy, _) = badge_icon_geometry(ach_id, false, slot_index, 0);
    ui.point(cx + ui.center_dx, cy + ui.center_dy + jitter_y)
}

pub(super) fn special_card_click_point(
    ui: &UiTransform,
    special_index: u8,
    jitter_y: f64,
) -> POINT {
    let idx = (special_index as usize).min(SPECIAL_CARD_CENTERS.len() - 1);
    let (cx, cy) = SPECIAL_CARD_CENTERS[idx];
    ui.point(cx + ui.center_dx, cy + ui.center_dy + jitter_y)
}

pub(super) fn stability_rect(ui: &UiTransform) -> BoxRect {
    [
        ui.px(260.0).round() as i32,
        ui.py(110.0).round() as i32,
        ui.px(1900.0).round().min(ui.width as f64) as i32,
        ui.py(ui.design_h - 110.0).round().min(ui.height as f64) as i32,
    ]
}

pub(super) fn scrapbook_scroll_bounds(ui: &UiTransform) -> BoxRect {
    [
        ui.px(760.0).round() as i32,
        ui.py(viewport_top(ui) + 120.0).round() as i32,
        ui.px(1820.0).round().min(ui.width as f64) as i32,
        ui.py(viewport_bottom(ui) - 120.0)
            .round()
            .min(ui.height as f64) as i32,
    ]
}
