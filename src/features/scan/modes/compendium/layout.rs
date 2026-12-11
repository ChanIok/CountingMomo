use crate::features::scan::types::BoxRect;
use crate::vision::Rect;

#[derive(Debug, Clone, Copy)]
pub struct Layout {
    pub reference_size: [i32; 2],
    pub stability_rect: BoxRect,
    pub columns: [i32; 3],
    pub columns_without_scrollbar: [i32; 3],
    pub first_row_y: i32,
    pub row_step: i32,
    pub card_size: [i32; 2],
    pub safe_y: [i32; 2],
    pub scrolled_safe_top: i32,
    pub bottom_safe_y: i32,
    pub scroll_rect: BoxRect,
    pub name_tracking_rect: BoxRect,
}

const LAYOUT: Layout = Layout {
    reference_size: [960, 3840],
    stability_rect: [120, 0, 960, 3840],
    columns: [203, 446, 689],
    columns_without_scrollbar: [203, 448, 693],
    first_row_y: 105,
    row_step: 88,
    card_size: [217, 73],
    safe_y: [100, 3613],
    scrolled_safe_top: 360,
    bottom_safe_y: 3790,
    scroll_rect: [203, 200, 932, 3613],
    name_tracking_rect: [90, 4, 190, 24],
};

pub fn get_layout() -> &'static Layout {
    &LAYOUT
}

pub const fn rect(bounds: &BoxRect) -> Rect {
    Rect::from_box(*bounds)
}
