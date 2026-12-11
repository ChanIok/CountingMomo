use std::collections::HashMap;

use crate::core::Error;
use crate::features::catalog::{CatalogItem, ScanCatalog};
use crate::features::scan::capture::Frame;
use crate::features::scan::context::ScanContext;
use crate::features::scan::modes::rejuvenate::vision::{
    COL_STEP, GRID_RIGHT_MARGIN, GRID_TOP_Y, GRID_X0, ICON_DX, ICON_DY, ICON_SZ, LOW_CONF_MARGIN,
    LOW_CONF_SCORE, MASK_UV_FRACTION, MAX_CATEGORY_SCROLLS, PARK_X, PARK_Y, PROP_MISMATCH_PENALTY,
    QUALITY_MISMATCH_PENALTY, REJUV_ICON_BOUNDS, RESOLVE_MIN_SCORE, ROW_STEP, classify_rejuv_level,
    detect_rejuv_prop, detect_rejuv_quality, has_rejuv_card, refine_rejuv_phase,
    rejuv_category_key,
};
use crate::features::scan::shared::UiTransform;
use crate::features::scan::shared::grid::{
    ShiftStrip, StallCheck, align_start_row, first_row_y, probe_bottom_or_stalled,
    report_resolution_issues, scroll_and_measure_shift, update_pixels_per_notch, visible_row_ys,
};
use crate::features::scan::shared::matcher::{
    resolve_unique_matches_with_margins, score_all_items, summarize_scores,
};
use crate::features::scan::shared::visual::detect_scrollbar;
use crate::features::window;
use crate::vision::BgrImage;
use crate::vision::ops::downsample_bgr_to_rgb;

struct ObservedCard {
    scores: Vec<f64>,
    frames: u32,
    level: u8,
    level_conf: f64,
    global_row: usize,
    col: usize,
    best_score: f64,
    margin: f64,
    top1_id: u32,
}

struct ScannedCard {
    col: usize,
    scores: Vec<f64>,
    level: u8,
    level_conf: f64,
    level_votes: Vec<(u8, f64)>,
    best_score: f64,
    margin: f64,
    top1_id: u32,
}

struct ScannedRow {
    ry: f64,
    present_count: usize,
    first_empty: Option<usize>,
    hole_cols: Vec<usize>,
    top1_ids: Vec<Option<u32>>,
    cards: Vec<ScannedCard>,
}

struct PageInspection {
    rows: Vec<ScannedRow>,
    hover_pts: Vec<(f64, f64)>,
    has_grid_hole: bool,
    has_non_final_partial: bool,
    weak_cards: usize,
    borderline_levels: usize,
}

/// Normalize level-reading confidence to `[0.0, 1.0]` so digit ZNCC (Lv.0..9) and
/// star delta (Lv.10/11) can be compared cleanly across frames.
fn level_quality(level: u8, conf: f64) -> f64 {
    if level >= 10 {
        ((conf - 10.0) / 40.0).clamp(0.0, 1.0)
    } else {
        conf.clamp(0.0, 1.0)
    }
}

fn is_borderline_level(level: u8, conf: f64) -> bool {
    if level >= 10 {
        conf < 16.0
    } else {
        conf < 0.78
    }
}

fn is_weak_card(best_score: f64, margin: f64) -> bool {
    best_score < RESOLVE_MIN_SCORE || (best_score < LOW_CONF_SCORE && margin < 0.03)
}

fn pick_voted_level(votes: &[(u8, f64)]) -> (u8, f64) {
    let mut best_lv = 0u8;
    let mut best_count = 0usize;
    let mut best_max_q = -1.0f64;
    let mut best_raw_conf = 0.0f64;

    for &(lv, _) in votes {
        let mut count = 0usize;
        let mut max_q = -1.0f64;
        let mut raw_conf = 0.0f64;
        for &(v_lv, v_conf) in votes {
            if v_lv == lv {
                count += 1;
                let q = level_quality(v_lv, v_conf);
                if q > max_q {
                    max_q = q;
                    raw_conf = v_conf;
                }
            }
        }
        if count > best_count || (count == best_count && max_q > best_max_q) {
            best_lv = lv;
            best_count = count;
            best_max_q = max_q;
            best_raw_conf = raw_conf;
        }
    }
    (best_lv, best_raw_conf)
}

fn inspect_rejuv_page(
    bgr: &BgrImage,
    ui: &UiTransform,
    catalog: &ScanCatalog,
    items: &[CatalogItem],
    row_ys: &[f64],
    cols: usize,
    top_unmasked: f64,
) -> PageInspection {
    let mut rows = Vec::with_capacity(row_ys.len());
    let mut hover_pts = Vec::new();
    let mut has_grid_hole = false;
    let mut has_non_final_partial = false;
    let mut saw_partial_or_empty = false;
    let mut weak_cards = 0usize;
    let mut borderline_levels = 0usize;

    for &ry in row_ys {
        let mut present_flags = Vec::with_capacity(cols);
        let mut first_empty: Option<usize> = None;
        let mut hole_cols: Vec<usize> = Vec::new();

        for col in 0..cols {
            let cx = GRID_X0 + col as f64 * COL_STEP;
            let (present, _) = has_rejuv_card(bgr, ui, cx, ry);
            present_flags.push(present);
            if present {
                if first_empty.is_some() {
                    hole_cols.push(col);
                }
                hover_pts.push((cx + COL_STEP * 0.5, ry + 130.0));
            } else if first_empty.is_none() {
                first_empty = Some(col);
            }
        }

        let present_count = present_flags.iter().filter(|&&p| p).count();
        if !hole_cols.is_empty() {
            has_grid_hole = true;
        }
        if saw_partial_or_empty && present_count > 0 {
            has_non_final_partial = true;
        }
        if present_count < cols {
            saw_partial_or_empty = true;
        }

        let mut top1_ids: Vec<Option<u32>> = vec![None; cols];
        let mut cards = Vec::with_capacity(present_count);
        let check_quality = ry >= top_unmasked;

        for (col, &present) in present_flags.iter().enumerate() {
            if !present {
                continue;
            }
            let cx = GRID_X0 + col as f64 * COL_STEP;
            let cap = downsample_bgr_to_rgb(
                bgr,
                ui.px(cx + ICON_DX),
                ui.py(ry + ICON_DY),
                ui.px(ICON_SZ),
                ui.py(ICON_SZ),
                catalog.icon_sz,
                catalog.icon_sz,
            );
            let mut scores = score_all_items(&cap, items, catalog, REJUV_ICON_BOUNDS, 0.008);
            if let Some(prop) = detect_rejuv_prop(bgr, ui, cx, ry) {
                for (sc, it) in scores.iter_mut().zip(items.iter()) {
                    if it.prop != prop {
                        *sc -= PROP_MISMATCH_PENALTY;
                    }
                }
            }
            if let Some(quality) = detect_rejuv_quality(bgr, ui, cx, ry) {
                for (sc, it) in scores.iter_mut().zip(items.iter()) {
                    if it.quality != quality {
                        *sc -= QUALITY_MISMATCH_PENALTY;
                    }
                }
            }

            let (best_score, margin, top1_id) = summarize_scores(&scores, items);
            if best_score >= RESOLVE_MIN_SCORE {
                top1_ids[col] = Some(top1_id);
            }
            let reading = classify_rejuv_level(bgr, ui, cx, ry, catalog);
            if check_quality {
                if is_weak_card(best_score, margin) {
                    weak_cards += 1;
                }
                if is_borderline_level(reading.level, reading.confidence) {
                    borderline_levels += 1;
                }
            }
            cards.push(ScannedCard {
                col,
                scores,
                level: reading.level,
                level_conf: reading.confidence,
                level_votes: vec![(reading.level, reading.confidence)],
                best_score,
                margin,
                top1_id,
            });
        }

        rows.push(ScannedRow {
            ry,
            present_count,
            first_empty,
            hole_cols,
            top1_ids,
            cards,
        });
    }

    PageInspection {
        rows,
        hover_pts,
        has_grid_hole,
        has_non_final_partial,
        weak_cards,
        borderline_levels,
    }
}

fn fuse_rejuv_page(
    base: &mut PageInspection,
    extra: &PageInspection,
    items: &[CatalogItem],
    base_frames: u32,
    top_unmasked: f64,
) {
    let w_prev = base_frames as f64;
    let w_next = w_prev + 1.0;
    let mut weak_cards = 0usize;
    let mut borderline_levels = 0usize;

    for (b_row, e_row) in base.rows.iter_mut().zip(extra.rows.iter()) {
        let check_quality = b_row.ry >= top_unmasked;
        for b_card in &mut b_row.cards {
            if let Some(e_card) = e_row.cards.iter().find(|c| c.col == b_card.col) {
                for (dst, &src) in b_card.scores.iter_mut().zip(e_card.scores.iter()) {
                    *dst = (*dst * w_prev + src) / w_next;
                }
                let (best_score, margin, top1_id) = summarize_scores(&b_card.scores, items);
                b_card.best_score = best_score;
                b_card.margin = margin;
                b_card.top1_id = top1_id;
                b_row.top1_ids[b_card.col] = (best_score >= RESOLVE_MIN_SCORE).then_some(top1_id);

                b_card.level_votes.push((e_card.level, e_card.level_conf));
                let (voted_lv, voted_conf) = pick_voted_level(&b_card.level_votes);
                b_card.level = voted_lv;
                b_card.level_conf = voted_conf;
            }
            if check_quality {
                if is_weak_card(b_card.best_score, b_card.margin) {
                    weak_cards += 1;
                }
                if is_borderline_level(b_card.level, b_card.level_conf) {
                    borderline_levels += 1;
                }
            }
        }
    }

    base.weak_cards = weak_cards;
    base.borderline_levels = borderline_levels;
}

pub(super) fn scan_category(
    ctx: &mut ScanContext,
    ui: &UiTransform,
    catalog: &ScanCatalog,
    cat_idx: usize,
    initial_frame: Frame,
    pixels_per_notch: &mut f64,
) -> Result<(Vec<(u32, u8)>, BgrImage), Error> {
    let target = ctx.target;
    let cat = &catalog.rejuv_categories[cat_idx];
    let key = rejuv_category_key(cat.minor);
    let cols = ((ui.design_w - GRID_X0 - GRID_RIGHT_MARGIN) / COL_STEP)
        .floor()
        .max(1.0) as usize;
    let sb_x = ui.design_w - 39.0;
    let sb_top = GRID_TOP_Y;
    let sb_bot = ui.design_h - 4.0;
    let list_h = (ui.design_h - GRID_TOP_Y).max(1.0);
    let top_mask_end = GRID_TOP_Y + MASK_UV_FRACTION * list_h;
    let bot_mask_start = ui.design_h - MASK_UV_FRACTION * list_h;
    let grid_rect = [
        GRID_X0,
        GRID_TOP_Y,
        (ui.design_w - GRID_X0 - GRID_RIGHT_MARGIN).max(100.0),
        list_h,
    ];
    let fallback_scroll_bounds = [
        ui.px(GRID_X0 + 40.0).round() as i32,
        ui.py(GRID_TOP_Y + 60.0).round() as i32,
        ui.px(GRID_X0 + 2.5 * COL_STEP)
            .round()
            .min((target.width - 4) as f64) as i32,
        ui.py(GRID_TOP_Y + 220.0)
            .round()
            .min((target.height - 40) as f64) as i32,
    ];
    let row_step_px = ui.py(ROW_STEP).round().max(32.0) as i32;
    let park_pt = ui.point(PARK_X, PARK_Y);

    let mut observed: Vec<ObservedCard> = Vec::new();
    let mut obs_index: HashMap<(usize, usize), usize> = HashMap::new();
    let mut row_top1_ids: Vec<Vec<Option<u32>>> = Vec::new();
    let mut prev_frame = initial_frame;
    let mut phase = GRID_TOP_Y;
    let mut accepted_rows = 0usize;
    let mut prev_start_row = 0usize;
    let mut prev_first_y = GRID_TOP_Y;
    let mut duplicate_rows = 0usize;
    let mut exit_reason = "scroll_limit";
    let mut bottom_rescanned = false;

    for scroll_idx in 0..=MAX_CATEGORY_SCROLLS {
        ctx.check_window()?;

        let sb = detect_scrollbar(&prev_frame.bgr, ui, sb_x, sb_top, sb_bot);
        let at_bottom = sb.at_bottom || bottom_rescanned;
        // Bottom edge fade (~7.0% of list height) dims the last row whenever the list is not at the bottom.
        let readable_bottom = if sb.present && !at_bottom {
            bot_mask_start
        } else {
            ui.design_h
        };
        let top_unmasked = if sb.present && !sb.at_top {
            top_mask_end
        } else {
            0.0
        };

        let row_ys = visible_row_ys(phase, 126.0, ROW_STEP, 260.0, readable_bottom);
        if row_ys.is_empty() {
            exit_reason = "no_readable_rows";
            break;
        }

        // Pass 1: inspect all readable rows; on dynamic-background anomaly or weak/borderline
        // reading, capture up to 2 extra frames and fuse/verify (0ms overhead on clean pages).
        let mut page = inspect_rejuv_page(
            &prev_frame.bgr,
            ui,
            catalog,
            &cat.items,
            &row_ys,
            cols,
            top_unmasked,
        );
        let mut page_frames = 1u32;
        if page.has_grid_hole
            || page.has_non_final_partial
            || page.weak_cards > 0
            || page.borderline_levels > 0
        {
            let before = (
                page.has_grid_hole,
                page.has_non_final_partial,
                page.weak_cards,
                page.borderline_levels,
            );
            for (retry, delay_ms) in [120u64, 220u64].into_iter().enumerate() {
                let Some(extra_frame) = ctx.capture_fresh_frame(delay_ms)? else {
                    break;
                };
                let extra = inspect_rejuv_page(
                    &extra_frame.bgr,
                    ui,
                    catalog,
                    &cat.items,
                    &row_ys,
                    cols,
                    top_unmasked,
                );
                let base_shape = (page.has_grid_hole, page.has_non_final_partial);
                let extra_shape = (extra.has_grid_hole, extra.has_non_final_partial);
                if extra_shape < base_shape {
                    page = extra;
                    prev_frame = extra_frame;
                    page_frames = 1;
                } else if extra_shape == base_shape {
                    fuse_rejuv_page(&mut page, &extra, &cat.items, page_frames, top_unmasked);
                    page_frames += 1;
                }
                ctx.trace.log(format!(
                    "  {key} p={scroll_idx} multiframe retry={retry} frames={page_frames} before=(h={},p={},w={},lv={}) after=(h={},p={},w={},lv={})",
                    before.0,
                    before.1,
                    before.2,
                    before.3,
                    page.has_grid_hole,
                    page.has_non_final_partial,
                    page.weak_cards,
                    page.borderline_levels,
                ));
                if !page.has_grid_hole
                    && !page.has_non_final_partial
                    && page.weak_cards == 0
                    && page.borderline_levels == 0
                {
                    break;
                }
            }
        }

        let card_hover_pts = page.hover_pts;
        let page_rows = page.rows;

        // Pass 2: snap integer row index via overlapping row IDs so periodic shifts can never duplicate rows.
        let estimated_start = if scroll_idx == 0 { 0 } else { prev_start_row };
        let current_start_row = if scroll_idx == 0 {
            0
        } else {
            let (snapped, matches) =
                align_start_row(&page_rows, &row_top1_ids, estimated_start, 4, |r| {
                    &r.top1_ids
                });
            if snapped != estimated_start {
                ctx.trace.log(format!(
                    "  {key} p={scroll_idx} overlap_snap: est_start={estimated_start} -> snapped={snapped} (matches={matches})"
                ));
            }
            snapped
        };
        if current_start_row > accepted_rows {
            ctx.trace.issue(
                format!(
                    "{key} p={scroll_idx}: skipped_rows start={current_start_row} > accepted={accepted_rows}"
                ),
                Some(&prev_frame.bgr),
                Some(&format!("anomaly_{key}_skipped_p{scroll_idx}")),
            );
        }

        let first_new = accepted_rows.saturating_sub(current_start_row);
        let mut full_row_ys: Vec<f64> = Vec::with_capacity(page_rows.len());
        let mut saw_partial_or_empty = false;
        let mut new_cards_this_page = 0usize;
        let mut row_summaries: Vec<String> = Vec::with_capacity(page_rows.len());

        for (rel_idx, row) in page_rows.into_iter().enumerate() {
            let global_row = current_start_row + rel_idx;
            let ry = row.ry;

            if !row.hole_cols.is_empty() {
                ctx.trace.issue(
                    format!(
                        "{key} p={scroll_idx} row={global_row}(y={ry:.1}): grid_hole empty_at={:?} present_after={:?}",
                        row.first_empty, row.hole_cols
                    ),
                    Some(&prev_frame.bgr),
                    Some(&format!("anomaly_{key}_hole_p{scroll_idx}")),
                );
            }
            if saw_partial_or_empty && row.present_count > 0 {
                ctx.trace.issue(
                    format!(
                        "{key} p={scroll_idx} row={global_row}(y={ry:.1}): non_final_partial_row ({} cards below incomplete row)",
                        row.present_count
                    ),
                    Some(&prev_frame.bgr),
                    Some(&format!("anomaly_{key}_partial_p{scroll_idx}")),
                );
            }

            if row.present_count == cols {
                full_row_ys.push(ry);
            }
            if row.present_count < cols {
                saw_partial_or_empty = true;
            }
            if row.present_count > 0 {
                accepted_rows = accepted_rows.max(global_row + 1);
            }

            let mut weak_count = 0usize;
            if rel_idx < first_new && row.present_count > 0 && ry >= top_unmasked {
                // Free multi-frame score fusion & level cross-check across unmasked overlap rows.
                for card in row.cards {
                    if let Some(&obs_idx) = obs_index.get(&(global_row, card.col)) {
                        let existing = &mut observed[obs_idx];
                        let w_prev = existing.frames as f64;
                        let w_add = page_frames as f64;
                        let w_total = w_prev + w_add;
                        for (dst, &src) in existing.scores.iter_mut().zip(card.scores.iter()) {
                            *dst = (*dst * w_prev + src * w_add) / w_total;
                        }
                        existing.frames += page_frames;
                        let (best_score, margin, top1_id) =
                            summarize_scores(&existing.scores, &cat.items);
                        existing.best_score = best_score;
                        existing.margin = margin;
                        existing.top1_id = top1_id;

                        let prev_q = level_quality(existing.level, existing.level_conf);
                        let next_q = level_quality(card.level, card.level_conf);
                        if card.level != existing.level {
                            ctx.trace.log(format!(
                                "  {key} overlap_level_diff r{global_row}c{}: prev=Lv.{}({:.2},q={prev_q:.2}) vs cur=Lv.{}({:.2},q={next_q:.2})",
                                card.col,
                                existing.level,
                                existing.level_conf,
                                card.level,
                                card.level_conf
                            ));
                            if next_q > prev_q {
                                existing.level = card.level;
                                existing.level_conf = card.level_conf;
                            }
                        } else if next_q > prev_q {
                            existing.level_conf = card.level_conf;
                        }
                    }
                }
            } else if rel_idx >= first_new && row.present_count > 0 {
                for card in row.cards {
                    if card.best_score < RESOLVE_MIN_SCORE
                        || (card.best_score < 0.25 && card.margin < 0.05)
                    {
                        weak_count += 1;
                        ctx.trace.log(format!(
                            "  {key} weak_match row={global_row} col={} y={ry:.1} best={:.3} margin={:.3} top1={}",
                            card.col, card.best_score, card.margin, card.top1_id
                        ));
                    }
                    let obs_idx = observed.len();
                    obs_index.insert((global_row, card.col), obs_idx);
                    observed.push(ObservedCard {
                        scores: card.scores,
                        frames: page_frames,
                        level: card.level,
                        level_conf: card.level_conf,
                        global_row,
                        col: card.col,
                        best_score: card.best_score,
                        margin: card.margin,
                        top1_id: card.top1_id,
                    });
                    new_cards_this_page += 1;
                }

                let valid_in_row = row.top1_ids.iter().filter(|id| id.is_some()).count();
                if valid_in_row > 0 {
                    let min_dup = valid_in_row.min(3);
                    if let Some(prev_r) = row_top1_ids.iter().position(|earlier| {
                        let same = earlier
                            .iter()
                            .zip(row.top1_ids.iter())
                            .filter(|(a, b)| a.is_some() && a == b)
                            .count();
                        same >= min_dup
                    }) {
                        duplicate_rows += 1;
                        ctx.trace.issue(
                            format!(
                                "{key} p={scroll_idx} row={global_row}: duplicate_row matches earlier row={prev_r}"
                            ),
                            Some(&prev_frame.bgr),
                            Some(&format!("anomaly_{key}_dup_p{scroll_idx}")),
                        );
                    }
                }
                while row_top1_ids.len() < global_row {
                    row_top1_ids.push(Vec::new());
                }
                if global_row == row_top1_ids.len() {
                    row_top1_ids.push(row.top1_ids);
                }
            }

            row_summaries.push(format!(
                "r{global_row}@{ry:.0}:{}/{cols}{}",
                row.present_count,
                if weak_count > 0 {
                    format!("(weak={weak_count})")
                } else {
                    String::new()
                }
            ));
        }

        let count_now = observed.len() as i32;
        ctx.progress.accepted_count += count_now - ctx.progress.category_count;
        ctx.progress.category_count = count_now;
        ctx.publish_progress();

        ctx.trace.log(format!(
            "{key} p={scroll_idx} phase={phase:.1} [{}] new={new_cards_this_page} obs={} sb=(pres={},top={},bot={},tr={},th={}@{:.0}..{:.0},below={})",
            row_summaries.join(" "),
            observed.len(),
            sb.present,
            sb.at_top,
            sb.at_bottom,
            sb.track_samples,
            sb.thumb_samples,
            sb.first_thumb_y,
            sb.last_thumb_y,
            sb.track_below_thumb,
        ));

        if !sb.present {
            exit_reason = "no_scrollbar";
            break;
        }
        if bottom_rescanned {
            exit_reason = "confirmed_at_bottom_after_rescan";
            break;
        }
        if sb.at_bottom {
            exit_reason = "scrollbar_at_bottom";
            break;
        }
        if saw_partial_or_empty {
            if sb.track_below_thumb > 5 {
                ctx.trace.issue(
                    format!(
                        "{key} p={scroll_idx}: partial_row_before_bottom (sb below_thumb={}, last_thumb={:.0})",
                        sb.track_below_thumb, sb.last_thumb_y
                    ),
                    Some(&prev_frame.bgr),
                    Some(&format!("anomaly_{key}_partial_not_bottom")),
                );
            }
            if card_hover_pts.is_empty() {
                exit_reason = "empty_page_before_bottom";
                break;
            }
        }

        let safe_strip_top_y = top_mask_end + 12.0;
        let anchor_y = full_row_ys
            .last()
            .copied()
            .unwrap_or_else(|| *row_ys.last().unwrap());
        let (strip_y_design, strip_h_design) = if full_row_ys.len() >= 3 {
            let prev_row_y = full_row_ys[full_row_ys.len() - 2];
            let last_row_y = full_row_ys[full_row_ys.len() - 1];
            (
                prev_row_y + ICON_DY,
                (last_row_y + 210.0 - (prev_row_y + ICON_DY)).max(180.0),
            )
        } else {
            (anchor_y + 100.0, 160.0)
        };

        let readable_rows = row_ys.len();
        let max_safe_design = (strip_y_design - safe_strip_top_y).max(ROW_STEP * 0.45);
        let keep_overlap_rows = if readable_rows >= 4 { 2 } else { 1 };
        let notches = if *pixels_per_notch > 0.0 {
            let target_design = (((readable_rows.saturating_sub(keep_overlap_rows)).max(1) as f64)
                * ROW_STEP)
                .min(max_safe_design);
            ((target_design * ui.scale) / *pixels_per_notch)
                .floor()
                .clamp(1.0, window::MAX_WHEEL_NOTCHES as f64) as i32
        } else if readable_rows <= 3 {
            6
        } else {
            10
        };

        let strip = ShiftStrip {
            x: ui.px(GRID_X0 + 20.0).round() as i32,
            y: ui.py(strip_y_design).round() as i32,
            w: ui.px(cols as f64 * COL_STEP - 40.0).round() as i32,
            h: ui.py(strip_h_design).round() as i32,
            min_y: ui.py(GRID_TOP_Y).round() as i32,
            fb_y: ui.py(anchor_y + ICON_DY).round() as i32,
            fb_h: ui.py(210.0).round() as i32,
            row_step_px,
        };

        let moved = scroll_and_measure_shift(
            ctx,
            ui,
            &prev_frame.bgr,
            key,
            scroll_idx,
            &card_hover_pts,
            &fallback_scroll_bounds,
            park_pt,
            notches,
            strip,
        )?;

        let Some(mv) = moved else {
            match probe_bottom_or_stalled(
                ctx,
                ui,
                &prev_frame.bgr,
                key,
                scroll_idx,
                sb_x,
                sb_top,
                sb_bot,
                grid_rect,
                42,
                0.015,
                readable_bottom < ui.design_h && !bottom_rescanned,
            )? {
                StallCheck::RescanBottom(latest) => {
                    bottom_rescanned = true;
                    if let Some(frame) = latest {
                        prev_frame = frame;
                    }
                    prev_start_row = current_start_row;
                    continue;
                }
                StallCheck::ConfirmedAtBottom => exit_reason = "confirmed_at_bottom_after_probe",
                StallCheck::Stalled => exit_reason = "scroll_stalled",
            }
            break;
        };

        let next_sb = detect_scrollbar(&mv.frame.bgr, ui, sb_x, sb_top, sb_bot);
        update_pixels_per_notch(pixels_per_notch, &next_sb, mv.disp_px, mv.notches, mv.score);

        let disp_design = mv.disp_px / ui.scale;
        let mut next_phase = phase - disp_design;
        let lock_bot = if next_sb.present && !next_sb.at_bottom {
            bot_mask_start
        } else {
            ui.design_h
        };
        let lock_rows = visible_row_ys(next_phase, top_mask_end, ROW_STEP, 275.0, lock_bot);
        let phase_corr = refine_rejuv_phase(&mv.frame.bgr, ui, cols, &lock_rows);
        next_phase += phase_corr;

        let next_first_y = first_row_y(next_phase, 126.0, ROW_STEP);
        let advance = ((next_first_y - prev_first_y + disp_design) / ROW_STEP)
            .round()
            .max(0.0) as usize;

        ctx.trace.log(format!(
            "  {key} p={scroll_idx} scrolled notches={} disp={:.2}px({disp_design:.1}d) score={:.3} m={:.3} corr={phase_corr:+.2}d adv={advance} ppn={:.2}",
            mv.notches, mv.disp_px, mv.score, mv.margin, *pixels_per_notch
        ));

        prev_first_y = next_first_y;
        prev_start_row = current_start_row + advance;
        phase = next_phase;
        prev_frame = mv.frame;
    }

    let score_vecs: Vec<Vec<f64>> = observed.iter().map(|c| c.scores.clone()).collect();
    let resolved = resolve_unique_matches_with_margins(
        &score_vecs,
        &cat.items,
        RESOLVE_MIN_SCORE,
        LOW_CONF_SCORE,
    );
    let mut out = Vec::with_capacity(resolved.len());
    let mut unresolved = Vec::new();
    let mut low_conf = Vec::new();
    for (idx, item) in resolved.into_iter().enumerate() {
        let c = &observed[idx];
        if let Some(m) = item {
            if m.score < LOW_CONF_SCORE && m.margin < LOW_CONF_MARGIN {
                low_conf.push(format!(
                    "r{}c{}(id={},sc={:.3},m={:.3},f={})",
                    c.global_row, c.col, m.obfs_id, m.score, m.margin, c.frames
                ));
            }
            out.push((m.obfs_id, c.level));
        } else {
            unresolved.push(format!(
                "r{}c{}(best={:.3},m={:.3},top1={})",
                c.global_row, c.col, c.best_score, c.margin, c.top1_id
            ));
        }
    }

    report_resolution_issues(
        &mut ctx.trace,
        key,
        observed.len(),
        &unresolved,
        &low_conf,
        &prev_frame.bgr,
    );

    ctx.trace.log(format!(
        "{key} DONE exit={exit_reason} rows={accepted_rows} detected={} resolved={} unresolved={} low_conf={} dup_rows={duplicate_rows}",
        observed.len(),
        out.len(),
        unresolved.len(),
        low_conf.len(),
    ));

    Ok((out, prev_frame.bgr))
}
