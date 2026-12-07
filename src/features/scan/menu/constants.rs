use crate::features::scan::types::BoxRect;

pub const ROOT_ROW_COUNT: usize = 10;

pub const MENU_RECT: BoxRect = [120, 57, 186, 485];
pub const OUTER_SCROLL_POINT: [i32; 2] = [153, 84];

pub const CHILD_ROW_STEP: i32 = 45;
pub const CHILD_SEARCH_X: [i32; 2] = [125, 181];
pub const CHILD_TOP_OFFSET: i32 = 29;
pub const CHILD_MIN_HEIGHT: i32 = 200;
pub const NEXT_PARENT_BOTTOM_INSET: i32 = 25;

pub const ROOT_HALF_SIZE: i32 = 27;
pub const CHILD_HALF_SIZE: i32 = 21;
pub const SELECTION_CORNER_INSET: i32 = 8;
pub const SELECTION_BAND_HALF: i32 = 5;
pub const SELECTION_CONTRAST_RADIUS: i32 = 3;

pub const ROOT_OFFSETS: [i32; ROOT_ROW_COUNT] = [-55, 0, 55, 110, 165, 220, 276, 332, 391, 447];
pub const ROOT_IDS: [&str; ROOT_ROW_COUNT] = [
    "",
    "hair",
    "dresses",
    "outerwear",
    "tops",
    "bottoms",
    "socks",
    "shoes",
    "accessories",
    "makeup",
];
pub const EXPANDED_MAKEUP_OFFSET: i32 = 693;
pub const ACCESSORIES_VIEWPORT_HEIGHT: i32 = EXPANDED_MAKEUP_OFFSET - ROOT_OFFSETS[8];
pub const EXPANDED_MAKEUP_MIDPOINT: i32 =
    (ROOT_OFFSETS[ROOT_ROW_COUNT - 1] + EXPANDED_MAKEUP_OFFSET) / 2;

pub const LAYOUT_ANCHOR_TOLERANCE: i32 = 2;
pub const LAYOUT_PROBE_RADIUS: i32 = 3;

pub const CHILD_LIST_PROBE_HEIGHT: i32 = CHILD_ROW_STEP + 2 * CHILD_HALF_SIZE + LAYOUT_PROBE_RADIUS;
pub const ROOT_LAYOUT_MIN_Y: i32 =
    MENU_RECT[1] + ROOT_HALF_SIZE + SELECTION_BAND_HALF + LAYOUT_PROBE_RADIUS;
