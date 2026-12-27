use crate::features::scan::types::BoxRect;

pub(super) const CAPTURE_WIDTH: i32 = 1360;
pub(super) const CAPTURE_HEIGHT: i32 = 2720;

// Layout stays in 1920-wide design units until sampling or sending input.
const REF_HEIGHT: i32 = CAPTURE_HEIGHT * 1920 / CAPTURE_WIDTH;

pub(super) const COMPARISON_RECT: BoxRect = [243, 200, 1870, REF_HEIGHT - 120];
pub(super) const CHANNEL_TOLERANCE: u8 = 4;
pub(super) const MAX_DIFF_FRACTION: f64 = 0.001;

/// Left 4 gallery tabs: clothing, cloaks, creatures, and readables.
pub(super) const LEFT_TABS: [BoxRect; 4] = [
    [14, 92, 234, 284],
    [14, 249, 234, 441],
    [14, 406, 234, 598],
    [14, 563, 234, 755],
];
pub(super) const READABLES_TAB_INDEX: usize = 3;
pub(super) const READABLES_TAB_CLICK: [i32; 2] = [124, 659];

/// Header title anchor and full title + `(N/M)` collection counter box across all 12 languages.
pub(super) const HEADER_ANCHOR_X0: i32 = 255;
pub(super) const HEADER_ANCHOR_CY: i32 = 152;
pub(super) const HEADER_COUNT_RECT: BoxRect = [255, 134, 980, 170];
pub(super) const HEADER_BG_RGB: [f32; 3] = [237.0, 227.0, 210.0];
pub(super) const HEADER_FG_RGB: [f32; 3] = [121.0, 87.0, 66.0];

/// Bottom-anchored sort toggle button restoring collected-first order.
pub(super) const SORT_BTN_CLICK: [i32; 2] = [1665, REF_HEIGHT - 48];

/// Neutral cursor parking spot clear of left tabs, grid tiles, and sort button.
pub(super) const PARK_X: f64 = 600.0;
pub(super) const PARK_Y: f64 = 40.0;

/// Stretched tile viewport in design units.
pub(super) const TILE_VIEW_LEFT: f64 = 258.0;
pub(super) const TILE_VIEW_TOP: f64 = 186.0;
pub(super) const TILE_VIEW_RIGHT: f64 = 1878.0;
pub(super) const TILE_VIEW_BOTTOM: f64 = (REF_HEIGHT - 120) as f64;

/// Top and bottom list edge fade bounds (~7.5% of the stretched tile viewport height).
/// Top fade applies only when scrolled away from the top; bottom fade applies until list bottom.
const EDGE_FADE: f64 = (TILE_VIEW_BOTTOM - TILE_VIEW_TOP) * 0.075;
pub(super) const SCROLLED_MIN_ROW_TOP: f64 = TILE_VIEW_TOP + EDGE_FADE + 16.0;
pub(super) const UNMASKED_VIEW_BOTTOM: f64 = TILE_VIEW_BOTTOM - EDGE_FADE;

pub(super) const COL_COUNT: usize = 3;
pub(super) const COL_XS: [f64; COL_COUNT] = [258.0, 799.0, 1340.0];
pub(super) const TILE_W: f64 = 528.0;
pub(super) const ROW_STEP: f64 = 180.0;
pub(super) const FIRST_ROW_Y: f64 = 186.0;

/// Rows with `min_top <= y0` and `y0 + READABLE_CARD_H <= view_bottom` have unclipped
/// icon, title (`y0+51..103`), and region (`y0+120..152`) boxes.
pub(super) const MIN_ROW_TOP: f64 = 178.0;
pub(super) const READABLE_CARD_H: f64 = 166.0;

/// Tile sub-boxes relative to card origin `(x0, y0)` (`[258, 186]`).
pub(super) const ICON_BOX: [i32; 4] = [41, 34, 128, 144];
pub(super) const REGION_BOX: [i32; 4] = [199, 120, 463, 152];
pub(super) const TITLE_BOX: [i32; 4] = [170, 51, 474, 103];

pub(super) const TILE_BG_RGB: [f32; 3] = [215.0, 198.0, 174.0];
pub(super) const TILE_FG_RGB: [f32; 3] = [142.0, 109.0, 89.0];

/// Right margin inside each card (`486..522`), clear of text/icons, used for border phase locking.
pub(super) const PHASE_STRIP_DX0: f64 = 486.0;
pub(super) const PHASE_STRIP_DX1: f64 = 522.0;

pub(super) const MAX_READABLE_SCROLLS: usize = 320;
