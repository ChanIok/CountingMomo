use std::collections::{BTreeMap, HashMap};

use crate::features::catalog::{
    ASCII_FAMILY_COUNT, CourseBookEntry, CourseThemeEntry, ProportionalGlyph, ScanCatalog,
    extract_soft_ink, read_proportional_ascii,
};
use crate::features::scan::shared::UiTransform;
use crate::vision::BgrImage;

/// Minimum normalized gain from `read_proportional_ascii` to accept an entrance percentage reading.
const MIN_PERCENT_SCORE: f32 = 0.35;

/// Score above which the tight pill-interior crop is trusted without consulting the wider fallback.
const HIGH_CONFIDENCE_SCORE: f32 = 0.72;

/// Small tie-breaker favoring the tight pill-interior crop when both crops score closely.
const TIGHT_CROP_BONUS: f32 = 0.02;

/// Progress pill background rectangles `[x0, y0, x1, y1]` in centered 1920x1080 reference space.
const BOOK1_PILL_BOXES: [[f64; 4]; 5] = [
    [693.97, 886.35, 774.07, 947.55],
    [985.09, 843.35, 1065.19, 904.55],
    [1264.46, 720.97, 1344.56, 782.17],
    [1451.51, 476.88, 1531.61, 538.08],
    [1585.81, 215.49, 1665.91, 276.69],
];

const BOOK4_PILL_BOXES: [[f64; 4]; 5] = [
    [684.84, 908.29, 764.04, 965.89],
    [975.35, 847.88, 1054.55, 905.48],
    [1247.35, 719.88, 1326.55, 777.48],
    [1439.35, 503.88, 1518.55, 561.48],
    [1575.35, 243.88, 1654.55, 301.48],
];

const BOOK5_PILL_BOXES: [[f64; 4]; 5] = [
    [719.80, 899.70, 781.00, 960.90],
    [1010.30, 859.03, 1071.50, 920.23],
    [1268.30, 739.70, 1329.50, 800.90],
    [1474.30, 515.03, 1535.50, 576.23],
    [1610.30, 255.03, 1671.50, 316.23],
];

const SPECIAL_PILL_BOXES: [[f64; 4]; 2] = [
    [569.60, 557.60, 652.80, 621.60],
    [1100.00, 557.60, 1183.20, 621.60],
];

/// Background and foreground RGB pairs for each entrance progress pill style.
const BOOK1_BG_RGB: [f32; 3] = [57.0, 104.0, 103.0];
const BOOK1_FG_RGB: [f32; 3] = [255.0, 214.0, 134.0];

const BOOK2_BG_RGB: [f32; 3] = [156.0, 111.0, 192.0];
const BOOK3_BG_RGB: [f32; 3] = [123.0, 114.0, 35.0];
const SPECIAL_FG_RGB: [f32; 3] = [255.0, 223.0, 132.0];

const BOOK4_BG_RGB: [f32; 3] = [255.0, 206.0, 102.0];
const BOOK4_FG_RGB: [f32; 3] = [157.0, 62.0, 33.0];

const BOOK5_BG_RGB: [f32; 3] = [246.0, 199.0, 94.0];
const BOOK5_FG_RGB: [f32; 3] = [136.0, 81.0, 43.0];

const BOOK1_SCALES: &[f64] = &[1.0, 1.06];
const BOOK4_SCALES: &[f64] = &[1.0, 1.07];
const BOOK5_SCALES: &[f64] = &[1.0, 1.13];
const SPECIAL_SCALES: &[f64] = &[1.0, 1.08, 1.16, 1.20];

const ZERO_Y_OFFSET: &[f64] = &[0.0];
const BOOK1_Y_OFFSETS: &[f64] = &[-6.0, 0.0, 6.0];

pub(super) fn entrance_pill_box(
    ach_id: u8,
    is_special: bool,
    slot_index: u8,
    special_index: u8,
) -> Option<[f64; 4]> {
    if is_special {
        return SPECIAL_PILL_BOXES.get(usize::from(special_index)).copied();
    }
    let slot = usize::from(slot_index);
    match ach_id {
        1 => BOOK1_PILL_BOXES.get(slot).copied(),
        4 => BOOK4_PILL_BOXES.get(slot).copied(),
        5 => BOOK5_PILL_BOXES.get(slot).copied(),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct BadgePercent {
    pub value: u8,
    pub score: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ScannedCourseTask {
    pub obfs_task_id: u32,
    pub completed_stage: u8,
    pub claimed_stage: u8,
}

struct PillSpec<'a> {
    tight_rect: [f64; 4],
    wide_rect: Option<[f64; 4]>,
    y_offsets: &'static [f64],
    bg_rgb: [f32; 3],
    fg_rgb: [f32; 3],
    scales: &'static [f64],
    glyphs: &'a [Vec<ProportionalGlyph>; ASCII_FAMILY_COUNT],
}

fn pill_spec<'a>(
    catalog: &'a ScanCatalog,
    book: &CourseBookEntry,
    theme: &CourseThemeEntry,
) -> Option<PillSpec<'a>> {
    if book.themes.len() == 1 {
        let sp = usize::from(book.special_index);
        let [x0, y0, x1, _y1] = *SPECIAL_PILL_BOXES.get(sp)?;
        let bg_rgb = match book.ach_id {
            2 => BOOK2_BG_RGB,
            3 => BOOK3_BG_RGB,
            _ => return None,
        };
        return Some(PillSpec {
            tight_rect: [x0 + 4.0, y0 + 16.0, x1 - 4.0, y0 + 50.0],
            wide_rect: None,
            y_offsets: ZERO_Y_OFFSET,
            bg_rgb,
            fg_rgb: SPECIAL_FG_RGB,
            scales: SPECIAL_SCALES,
            glyphs: &catalog.course_pct_24_glyphs,
        });
    }

    let slot = usize::from(theme.slot_index);
    match book.ach_id {
        1 => {
            let [x0, y0, x1, _y1] = *BOOK1_PILL_BOXES.get(slot)?;
            Some(PillSpec {
                tight_rect: [x0 + 4.0, y0 + 14.0, x1 - 9.0, y0 + 45.0],
                wide_rect: Some([x0 - 2.0, y0 + 14.0, x1 + 6.0, y0 + 45.0]),
                y_offsets: BOOK1_Y_OFFSETS,
                bg_rgb: BOOK1_BG_RGB,
                fg_rgb: BOOK1_FG_RGB,
                scales: BOOK1_SCALES,
                glyphs: &catalog.course_pct_cu_glyphs,
            })
        }
        4 => {
            let [x0, y0, x1, _y1] = *BOOK4_PILL_BOXES.get(slot)?;
            Some(PillSpec {
                tight_rect: [x0 + 5.0, y0 + 18.0, x1 - 9.0, y0 + 47.0],
                wide_rect: Some([x0 + 2.0, y0 + 17.0, x1 - 6.0, y0 + 48.0]),
                y_offsets: ZERO_Y_OFFSET,
                bg_rgb: BOOK4_BG_RGB,
                fg_rgb: BOOK4_FG_RGB,
                scales: BOOK4_SCALES,
                glyphs: &catalog.course_pct_18_glyphs,
            })
        }
        5 => {
            let [x0, y0, x1, _y1] = *BOOK5_PILL_BOXES.get(slot)?;
            Some(PillSpec {
                tight_rect: [x0 + 1.0, y0 + 18.0, x1 - 1.0, y0 + 44.0],
                wide_rect: Some([x0 - 3.0, y0 + 16.0, x1 + 3.0, y0 + 46.0]),
                y_offsets: ZERO_Y_OFFSET,
                bg_rgb: BOOK5_BG_RGB,
                fg_rgb: BOOK5_FG_RGB,
                scales: BOOK5_SCALES,
                glyphs: &catalog.course_pct_18_glyphs,
            })
        }
        _ => None,
    }
}

fn parse_percent_text(text: &str) -> Option<u8> {
    let digits = text.strip_suffix('%')?;
    if digits.is_empty() || digits.len() > 3 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if digits.len() > 1 && digits.starts_with('0') {
        return None;
    }
    let value: u16 = digits.parse().ok()?;
    (value <= 100).then_some(value as u8)
}

/// Suppress vertical medallion-rim columns near the left/right edges of wide pill crops:
/// unlike interior glyphs (`0..9`, `%`), an overlapping circular badge rim cuts continuously
/// through both the top and bottom border rows of the crop window.
fn suppress_vertical_rim_ink(ink: &mut [u8], w: usize, h: usize) {
    if w < 16 || h < 10 {
        return;
    }
    let left_band = 6.min(w / 4);
    let right_start = w.saturating_sub(18.min(w / 3));
    for x in (0..left_band).chain(right_start..w) {
        let top_hit = (0..3).any(|y| ink[y * w + x] >= 72);
        let bot_hit = (h - 3..h).any(|y| ink[y * w + x] >= 72);
        if top_hit && bot_hit {
            for y in 0..3 {
                ink[y * w + x] = 0;
            }
            for y in h - 3..h {
                ink[y * w + x] = 0;
            }
        }
    }
}

fn read_percent_in_rect(
    bgr: &BgrImage,
    ui: &UiTransform,
    base_rect: [f64; 4],
    spec: &PillSpec<'_>,
    trim_vertical_rim: bool,
) -> Option<BadgePercent> {
    let sw = bgr.width() as i32;
    let sh = bgr.height() as i32;
    if sw <= 0 || sh <= 0 || ui.scale <= 0.0 {
        return None;
    }

    let mut best: Option<BadgePercent> = None;
    for &dy in spec.y_offsets {
        let design_rect = [
            base_rect[0],
            base_rect[1] + dy,
            base_rect[2],
            base_rect[3] + dy,
        ];
        let left = (ui.px(design_rect[0] + ui.center_dx).floor() as i32).clamp(0, sw);
        let top = (ui.py(design_rect[1] + ui.center_dy).floor() as i32).clamp(0, sh);
        let right = (ui.px(design_rect[2] + ui.center_dx).ceil() as i32).clamp(left, sw);
        let bottom = (ui.py(design_rect[3] + ui.center_dy).ceil() as i32).clamp(top, sh);
        if right <= left + 4 || bottom <= top + 4 {
            continue;
        }

        let design_w = f64::from(right - left) / ui.scale;
        let design_h = f64::from(bottom - top) / ui.scale;
        let pixel_rect = [left, top, right, bottom];

        for &glyph_scale in spec.scales {
            let out_w = (design_w * glyph_scale).round().max(1.0) as usize;
            let out_h = (design_h * glyph_scale).round().max(1.0) as usize;
            let mut ink = extract_soft_ink(bgr, pixel_rect, spec.bg_rgb, spec.fg_rgb, out_w, out_h);
            if trim_vertical_rim {
                suppress_vertical_rim_ink(&mut ink, out_w, out_h);
            }

            for glyphs in spec.glyphs {
                if glyphs.is_empty() {
                    continue;
                }
                let Some((text, score)) =
                    read_proportional_ascii(&ink, out_w, out_h, glyphs, "0123456789%")
                else {
                    continue;
                };
                if score < MIN_PERCENT_SCORE {
                    continue;
                }
                let Some(value) = parse_percent_text(&text) else {
                    continue;
                };
                if best.is_none_or(|prev| score > prev.score) {
                    best = Some(BadgePercent { value, score });
                }
            }
        }
    }
    best
}

/// Read the displayed `0%..100%` progress pill for an entrance theme badge before clicking it.
pub(super) fn read_theme_badge_percent(
    bgr: &BgrImage,
    ui: &UiTransform,
    catalog: &ScanCatalog,
    book: &CourseBookEntry,
    theme: &CourseThemeEntry,
) -> Option<BadgePercent> {
    if bgr.is_empty() {
        return None;
    }
    let spec = pill_spec(catalog, book, theme)?;

    let tight = read_percent_in_rect(bgr, ui, spec.tight_rect, &spec, false);
    if let Some(hit) = tight
        && hit.score >= HIGH_CONFIDENCE_SCORE
    {
        return Some(hit);
    }

    let Some(wide_rect) = spec.wide_rect else {
        return tight;
    };
    let wide = read_percent_in_rect(bgr, ui, wide_rect, &spec, true);

    match (tight, wide) {
        (Some(t), Some(w)) => {
            if w.score > t.score + TIGHT_CROP_BONUS {
                Some(w)
            } else {
                Some(t)
            }
        }
        (Some(t), None) => Some(t),
        (None, Some(w)) => Some(w),
        (None, None) => None,
    }
}

/// Compute the expected entrance progress percentage (`0..=100`) from observed task entries.
/// Fully hidden tasks with `completed_stage == 0` are excluded from both numerator and denominator,
/// while unclaimed stage pins reveal hidden tasks into the denominator without adding unclaimed
/// points/stages to the numerator. Books with non-zero point totals score by claimed points;
/// zero-point special books score by claimed stage count.
pub(super) fn compute_theme_percent(theme: &CourseThemeEntry, entries: &[ScannedCourseTask]) -> u8 {
    let mut stage_by_task: HashMap<u32, (u8, u8)> = HashMap::with_capacity(entries.len());
    for entry in entries {
        stage_by_task
            .entry(entry.obfs_task_id)
            .and_modify(|cur| {
                cur.0 = cur.0.max(entry.completed_stage);
                cur.1 = cur.1.max(entry.claimed_stage);
            })
            .or_insert((entry.completed_stage, entry.claimed_stage));
    }

    let mut earned_points = 0u64;
    let mut total_points = 0u64;
    let mut earned_stages = 0u64;
    let mut total_stages = 0u64;

    for story in &theme.stories {
        for task in &story.tasks {
            let (raw_completed, raw_claimed) = stage_by_task
                .get(&task.obfs_task_id)
                .copied()
                .unwrap_or((0, 0));
            let completed = raw_completed.min(task.total_stage);
            let claimed = raw_claimed.min(completed);
            if task.is_full_hidden && completed == 0 {
                continue;
            }

            let stage_count = usize::from(task.total_stage);
            let done_count = usize::from(claimed);
            total_stages += stage_count as u64;
            earned_stages += done_count as u64;

            for (idx, &pts) in task.stage_points.iter().take(stage_count).enumerate() {
                let p = u64::from(pts);
                total_points += p;
                if idx < done_count {
                    earned_points += p;
                }
            }
        }
    }

    (earned_points * 100)
        .checked_div(total_points)
        .or_else(|| (earned_stages * 100).checked_div(total_stages))
        .unwrap_or(0)
        .min(100) as u8
}

/// Select the closest task-stage set to `expected` among the initial scan, retry scan, and their
/// per-task maximum merge.
pub(super) fn select_best_theme_entries(
    theme: &CourseThemeEntry,
    expected: u8,
    initial: Vec<ScannedCourseTask>,
    retry: Vec<ScannedCourseTask>,
) -> (Vec<ScannedCourseTask>, u8, &'static str) {
    let mut merged_map: BTreeMap<u32, ScannedCourseTask> = BTreeMap::new();
    for entry in initial.iter().copied().chain(retry.iter().copied()) {
        merged_map
            .entry(entry.obfs_task_id)
            .and_modify(|cur| {
                cur.completed_stage = cur.completed_stage.max(entry.completed_stage);
                cur.claimed_stage = cur.claimed_stage.max(entry.claimed_stage);
            })
            .or_insert(entry);
    }
    let merged: Vec<ScannedCourseTask> = merged_map.into_values().collect();

    let init_pct = compute_theme_percent(theme, &initial);
    let retry_pct = compute_theme_percent(theme, &retry);
    let merged_pct = compute_theme_percent(theme, &merged);

    let rank = |pct: u8, len: usize| -> (u8, usize) { (pct.abs_diff(expected), usize::MAX - len) };

    let mut best = (initial, init_pct, "initial");
    if rank(merged_pct, merged.len()) < rank(best.1, best.0.len()) {
        best = (merged, merged_pct, "merged");
    }
    if rank(retry_pct, retry.len()) <= rank(best.1, best.0.len()) {
        best = (retry, retry_pct, "retry");
    }
    best
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::features::catalog::{CourseStoryEntry, CourseTaskEntry, load_from_path};

    fn mk_task(id: u32, points: &[u8], is_full_hidden: bool) -> CourseTaskEntry {
        CourseTaskEntry {
            obfs_task_id: id,
            display_index: 1,
            total_stage: points.len() as u8,
            column: 1,
            is_full_hidden,
            stage_points: points.to_vec(),
        }
    }

    fn mk_theme(slot_index: u8, tasks: Vec<CourseTaskEntry>) -> CourseThemeEntry {
        CourseThemeEntry {
            obfs_theme_id: 100 + u32::from(slot_index),
            slot_index,
            icon_idx: 0,
            stories: vec![CourseStoryEntry { tasks }],
        }
    }

    fn mk_book(ach_id: u8, special_index: u8, theme_count: usize) -> CourseBookEntry {
        let themes = (0..theme_count)
            .map(|i| mk_theme(i as u8, Vec::new()))
            .collect();
        CourseBookEntry {
            ach_id,
            tab_index: 0,
            special_index,
            digit_family: 0,
            themes,
        }
    }

    struct PillPaint<'a> {
        rect: [f64; 4],
        bg_rgb: [f32; 3],
        fg_rgb: [f32; 3],
        glyphs: &'a [ProportionalGlyph],
        text: &'a str,
        text_scale: f64,
    }

    /// Render `paint.text` centered inside `paint.rect` (centered 1920x1080 space) into a raw BGR
    /// buffer, applying `paint.text_scale` relative to the glyph bitmap's native design-space size.
    fn paint_pill_text(buf: &mut [u8], ui: &UiTransform, paint: &PillPaint<'_>) {
        let img_w = ui.width as usize;
        let img_h = ui.height as usize;
        let pill_rect = paint.rect;
        let bg_rgb = paint.bg_rgb;
        let fg_rgb = paint.fg_rgb;

        let x0 =
            (ui.px(pill_rect[0] + ui.center_dx).floor() as i32).clamp(0, img_w as i32) as usize;
        let y0 =
            (ui.py(pill_rect[1] + ui.center_dy).floor() as i32).clamp(0, img_h as i32) as usize;
        let x1 = (ui.px(pill_rect[2] + ui.center_dx).ceil() as i32).clamp(0, img_w as i32) as usize;
        let y1 = (ui.py(pill_rect[3] + ui.center_dy).ceil() as i32).clamp(0, img_h as i32) as usize;

        let bg_bgr = [
            bg_rgb[2].round() as u8,
            bg_rgb[1].round() as u8,
            bg_rgb[0].round() as u8,
        ];
        for y in y0..y1 {
            let row = y * img_w;
            for x in x0..x1 {
                let o = (row + x) * 3;
                buf[o..o + 3].copy_from_slice(&bg_bgr);
            }
        }

        let seq: Vec<&ProportionalGlyph> = paint
            .text
            .chars()
            .map(|ch| {
                paint
                    .glyphs
                    .iter()
                    .find(|g| g.ch == ch)
                    .unwrap_or_else(|| panic!("missing glyph '{ch}'"))
            })
            .collect();

        let total_adv: f64 = seq.iter().map(|g| f64::from(g.advance)).sum();
        let max_top = seq
            .iter()
            .map(|g| i32::from(g.ymin) + i32::from(g.h))
            .max()
            .unwrap_or(16);
        let min_bot = seq.iter().map(|g| i32::from(g.ymin)).min().unwrap_or(0);
        let glyph_h = (max_top - min_bot).max(1);

        let canvas_w = (total_adv.ceil() as usize + 8).max(16);
        let canvas_h = (glyph_h as usize + 8).max(16);
        let mut alpha_map = vec![0u8; canvas_w * canvas_h];
        let baseline = 4 + max_top;
        let mut pen_x = 4.0f64;

        for g in &seq {
            let gx0 = pen_x.round() as i32 + i32::from(g.xmin);
            let gy0 = baseline - i32::from(g.ymin) - i32::from(g.h);
            for gy in 0..usize::from(g.h) {
                let cy = gy0 + gy as i32;
                if cy < 0 || cy >= canvas_h as i32 {
                    continue;
                }
                for gx in 0..usize::from(g.w) {
                    let cx = gx0 + gx as i32;
                    if cx < 0 || cx >= canvas_w as i32 {
                        continue;
                    }
                    let v = g.bitmap[gy * usize::from(g.w) + gx];
                    let dst = &mut alpha_map[cy as usize * canvas_w + cx as usize];
                    if v > *dst {
                        *dst = v;
                    }
                }
            }
            pen_x += f64::from(g.advance);
        }

        let center_x = ui.px((pill_rect[0] + pill_rect[2]) * 0.5 + ui.center_dx);
        let center_y = ui.py((pill_rect[1] + pill_rect[3]) * 0.5 + ui.center_dy);
        let draw_scale = paint.text_scale * ui.scale;
        let draw_w = canvas_w as f64 * draw_scale;
        let draw_h = canvas_h as f64 * draw_scale;
        let dst_x0 = (center_x - draw_w * 0.5).floor() as i32;
        let dst_y0 = (center_y - draw_h * 0.5).floor() as i32;
        let dst_x1 = (center_x + draw_w * 0.5).ceil() as i32;
        let dst_y1 = (center_y + draw_h * 0.5).ceil() as i32;

        for py in dst_y0.max(0)..dst_y1.min(img_h as i32) {
            let sy = ((py as f64 + 0.5) - (center_y - draw_h * 0.5)) / draw_scale - 0.5;
            let sy0 = sy.floor() as i32;
            let fy = (sy - f64::from(sy0)) as f32;
            for px in dst_x0.max(0)..dst_x1.min(img_w as i32) {
                let sx = ((px as f64 + 0.5) - (center_x - draw_w * 0.5)) / draw_scale - 0.5;
                let sx0 = sx.floor() as i32;
                let fx = (sx - f64::from(sx0)) as f32;

                let sample = |cx: i32, cy: i32| -> f32 {
                    if cx < 0 || cy < 0 || cx >= canvas_w as i32 || cy >= canvas_h as i32 {
                        0.0
                    } else {
                        f32::from(alpha_map[cy as usize * canvas_w + cx as usize]) / 255.0
                    }
                };
                let top_a = sample(sx0, sy0) * (1.0 - fx) + sample(sx0 + 1, sy0) * fx;
                let bot_a = sample(sx0, sy0 + 1) * (1.0 - fx) + sample(sx0 + 1, sy0 + 1) * fx;
                let a = (top_a * (1.0 - fy) + bot_a * fy).clamp(0.0, 1.0);
                if a <= 0.0 {
                    continue;
                }
                let o = (py as usize * img_w + px as usize) * 3;
                for c in 0..3 {
                    let v = bg_rgb[c] * (1.0 - a) + fg_rgb[c] * a;
                    buf[o + 2 - c] = v.round().clamp(0.0, 255.0) as u8;
                }
            }
        }
    }

    #[test]
    fn parse_percent_text_validates_bounds_and_format() {
        assert_eq!(parse_percent_text("0%"), Some(0));
        assert_eq!(parse_percent_text("7%"), Some(7));
        assert_eq!(parse_percent_text("58%"), Some(58));
        assert_eq!(parse_percent_text("100%"), Some(100));

        assert_eq!(parse_percent_text(""), None);
        assert_eq!(parse_percent_text("%"), None);
        assert_eq!(parse_percent_text("42"), None);
        assert_eq!(parse_percent_text("00%"), None);
        assert_eq!(parse_percent_text("05%"), None);
        assert_eq!(parse_percent_text("101%"), None);
        assert_eq!(parse_percent_text("12%3"), None);
        assert_eq!(parse_percent_text("1%2%"), None);
    }

    fn st(id: u32, stage: u8) -> ScannedCourseTask {
        ScannedCourseTask {
            obfs_task_id: id,
            completed_stage: stage,
            claimed_stage: stage,
        }
    }

    #[test]
    fn percent_formula_uses_points_and_handles_full_hidden_tasks() {
        let theme = mk_theme(
            0,
            vec![
                mk_task(1, &[1, 1, 2], false),
                mk_task(2, &[5], true),
                mk_task(3, &[2, 3], true),
            ],
        );

        // No completed tasks: hidden tasks (2, 3) are excluded -> total_points = 4, earned = 0.
        assert_eq!(compute_theme_percent(&theme, &[]), 0);

        // Task 1 stage 2 -> earned = 2, total = 4 -> 50%.
        assert_eq!(compute_theme_percent(&theme, &[st(1, 2)]), 50);

        // Task 3 is revealed at stage 1 -> task 3 enters denominator (total = 4 + 5 = 9),
        // task 2 remains hidden -> earned = 2 + 2 = 4 -> floor(400 / 9) = 44%.
        assert_eq!(compute_theme_percent(&theme, &[st(1, 2), st(3, 1)]), 44);

        // Unclaimed pin on hidden task 2 (`completed = 1, claimed = 0`) reveals task 2 into
        // denominator (`total = 4 + 5 + 5 = 14`) without adding its 5 points (`earned = 4 -> 28%`).
        assert_eq!(
            compute_theme_percent(
                &theme,
                &[
                    st(1, 2),
                    st(3, 1),
                    ScannedCourseTask {
                        obfs_task_id: 2,
                        completed_stage: 1,
                        claimed_stage: 0,
                    },
                ],
            ),
            28,
        );

        // Over-range stage values clamp cleanly to total_stage; all tasks done -> 100%.
        assert_eq!(
            compute_theme_percent(&theme, &[st(1, 9), st(2, 1), st(3, 2)]),
            100
        );
    }

    #[test]
    fn percent_formula_uses_stage_counts_for_zero_point_special_books() {
        let theme = mk_theme(
            0,
            vec![
                mk_task(10, &[0, 0, 0], false),
                mk_task(11, &[0, 0], false),
                mk_task(12, &[0], true),
            ],
        );

        assert_eq!(compute_theme_percent(&theme, &[]), 0);
        // Task 12 excluded -> total_stages = 5, earned = 2 -> 40%.
        assert_eq!(compute_theme_percent(&theme, &[st(10, 2)]), 40);
        // Task 12 revealed -> total_stages = 6, earned = 3 -> 50%.
        assert_eq!(compute_theme_percent(&theme, &[st(10, 2), st(12, 1)]), 50);
        // All visible stages done -> 100%.
        assert_eq!(
            compute_theme_percent(&theme, &[st(10, 3), st(11, 2), st(12, 1)]),
            100
        );
    }

    #[test]
    fn select_best_theme_entries_prefers_exact_match_across_retry_and_merge() {
        let theme = mk_theme(
            0,
            vec![
                mk_task(1, &[1], false),
                mk_task(2, &[1], false),
                mk_task(3, &[1], false),
                mk_task(4, &[1], false),
            ],
        );

        // Case 1: retry recovers a dropped task and reaches exact match.
        let (chosen, pct, src) = select_best_theme_entries(
            &theme,
            100,
            vec![st(1, 1), st(2, 1), st(3, 1)],
            vec![st(1, 1), st(2, 1), st(3, 1), st(4, 1)],
        );
        assert_eq!(pct, 100);
        assert_eq!(src, "retry");
        assert_eq!(chosen.len(), 4);

        // Case 2: initial and retry each miss a different task; union hits exact 100%.
        let (chosen, pct, src) = select_best_theme_entries(
            &theme,
            100,
            vec![st(1, 1), st(2, 1), st(3, 1)],
            vec![st(1, 1), st(2, 1), st(4, 1)],
        );
        assert_eq!(pct, 100);
        assert_eq!(src, "merged");
        assert_eq!(chosen.len(), 4);

        // Case 3: initial had a false positive (75%); retry reads true 50%.
        let (chosen, pct, src) = select_best_theme_entries(
            &theme,
            50,
            vec![st(1, 1), st(2, 1), st(3, 1)],
            vec![st(1, 1), st(2, 1)],
        );
        assert_eq!(pct, 50);
        assert_eq!(src, "retry");
        assert_eq!(chosen.len(), 2);
    }

    #[test]
    fn reads_synthetic_percentages_across_all_four_book_styles() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/catalog.bin");
        if !path.is_file() {
            return;
        }
        let cat = load_from_path(&path).expect("load data/catalog.bin");

        let ui = UiTransform::new(1920, 7680);
        let w = ui.width as usize;
        let h = ui.height as usize;

        // Book 1 (5 slots, 23.4pt bold gold on dark teal cloud).
        {
            let book = mk_book(1, 0, 5);
            let expected = [21u8, 31, 54, 79, 100];
            let mut buf = vec![20u8; w * h * 3];
            for (slot, &pct) in expected.iter().enumerate() {
                let label = format!("{pct}%");
                paint_pill_text(
                    &mut buf,
                    &ui,
                    &PillPaint {
                        rect: BOOK1_PILL_BOXES[slot],
                        bg_rgb: BOOK1_BG_RGB,
                        fg_rgb: BOOK1_FG_RGB,
                        glyphs: &cat.course_pct_cu_glyphs[0],
                        text: &label,
                        text_scale: 1.0,
                    },
                );
            }
            let bgr = BgrImage::from_raw(w, h, buf);
            for (slot, &pct) in expected.iter().enumerate() {
                let got = read_theme_badge_percent(&bgr, &ui, &cat, &book, &book.themes[slot]);
                assert_eq!(
                    got.map(|p| p.value),
                    Some(pct),
                    "book 1 slot {slot} ({pct}%)"
                );
            }
        }

        // Book 4 (5 slots, 18pt dark brown on yellow-gold pill).
        {
            let book = mk_book(4, 0, 5);
            let expected = [100u8, 46, 58, 77, 0];
            let mut buf = vec![20u8; w * h * 3];
            for (slot, &pct) in expected.iter().enumerate() {
                let label = format!("{pct}%");
                paint_pill_text(
                    &mut buf,
                    &ui,
                    &PillPaint {
                        rect: BOOK4_PILL_BOXES[slot],
                        bg_rgb: BOOK4_BG_RGB,
                        fg_rgb: BOOK4_FG_RGB,
                        glyphs: &cat.course_pct_18_glyphs[0],
                        text: &label,
                        text_scale: 1.0,
                    },
                );
            }
            let bgr = BgrImage::from_raw(w, h, buf);
            for (slot, &pct) in expected.iter().enumerate() {
                let got = read_theme_badge_percent(&bgr, &ui, &cat, &book, &book.themes[slot]);
                assert_eq!(
                    got.map(|p| p.value),
                    Some(pct),
                    "book 4 slot {slot} ({pct}%)"
                );
            }
        }

        // Book 5 (5 slots, 18pt dark brown on warm yellow circle, with scaled 100%).
        {
            let book = mk_book(5, 0, 5);
            let expected = [16u8, 36, 56, 100, 0];
            let mut buf = vec![20u8; w * h * 3];
            for (slot, &pct) in expected.iter().enumerate() {
                let label = format!("{pct}%");
                paint_pill_text(
                    &mut buf,
                    &ui,
                    &PillPaint {
                        rect: BOOK5_PILL_BOXES[slot],
                        bg_rgb: BOOK5_BG_RGB,
                        fg_rgb: BOOK5_FG_RGB,
                        glyphs: &cat.course_pct_18_glyphs[0],
                        text: &label,
                        text_scale: if pct == 100 { 0.88 } else { 1.0 },
                    },
                );
            }
            let bgr = BgrImage::from_raw(w, h, buf);
            for (slot, &pct) in expected.iter().enumerate() {
                let got = read_theme_badge_percent(&bgr, &ui, &cat, &book, &book.themes[slot]);
                assert_eq!(
                    got.map(|p| p.value),
                    Some(pct),
                    "book 5 slot {slot} ({pct}%)"
                );
            }
        }

        // Special Books 2 & 3 (24pt gold on purple and olive clouds, including shrunk 100%).
        {
            let book2 = mk_book(2, 0, 1);
            let book3 = mk_book(3, 1, 1);
            let mut buf = vec![20u8; w * h * 3];
            paint_pill_text(
                &mut buf,
                &ui,
                &PillPaint {
                    rect: SPECIAL_PILL_BOXES[0],
                    bg_rgb: BOOK2_BG_RGB,
                    fg_rgb: SPECIAL_FG_RGB,
                    glyphs: &cat.course_pct_24_glyphs[0],
                    text: "17%",
                    text_scale: 1.0,
                },
            );
            paint_pill_text(
                &mut buf,
                &ui,
                &PillPaint {
                    rect: SPECIAL_PILL_BOXES[1],
                    bg_rgb: BOOK3_BG_RGB,
                    fg_rgb: SPECIAL_FG_RGB,
                    glyphs: &cat.course_pct_24_glyphs[0],
                    text: "100%",
                    text_scale: 0.88,
                },
            );
            let bgr = BgrImage::from_raw(w, h, buf);
            let got2 = read_theme_badge_percent(&bgr, &ui, &cat, &book2, &book2.themes[0]);
            let got3 = read_theme_badge_percent(&bgr, &ui, &cat, &book3, &book3.themes[0]);
            assert_eq!(got2.map(|p| p.value), Some(17), "special book 2 (17%)");
            assert_eq!(got3.map(|p| p.value), Some(100), "special book 3 (100%)");
        }
    }
}
