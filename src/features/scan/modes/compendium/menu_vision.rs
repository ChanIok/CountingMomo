use crate::features::scan::modes::compendium::layout;
use crate::features::scan::modes::compendium::menu::{Catalog, Group, Icon, Match, RootLayout};
use crate::features::scan::types::BoxRect;
use crate::vision::ops::{
    gaussian_blur_f32, match_template_ccoeff_normed_f32, subtract_clamp_zero,
};
use crate::vision::{BgrImage, FloatImage, Point, Rect};

pub(super) const ROOT_ROW_COUNT: usize = 10;

pub(super) const MENU_RECT: BoxRect = [120, 57, 186, 485];
pub(super) const OUTER_SCROLL_POINT: [i32; 2] = [153, 84];

pub(super) const CHILD_ROW_STEP: i32 = 45;
const CHILD_SEARCH_X: [i32; 2] = [125, 181];
const CHILD_TOP_OFFSET: i32 = 29;
const CHILD_MIN_HEIGHT: i32 = 200;
const NEXT_PARENT_BOTTOM_INSET: i32 = 25;

pub(super) const ROOT_HALF_SIZE: i32 = 27;
pub(super) const CHILD_HALF_SIZE: i32 = 21;
const SELECTION_CORNER_INSET: i32 = 8;
const SELECTION_BAND_HALF: i32 = 5;
const SELECTION_CONTRAST_RADIUS: i32 = 3;

const ROOT_OFFSETS: [i32; ROOT_ROW_COUNT] = [-55, 0, 55, 110, 165, 220, 276, 332, 391, 447];
const ROOT_IDS: [&str; ROOT_ROW_COUNT] = [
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
const EXPANDED_MAKEUP_OFFSET: i32 = 693;
const ACCESSORIES_VIEWPORT_HEIGHT: i32 = EXPANDED_MAKEUP_OFFSET - ROOT_OFFSETS[8];
const EXPANDED_MAKEUP_MIDPOINT: i32 =
    (ROOT_OFFSETS[ROOT_ROW_COUNT - 1] + EXPANDED_MAKEUP_OFFSET) / 2;

pub(super) const LAYOUT_ANCHOR_TOLERANCE: i32 = 2;
const LAYOUT_PROBE_RADIUS: i32 = 3;

const CHILD_LIST_PROBE_HEIGHT: i32 = CHILD_ROW_STEP + 2 * CHILD_HALF_SIZE + LAYOUT_PROBE_RADIUS;
pub(super) const ROOT_LAYOUT_MIN_Y: i32 =
    MENU_RECT[1] + ROOT_HALF_SIZE + SELECTION_BAND_HALF + LAYOUT_PROBE_RADIUS;

const MATCH_THRESHOLD: f64 = 0.8;
const MATCH_MARGIN: f64 = 0.05;
const SELECTION_CONTRAST: f64 = 3.0;
const SIGNAL_SMOOTH_SIGMA: f64 = 0.8;
const SIGNAL_BLUR_SIGMA: f64 = 2.0;
const LAYOUT_HIGHLIGHT_CONTRAST: f64 = 20.0;
const LAYOUT_HIGHLIGHT_RATIO: f64 = 1.5;

pub fn gray_float(pixels: &BgrImage) -> FloatImage {
    pixels.to_gray().to_f32()
}

pub fn icon_signal(image: &BgrImage) -> FloatImage {
    let value = gray_float(image);
    let smoothed = gaussian_blur_f32(&value, SIGNAL_SMOOTH_SIGMA);
    let blurred = gaussian_blur_f32(&value, SIGNAL_BLUR_SIGMA);
    subtract_clamp_zero(&smoothed, &blurred)
}

pub(super) fn search_header_score(image: &BgrImage, template: &FloatImage) -> f64 {
    const TOLERANCE: i32 = 4;
    let area = Rect::new(
        905 - TOLERANCE,
        18 - TOLERANCE,
        template.width() as i32 + 2 * TOLERANCE,
        template.height() as i32 + 2 * TOLERANCE,
    );
    let query = icon_signal(&image.crop(area));
    match_template_ccoeff_normed_f32(&query, template)
        .min_max_loc()
        .max_val
}

pub(super) fn clothing_selection_border(image: &BgrImage) -> f32 {
    const STRIP_TOP: i32 = 54;
    const TOP_EDGE: i32 = 60;
    const BOTTOM_EDGE: i32 = 127;
    // Average over the middle of each frame edge, away from the glyph and the corner glow.
    let strip = Rect::new(26, STRIP_TOP, 64, 80);
    let value = gray_float(&image.crop(strip));
    let rows = value.reduce_avg_rows(Rect::new(0, 0, strip.width, strip.height));
    let edge = |y: i32| {
        let center = (y - STRIP_TOP) as usize;
        (center - 2..=center + 2)
            .map(|i| rows[i] - rows[i - 2].max(rows[i + 2]))
            .fold(0.0f32, f32::max)
    };
    edge(TOP_EDGE).min(edge(BOTTOM_EDGE))
}

pub fn locate(image: &BgrImage, icon: &Icon, bounds: &BoxRect, child: bool) -> Option<Match> {
    let query = icon_signal(&image.crop(layout::rect(bounds)));
    let width = icon.signal.width();
    let height = icon.signal.height();
    if query.width() < width || query.height() < height {
        return None;
    }

    let mut response = match_template_ccoeff_normed_f32(&query, &icon.signal);
    for v in response.as_mut_slice() {
        if !v.is_finite() {
            *v = -1.0;
        }
    }

    let first = response.min_max_loc();
    let score = first.max_val;
    let best = first.max_loc;

    let half_w = (width / 2) as i32;
    let half_h = (height / 2) as i32;
    let left = (best.x - half_w).max(0);
    let top = (best.y - half_h).max(0);
    let right = (best.x + half_w + 1).min(response.width() as i32);
    let bottom = (best.y + half_h + 1).min(response.height() as i32);
    response.fill_rect(Rect::new(left, top, right - left, bottom - top), -1.0);
    let second = response.min_max_loc().max_val;

    let point = Point::new(
        bounds[0] + best.x + icon.definition.size / 2,
        bounds[1] + best.y + icon.definition.size / 2,
    );
    let vertical = if child { *bounds } else { MENU_RECT };
    let half = if child {
        CHILD_HALF_SIZE
    } else {
        ROOT_HALF_SIZE
    };
    if score < MATCH_THRESHOLD
        || score - second < MATCH_MARGIN
        || point.y - half < vertical[1]
        || point.y + half >= vertical[3]
    {
        return None;
    }
    Some(Match { point })
}

pub fn contrast(image: &FloatImage, point: Point, child: bool) -> f64 {
    let half = if child {
        CHILD_HALF_SIZE
    } else {
        ROOT_HALF_SIZE
    };
    let span = half - SELECTION_CORNER_INSET;
    let band = 2 * SELECTION_BAND_HALF + 1;
    let radius = SELECTION_CONTRAST_RADIUS as usize;

    let edge = |values: Vec<f32>| -> f64 {
        let mut best = f64::NEG_INFINITY;
        for i in radius..(band as usize - radius) {
            let v =
                values[i] as f64 - (values[i - radius] as f64 + values[i + radius] as f64) * 0.5;
            if v > best {
                best = v;
            }
        }
        best
    };

    let top = edge(image.reduce_avg_rows(Rect::new(
        point.x - span,
        point.y - half - SELECTION_BAND_HALF,
        span * 2 + 1,
        band,
    )));
    let bottom = edge(image.reduce_avg_rows(Rect::new(
        point.x - span,
        point.y + half - SELECTION_BAND_HALF,
        span * 2 + 1,
        band,
    )));
    let left = edge(image.reduce_avg_cols(Rect::new(
        point.x - half - SELECTION_BAND_HALF,
        point.y - span,
        band,
        span * 2 + 1,
    )));
    let right = edge(image.reduce_avg_cols(Rect::new(
        point.x + half - SELECTION_BAND_HALF,
        point.y - span,
        band,
        span * 2 + 1,
    )));

    top.min(bottom).min(left).min(right)
}

pub fn highlight_signal(flat: &FloatImage, point: Point, child: bool) -> f64 {
    let half = if child {
        CHILD_HALF_SIZE
    } else {
        ROOT_HALF_SIZE
    };
    let top = MENU_RECT[1] + half + SELECTION_BAND_HALF;
    let bottom = MENU_RECT[3] - half - SELECTION_BAND_HALF;
    let mut best = f64::NEG_INFINITY;
    for dy in -LAYOUT_PROBE_RADIUS..=LAYOUT_PROBE_RADIUS {
        let y = point.y + dy;
        if y >= top && y < bottom {
            let value = contrast(flat, Point::new(point.x, y), child);
            if value > best {
                best = value;
            }
        }
    }
    best
}

pub fn find_icon<'a>(catalog: &'a Catalog, id: &str) -> Option<&'a Icon> {
    for group in &catalog.groups {
        if let Some(entry) = &group.entry
            && entry.definition.id == id
        {
            return Some(entry);
        }
        for icon in &group.categories {
            if icon.definition.id == id {
                return Some(icon);
            }
        }
    }
    None
}

pub fn find_group<'a>(catalog: &'a Catalog, id: &str) -> Option<&'a Group> {
    catalog.groups.iter().find(|g| g.definition.id == id)
}

pub fn root_row_of(id: &str) -> Option<usize> {
    ROOT_IDS.iter().position(|&entry| entry == id)
}

pub fn root_offset(row: usize, expanded: bool) -> i32 {
    if expanded && row == ROOT_ROW_COUNT - 1 {
        EXPANDED_MAKEUP_OFFSET
    } else {
        ROOT_OFFSETS[row]
    }
}

pub fn vote_origin(mut origins: Vec<i32>, min_anchors: usize) -> Option<i32> {
    if origins.len() < min_anchors {
        return None;
    }
    origins.sort_unstable();
    let median = origins[origins.len() / 2];
    let consistent = origins
        .iter()
        .filter(|&&value| (value - median).abs() <= LAYOUT_ANCHOR_TOLERANCE)
        .count();
    if consistent < min_anchors {
        None
    } else {
        Some(median)
    }
}

pub fn child_list_visible(group: &Group, image: &BgrImage, parent_y: i32) -> bool {
    let top = (parent_y + CHILD_TOP_OFFSET).max(MENU_RECT[1]);
    let viewport_bottom = parent_y + ACCESSORIES_VIEWPORT_HEIGHT
        - NEXT_PARENT_BOTTOM_INSET
        - group.definition.bottom_fade_inset;
    let bottom = viewport_bottom.min(MENU_RECT[3]);
    if bottom - top < CHILD_LIST_PROBE_HEIGHT {
        return false;
    }
    let area = [CHILD_SEARCH_X[0], top, CHILD_SEARCH_X[1], bottom];
    group
        .categories
        .iter()
        .any(|icon| locate(image, icon, &area, true).is_some())
}

pub fn infer_root_layout(
    catalog: &Catalog,
    image: &BgrImage,
    flat: &FloatImage,
) -> Option<RootLayout> {
    let mut anchors = Vec::new();
    for (row, &id) in ROOT_IDS.iter().enumerate().skip(1) {
        if let Some(icon) = find_icon(catalog, id)
            && let Some(matched) = locate(image, icon, &MENU_RECT, false)
        {
            anchors.push((row, matched.point.y));
        }
    }
    if anchors.is_empty() {
        return None;
    }

    let makeup_row = ROOT_ROW_COUNT - 1;
    let mut stable_origins = Vec::new();
    let mut makeup_y = None;
    for (row, y) in anchors {
        if row == makeup_row {
            makeup_y = Some(y);
        } else {
            stable_origins.push(y - ROOT_OFFSETS[row]);
        }
    }

    let accessories_row = root_row_of("accessories");
    let accessories = find_group(catalog, "accessories");
    let has_expanded_children = |candidate_origin: i32| -> bool {
        match (accessories, accessories_row) {
            (Some(group), Some(row)) => {
                child_list_visible(group, image, candidate_origin + ROOT_OFFSETS[row])
            }
            _ => false,
        }
    };

    let (origin, expanded) = if !stable_origins.is_empty() {
        let required = stable_origins.len().min(2);
        let origin = vote_origin(stable_origins, required)?;
        let mut expanded = has_expanded_children(origin);
        if !expanded && let Some(my) = makeup_y {
            expanded = my - origin > EXPANDED_MAKEUP_MIDPOINT;
        }
        (origin, expanded)
    } else {
        let my = makeup_y?;
        let expanded_origin = my - EXPANDED_MAKEUP_OFFSET;
        let expanded = has_expanded_children(expanded_origin);
        let origin = if expanded {
            expanded_origin
        } else {
            my - ROOT_OFFSETS[makeup_row]
        };
        (origin, expanded)
    };

    let mut points = [Point::default(); ROOT_ROW_COUNT];
    for (row, slot) in points.iter_mut().enumerate() {
        *slot = Point::new(OUTER_SCROLL_POINT[0], origin + root_offset(row, expanded));
    }

    let mut highlighted: i32 = -1;
    let mut best = f64::NEG_INFINITY;
    let mut second = f64::NEG_INFINITY;
    for (row, &pt) in points.iter().enumerate() {
        let value = highlight_signal(flat, pt, false);
        if value > best {
            second = best;
            best = value;
            highlighted = row as i32;
        } else if value > second {
            second = value;
        }
    }

    if highlighted < 0
        || best < LAYOUT_HIGHLIGHT_CONTRAST
        || best < second.max(0.0) * LAYOUT_HIGHLIGHT_RATIO
    {
        highlighted = -1;
    }

    Some(RootLayout {
        origin,
        expanded,
        highlighted,
        points,
    })
}

pub fn bounds(group: &Group, layout: &RootLayout) -> Option<BoxRect> {
    let Some(entry) = &group.entry else {
        return Some(MENU_RECT);
    };
    let row = root_row_of(entry.definition.id)?;
    let parent_y = layout.points[row].y;
    let mut bottom = if group.definition.id == "accessories" {
        if !layout.expanded {
            return None;
        }
        layout.points[ROOT_ROW_COUNT - 1].y - NEXT_PARENT_BOTTOM_INSET
    } else {
        let candidate = parent_y + group.definition.viewport_bottom_offset;
        if candidate > MENU_RECT[3] {
            return None;
        }
        candidate
    };
    bottom -= group.definition.bottom_fade_inset;
    if bottom - (parent_y + CHILD_TOP_OFFSET) < CHILD_MIN_HEIGHT {
        return None;
    }
    Some([
        CHILD_SEARCH_X[0],
        parent_y + CHILD_TOP_OFFSET,
        CHILD_SEARCH_X[1],
        bottom,
    ])
}

pub fn category_index(group: &Group, icon: &Icon) -> Option<usize> {
    group
        .categories
        .iter()
        .position(|item| item.definition.id == icon.definition.id)
}

pub fn child_origin(group: &Group, image: &BgrImage, area: &BoxRect) -> Option<i32> {
    let mut origins = Vec::new();
    for (i, icon) in group.categories.iter().enumerate() {
        if let Some(matched) = locate(image, icon, area, true) {
            origins.push(matched.point.y - (i as i32) * CHILD_ROW_STEP);
        }
    }
    if origins.is_empty() {
        return None;
    }
    let required = origins.len().min(2);
    vote_origin(origins, required)
}

pub fn target_point(
    group: &Group,
    icon: &Icon,
    image: &BgrImage,
    layout: &RootLayout,
    root: bool,
) -> Option<Point> {
    if group.entry.is_none() || root {
        let row = root_row_of(icon.definition.id)?;
        return Some(layout.points[row]);
    }
    let area = bounds(group, layout)?;
    let origin = child_origin(group, image, &area)?;
    let index = category_index(group, icon)?;
    Some(Point::new(
        OUTER_SCROLL_POINT[0],
        origin + (index as i32) * CHILD_ROW_STEP,
    ))
}

pub fn selected(
    catalog: &Catalog,
    group: &Group,
    icon: &Icon,
    image: &BgrImage,
    root: bool,
) -> bool {
    let flat = gray_float(image);
    let Some(layout) = infer_root_layout(catalog, image, &flat) else {
        return false;
    };
    if group.entry.is_none() || root {
        let Some(row) = root_row_of(icon.definition.id) else {
            return false;
        };
        return layout.highlighted == row as i32;
    }
    let Some(area) = bounds(group, &layout) else {
        return false;
    };
    let Some(point) = target_point(group, icon, image, &layout, false) else {
        return false;
    };
    if point.y - CHILD_HALF_SIZE < area[1] || point.y + CHILD_HALF_SIZE >= area[3] {
        return false;
    }
    highlight_signal(&flat, point, true) >= SELECTION_CONTRAST
}

pub fn notches_for(distance: i32, rate: f64, limit: i32) -> i32 {
    ((distance as f64 / rate).ceil() as i32).clamp(1, limit)
}
