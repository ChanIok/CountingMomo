use crate::core::{Error, error, with_detail};
use crate::features::scan::modes::compendium::layout::{self, Layout};
use crate::features::scan::types::BoxRect;
use crate::utils::image;
use crate::vision::ops::match_template_ccoeff_normed_u8;
use crate::vision::{BgrImage, GrayImage, Rect};

#[derive(Debug, Clone, Default)]
pub struct Sample {
    pub column: i32,
    pub owned: i32,
    pub hidden: bool,
    pub name: GrayImage,
}

#[derive(Debug, Clone, Default)]
pub struct Row {
    pub y: i32,
    pub cards: Vec<Sample>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct BottomResult {
    pub at_bottom: bool,
    #[allow(dead_code)]
    pub clear_fraction: f64,
    #[allow(dead_code)]
    pub contrast_median: f64,
}

#[derive(Debug, Clone, Default)]
pub struct Page {
    pub rows: Vec<Row>,
    pub phase: i32,
    pub bottom: BottomResult,
    pub single_page: bool,
}

#[derive(Debug, Clone, Default)]
pub struct AnchorTemplate {
    pub row: i32,
    pub column: i32,
    pub pixels: GrayImage,
}

#[derive(Debug, Clone, Default)]
pub struct Anchor {
    pub y: i32,
    pub span_rows: i32,
    pub templates: Vec<AnchorTemplate>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct AnchorMatch {
    pub valid: bool,
    pub displacement: i32,
}

#[derive(Default)]
pub struct PageTemplates {
    pub hidden_question: GrayImage,
}

const SHELL_LEFT_OUTER: BoxRect = [-5, 10, -2, 63];
const SHELL_LEFT_INNER: BoxRect = [2, 10, 5, 63];
const SHELL_TOP_OUTER: BoxRect = [12, -5, 72, -2];
const SHELL_TOP_INNER: BoxRect = [12, 2, 72, 5];
const SHELL_MIN_CONTRAST: f64 = 20.0;

const CORNER_RECT: BoxRect = [6, 6, 14, 14];
const CORNER_LOW_QUANTILE: f64 = 0.1;
const CORNER_HIGH_QUANTILE: f64 = 0.95;
const OWNED_MIN_CONTRAST: f64 = 135.0;
const UNOWNED_MIN_CONTRAST: f64 = 70.0;
const UNOWNED_MAX_CONTRAST: f64 = 120.0;

const HIDDEN_SEARCH_RECT: BoxRect = [26, 21, 48, 55];
const HIDDEN_MIN_SCORE: f64 = 0.9;
const CONTENT_MIN_DEVIATION: f64 = 3.0;

const SCROLLBAR_PRESENCE_BANDS: [BoxRect; 3] = [
    [935, 200, 937, 3500],
    [931, 200, 934, 3500],
    [938, 200, 941, 3500],
];
const SCROLLBAR_PRESENCE_MIN_CONTRAST: f64 = 20.0;

const SCROLLBAR_BOTTOM_BANDS: [BoxRect; 3] = [
    [932, 3720, 937, 3776],
    [924, 3720, 929, 3776],
    [940, 3720, 945, 3776],
];
const SCROLLBAR_BOTTOM_MIN_CONTRAST: f64 = 25.0;
const SCROLLBAR_BOTTOM_MIN_CLEAR_FRACTION: f64 = 0.9;

const MAX_ANCHOR_ROWS: usize = 3;
const ANCHOR_MIN_SCORE: f64 = 0.9;
const ANCHOR_MIN_SAMPLE_SCORE: f64 = 0.8;
const ANCHOR_MIN_MARGIN: f64 = 0.05;

fn quantile_sorted(values: &[f32], fraction: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let position = fraction * (values.len() - 1) as f64;
    let lower = position as usize;
    let upper = (lower + 1).min(values.len() - 1);
    values[lower] as f64 + (values[upper] as f64 - values[lower] as f64) * (position - lower as f64)
}

fn quantile(mut values: Vec<f32>, fraction: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(f32::total_cmp);
    quantile_sorted(&values, fraction)
}

const fn shifted(bounds: BoxRect, x: i32, y: i32) -> BoxRect {
    [bounds[0] + x, bounds[1] + y, bounds[2] + x, bounds[3] + y]
}

fn median_luma(gray: &GrayImage, bounds: BoxRect) -> f64 {
    quantile(gray.sample_f32(layout::rect(&bounds)), 0.5)
}

fn shell_edge_present(gray: &GrayImage, x: i32, y: i32, outer: BoxRect, inner: BoxRect) -> bool {
    median_luma(gray, shifted(outer, x, y)) - median_luma(gray, shifted(inner, x, y))
        >= SHELL_MIN_CONTRAST
}

fn corner_contrast(gray: &GrayImage, x: i32, y: i32) -> f64 {
    let mut pixels = gray.sample_f32(layout::rect(&shifted(CORNER_RECT, x, y)));
    if pixels.is_empty() {
        return 0.0;
    }
    pixels.sort_by(f32::total_cmp);
    quantile_sorted(&pixels, CORNER_HIGH_QUANTILE) - quantile_sorted(&pixels, CORNER_LOW_QUANTILE)
}

const HIDDEN_QUESTION_PNG: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/resources/compendium/hidden_question.png"
));

fn load_template(bytes: &[u8], name: &str, search_rect: BoxRect) -> Result<GrayImage, Error> {
    let img = image::load_memory(bytes, name)?;
    let area = layout::rect(&search_rect);
    if img.width() as i32 > area.width || img.height() as i32 > area.height {
        return Err(with_detail(
            error("error.app.corrupted"),
            format!("template_too_large: {name}"),
        ));
    }
    let gray = img.to_gray();
    let (_, deviation) = gray.mean_std_dev();
    if deviation < CONTENT_MIN_DEVIATION {
        return Err(with_detail(
            error("error.app.corrupted"),
            format!("empty_template: {name}"),
        ));
    }
    Ok(gray)
}

fn scrollbar_visible(img: &BgrImage) -> bool {
    let rects = [
        layout::rect(&SCROLLBAR_PRESENCE_BANDS[0]),
        layout::rect(&SCROLLBAR_PRESENCE_BANDS[1]),
        layout::rect(&SCROLLBAR_PRESENCE_BANDS[2]),
    ];
    let rows = rects[0].height as usize;
    let mut contrasts = Vec::with_capacity(rows);
    for y in 0..rows {
        let m0 = img.row_mean_bgr_avg(rects[0], y);
        let m1 = img.row_mean_bgr_avg(rects[1], y);
        let m2 = img.row_mean_bgr_avg(rects[2], y);
        let contrast = (m0 - (m1 + m2) * 0.5).abs();
        contrasts.push(contrast as f32);
    }
    quantile(contrasts, 0.5) >= SCROLLBAR_PRESENCE_MIN_CONTRAST
}

pub fn load_templates() -> Result<PageTemplates, Error> {
    let hidden_question = load_template(
        HIDDEN_QUESTION_PNG,
        "hidden_question.png",
        HIDDEN_SEARCH_RECT,
    )?;
    Ok(PageTemplates { hidden_question })
}

pub fn detect_bottom(img: &BgrImage) -> BottomResult {
    let rects = [
        layout::rect(&SCROLLBAR_BOTTOM_BANDS[0]),
        layout::rect(&SCROLLBAR_BOTTOM_BANDS[1]),
        layout::rect(&SCROLLBAR_BOTTOM_BANDS[2]),
    ];
    let rows = rects[0].height as usize;
    let mut contrasts = Vec::with_capacity(rows);
    let mut clear = 0usize;
    for y in 0..rows {
        let m0 = img.row_mean_bgr_avg(rects[0], y);
        let m1 = img.row_mean_bgr_avg(rects[1], y);
        let m2 = img.row_mean_bgr_avg(rects[2], y);
        let contrast = m0 - (m1 + m2) * 0.5;
        contrasts.push(contrast as f32);
        if contrast >= SCROLLBAR_BOTTOM_MIN_CONTRAST {
            clear += 1;
        }
    }
    let fraction = clear as f64 / contrasts.len() as f64;
    BottomResult {
        at_bottom: fraction >= SCROLLBAR_BOTTOM_MIN_CLEAR_FRACTION,
        clear_fraction: fraction,
        contrast_median: quantile(contrasts, 0.5),
    }
}

pub fn read_page(
    img: &BgrImage,
    layout: &Layout,
    templates: &PageTemplates,
    phase: i32,
    first_page: bool,
    bottom: BottomResult,
) -> Result<Page, Error> {
    if img.width() as i32 != layout.reference_size[0]
        || img.height() as i32 != layout.reference_size[1]
    {
        return Err(with_detail(
            error("error.scan.interrupted"),
            format!(
                "capture_size_mismatch: {}x{} != {}x{}",
                img.width(),
                img.height(),
                layout.reference_size[0],
                layout.reference_size[1]
            ),
        ));
    }

    let single_page = first_page && !bottom.at_bottom && !scrollbar_visible(img);
    let columns = if single_page {
        &layout.columns_without_scrollbar
    } else {
        &layout.columns
    };
    let gray = img.to_gray();

    let readable_top = if first_page {
        layout.safe_y[0]
    } else {
        layout.scrolled_safe_top
    };
    let readable_bottom = if bottom.at_bottom || single_page {
        layout.bottom_safe_y
    } else {
        layout.safe_y[1]
    };

    let row_step = layout.row_step;
    let card_height = layout.card_size[1];
    let phase = phase.rem_euclid(row_step);
    let first_row_y =
        phase + (((readable_top - phase) as f64 / row_step as f64).ceil() as i32) * row_step;

    let mut rows = Vec::new();
    let mut empty_tail = false;
    let mut y = first_row_y;
    while y + card_height <= readable_bottom {
        let mut row = Row {
            y,
            cards: Vec::new(),
        };
        for (col_idx, &x) in columns.iter().enumerate() {
            let column = (col_idx + 1) as i32;
            let left_edge = shell_edge_present(&gray, x, y, SHELL_LEFT_OUTER, SHELL_LEFT_INNER);
            let top_edge = shell_edge_present(&gray, x, y, SHELL_TOP_OUTER, SHELL_TOP_INNER);
            if left_edge != top_edge {
                return Err(with_detail(
                    error("error.scan.interrupted"),
                    format!("card_not_ready y={y} col={column}"),
                ));
            }
            if !left_edge {
                if !bottom.at_bottom && !single_page {
                    return Err(with_detail(
                        error("error.scan.interrupted"),
                        format!("card_missing y={y} col={column}"),
                    ));
                }
                empty_tail = true;
                continue;
            }
            if empty_tail {
                return Err(with_detail(
                    error("error.scan.interrupted"),
                    format!("gap_in_grid y={y} col={column}"),
                ));
            }

            let name = gray.crop(layout::rect(&shifted(layout.name_tracking_rect, x, y)));
            let contrast = corner_contrast(&gray, x, y);
            let is_owned = contrast >= OWNED_MIN_CONTRAST;
            let is_unowned = (UNOWNED_MIN_CONTRAST..=UNOWNED_MAX_CONTRAST).contains(&contrast);

            let (owned, hidden) = if is_owned || is_unowned {
                let (_, deviation) = name.mean_std_dev();
                if deviation < CONTENT_MIN_DEVIATION {
                    return Err(with_detail(
                        error("error.scan.interrupted"),
                        format!("content_not_ready y={y} col={column}"),
                    ));
                }
                (if is_owned { 1 } else { 0 }, false)
            } else {
                let question = gray.crop(layout::rect(&shifted(HIDDEN_SEARCH_RECT, x, y)));
                let response =
                    match_template_ccoeff_normed_u8(&question, &templates.hidden_question);
                let score = response.min_max_loc().max_val;
                if !score.is_finite() || score < HIDDEN_MIN_SCORE {
                    return Err(with_detail(
                        error("error.scan.interrupted"),
                        format!("ownership_not_ready y={y} col={column} contrast={contrast:.1}"),
                    ));
                }
                (0, true)
            };

            row.cards.push(Sample {
                column,
                owned,
                hidden,
                name,
            });
        }
        if !row.cards.is_empty() {
            rows.push(row);
        }
        y += row_step;
    }

    if rows.is_empty() {
        return Err(with_detail(
            error("error.scan.interrupted"),
            "no_readable_rows",
        ));
    }

    Ok(Page {
        rows,
        phase,
        bottom,
        single_page,
    })
}

pub fn make_anchor(page: &Page, layout: &Layout, overlap_rows: usize) -> Result<Anchor, Error> {
    if overlap_rows < 2 || page.rows.len() < overlap_rows {
        return Err(with_detail(
            error("error.scan.interrupted"),
            "not_enough_anchor_rows",
        ));
    }
    let start = page.rows.len() - overlap_rows;
    let span_rows = MAX_ANCHOR_ROWS.min(overlap_rows);
    let mut templates = Vec::new();
    for (offset, row) in page.rows[start..start + span_rows].iter().enumerate() {
        if row.cards.len() != layout.columns.len() {
            return Err(with_detail(
                error("error.scan.interrupted"),
                "gap_in_anchor_row",
            ));
        }
        for card in &row.cards {
            if !card.hidden {
                templates.push(AnchorTemplate {
                    row: offset as i32,
                    column: card.column - 1,
                    pixels: card.name.clone(),
                });
            }
        }
    }
    if templates.is_empty() {
        return Err(with_detail(error("error.scan.interrupted"), "no_anchors"));
    }
    Ok(Anchor {
        y: page.rows[start].y,
        span_rows: span_rows as i32,
        templates,
    })
}

pub fn locate_anchor(
    img: &BgrImage,
    anchor: &Anchor,
    layout: &Layout,
    at_bottom: bool,
) -> AnchorMatch {
    let gray = img.to_gray();
    let top = layout.scrolled_safe_top;
    let bottom = if at_bottom {
        layout.bottom_safe_y
    } else {
        layout.safe_y[1]
    };
    let last = bottom - layout.card_size[1] - (anchor.span_rows - 1) * layout.row_step;
    if last < top {
        return AnchorMatch::default();
    }

    let range_len = (last - top + 1) as usize;
    let sample_count = anchor.templates.len();
    let mut raw_scores: Vec<Vec<f32>> = Vec::with_capacity(sample_count);

    for sample in &anchor.templates {
        let name = &sample.pixels;
        let left = layout.columns[sample.column as usize] + layout.name_tracking_rect[0];
        let offset = layout.name_tracking_rect[1] + sample.row * layout.row_step;
        let band = gray.crop(Rect::new(
            left,
            top + offset,
            name.width() as i32,
            (range_len - 1 + name.height()) as i32,
        ));
        let response = match_template_ccoeff_normed_u8(&band, name);
        let mut row_scores = Vec::with_capacity(range_len);
        for y in 0..range_len {
            let v = response.get(0, y);
            row_scores.push(if v.is_finite() { v } else { -1.0 });
        }
        raw_scores.push(row_scores);
    }

    let mut best_x = 0usize;
    let mut best_raw = f64::NEG_INFINITY;
    for i in 0..range_len {
        let sum: f64 = raw_scores.iter().map(|r| r[i] as f64).sum();
        let avg = sum / sample_count as f64;
        if avg > best_raw {
            best_raw = avg;
            best_x = i;
        }
    }

    let mut scores = raw_scores.clone();
    for (row_idx, aligned) in scores.iter_mut().enumerate() {
        let raw = &raw_scores[row_idx];
        for i in 0..range_len {
            if i > 0 && raw[i - 1] > aligned[i] {
                aligned[i] = raw[i - 1];
            }
            if i + 1 < range_len && raw[i + 1] > aligned[i] {
                aligned[i] = raw[i + 1];
            }
        }
    }

    let mut average = vec![0.0f64; range_len];
    for i in 0..range_len {
        let sum: f64 = scores.iter().map(|r| r[i] as f64).sum();
        average[i] = sum / sample_count as f64;
    }

    let score = average[best_x];
    let weakest = scores
        .iter()
        .map(|r| r[best_x] as f64)
        .fold(f64::INFINITY, f64::min);

    let mut runner_up_score = -1.0f64;
    let half_step = (layout.row_step / 2) as isize;
    for (i, &avg) in average.iter().enumerate() {
        if (i as isize - best_x as isize).abs() > half_step && avg > runner_up_score {
            runner_up_score = avg;
        }
    }

    let y = top + best_x as i32;
    AnchorMatch {
        valid: score >= ANCHOR_MIN_SCORE
            && weakest >= ANCHOR_MIN_SAMPLE_SCORE
            && score - runner_up_score >= ANCHOR_MIN_MARGIN,
        displacement: anchor.y - y,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::apartment::Apartment;

    #[test]
    fn load_real_hidden_question_template() {
        let _apartment = Apartment::init_mta().expect("WinRT MTA init");
        let templates = load_templates().expect("failed to load embedded hidden_question.png");
        assert!(!templates.hidden_question.is_empty());
        let (_, dev) = templates.hidden_question.mean_std_dev();
        assert!(dev >= CONTENT_MIN_DEVIATION);
    }

    #[test]
    fn locate_anchor_detects_exact_scroll_displacement() {
        let layout = layout::get_layout();
        let w = layout.reference_size[0] as usize;
        let h = layout.reference_size[1] as usize;
        let mut raw = vec![180u8; w * h * 3];

        let anchor_y = 2000i32;
        let displacement = 528i32;
        let target_y = anchor_y - displacement;
        let name_w = (layout.name_tracking_rect[2] - layout.name_tracking_rect[0]) as usize;
        let name_h = (layout.name_tracking_rect[3] - layout.name_tracking_rect[1]) as usize;

        let mut templates = Vec::new();
        for row in 0..2i32 {
            for col in 0..3i32 {
                let left = (layout.columns[col as usize] + layout.name_tracking_rect[0]) as usize;
                let top =
                    (target_y + layout.name_tracking_rect[1] + row * layout.row_step) as usize;
                let mut patch = vec![0u8; name_w * name_h];
                for dy in 0..name_h {
                    for dx in 0..name_w {
                        let seed = (row as usize * 3 + col as usize + 1) * 37;
                        let lum = (((dx * dx * 11 + dy * dy * 29 + dx * dy * 7 + seed * (dx + 3))
                            % 200)
                            + 20) as u8;
                        patch[dy * name_w + dx] = lum;
                        let dst = ((top + dy) * w + (left + dx)) * 3;
                        raw[dst] = lum;
                        raw[dst + 1] = lum;
                        raw[dst + 2] = lum;
                    }
                }
                templates.push(AnchorTemplate {
                    row,
                    column: col,
                    pixels: GrayImage::from_raw(name_w, name_h, patch),
                });
            }
        }

        let img = BgrImage::from_raw(w, h, raw);
        let anchor = Anchor {
            y: anchor_y,
            span_rows: 2,
            templates,
        };
        let matched = locate_anchor(&img, &anchor, layout, false);
        assert!(matched.valid, "anchor should match with high confidence");
        assert_eq!(matched.displacement, displacement);
    }
}
