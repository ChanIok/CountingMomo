use std::collections::{BTreeSet, HashMap};

use crate::core::Error;
use crate::features::catalog::{CatalogItem, ScanCatalog};
use crate::features::scan::capture::Frame;
use crate::features::scan::context::ScanContext;
use crate::features::scan::modes::sketches::vision::{
    DRESS_COL_STEP, DRESS_COLS, DRESS_ICON_DX, DRESS_ICON_DY, DRESS_ICON_SZ, DRESS_LIST_TOP_Y,
    DRESS_LOW_CONF_MARGIN, DRESS_LOW_CONF_SCORE, DRESS_MATCH_THRESHOLD,
    DRESS_PROP_MISMATCH_PENALTY, DRESS_QUALITY_MISMATCH_PENALTY, DRESS_ROW_STEP, DRESS_STRIP_DY,
    DRESS_STRIP_H, DRESS_TOP_Y, DRESS_X0, DressPoolKind, MASK_UV_FRACTION, MAX_DRESS_SCROLLS,
    PARK_X, PARK_Y, SKETCH_ICON_BOUNDS, detect_dress_prop, detect_dress_quality, has_dress_card,
    refine_dress_phase,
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
use crate::features::scan::types::Stage;
use crate::features::window;
use crate::vision::BgrImage;
use crate::vision::ops::downsample_bgr_to_rgb;

struct ObservedDressCard {
    scores: Vec<f64>,
    frames: u32,
    global_row: usize,
    col: usize,
    best_score: f64,
    margin: f64,
    top1_id: u32,
}

struct ScannedDressCard {
    col: usize,
    scores: Vec<f64>,
    best_score: f64,
    margin: f64,
    top1_id: u32,
}

struct ScannedDressRow {
    ry: f64,
    present_count: usize,
    first_empty: Option<usize>,
    hole_cols: Vec<usize>,
    top1_ids: Vec<Option<u32>>,
    cards: Vec<ScannedDressCard>,
}

struct DressPageInspection {
    rows: Vec<ScannedDressRow>,
    hover_pts: Vec<(f64, f64)>,
    has_grid_hole: bool,
    has_non_final_partial: bool,
    weak_cards: usize,
}

fn is_weak_dress_card(best_score: f64, margin: f64) -> bool {
    best_score < DRESS_MATCH_THRESHOLD || (best_score < DRESS_LOW_CONF_SCORE && margin < 0.03)
}

#[allow(clippy::too_many_arguments)]
fn inspect_dress_page(
    bgr: &BgrImage,
    ui: &UiTransform,
    catalog: &ScanCatalog,
    pool: &[CatalogItem],
    pool_kind: DressPoolKind,
    x0: f64,
    row_ys: &[f64],
    top_unmasked: f64,
) -> DressPageInspection {
    let mut rows = Vec::with_capacity(row_ys.len());
    let mut hover_pts = Vec::new();
    let mut has_grid_hole = false;
    let mut has_non_final_partial = false;
    let mut saw_partial_or_empty = false;
    let mut weak_cards = 0usize;

    for &ry in row_ys {
        let mut present_flags = Vec::with_capacity(DRESS_COLS);
        let mut first_empty: Option<usize> = None;
        let mut hole_cols: Vec<usize> = Vec::new();

        for col in 0..DRESS_COLS {
            let cx = x0 + col as f64 * DRESS_COL_STEP;
            let (present, _) = has_dress_card(bgr, ui, cx, ry);
            present_flags.push(present);
            if present {
                if first_empty.is_some() {
                    hole_cols.push(col);
                }
                hover_pts.push((cx + DRESS_COL_STEP * 0.5, ry + 150.0));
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
        if present_count < DRESS_COLS {
            saw_partial_or_empty = true;
        }

        let mut top1_ids: Vec<Option<u32>> = vec![None; DRESS_COLS];
        let mut cards = Vec::with_capacity(present_count);
        let check_quality = ry >= top_unmasked;

        for (col, &present) in present_flags.iter().enumerate() {
            if !present {
                continue;
            }
            let cx = x0 + col as f64 * DRESS_COL_STEP;
            let cap = downsample_bgr_to_rgb(
                bgr,
                ui.px(cx + DRESS_ICON_DX),
                ui.py(ry + DRESS_ICON_DY),
                ui.px(DRESS_ICON_SZ),
                ui.py(DRESS_ICON_SZ),
                catalog.icon_sz,
                catalog.icon_sz,
            );
            let mut scores = score_all_items(&cap, pool, catalog, SKETCH_ICON_BOUNDS, 0.0);
            if matches!(pool_kind, DressPoolKind::Rare) {
                if let Some(prop) = detect_dress_prop(bgr, ui, cx, ry) {
                    for (score, item) in scores.iter_mut().zip(pool.iter()) {
                        if item.prop != prop {
                            *score -= DRESS_PROP_MISMATCH_PENALTY;
                        }
                    }
                }
                if let Some(quality) = detect_dress_quality(bgr, ui, cx, ry) {
                    for (score, item) in scores.iter_mut().zip(pool.iter()) {
                        if item.quality != quality {
                            *score -= DRESS_QUALITY_MISMATCH_PENALTY;
                        }
                    }
                }
            }
            let (best_score, margin, top1_id) = summarize_scores(&scores, pool);
            if best_score >= DRESS_MATCH_THRESHOLD {
                top1_ids[col] = Some(top1_id);
            }
            if check_quality && is_weak_dress_card(best_score, margin) {
                weak_cards += 1;
            }
            cards.push(ScannedDressCard {
                col,
                scores,
                best_score,
                margin,
                top1_id,
            });
        }

        rows.push(ScannedDressRow {
            ry,
            present_count,
            first_empty,
            hole_cols,
            top1_ids,
            cards,
        });
    }

    DressPageInspection {
        rows,
        hover_pts,
        has_grid_hole,
        has_non_final_partial,
        weak_cards,
    }
}

fn fuse_dress_page(
    base: &mut DressPageInspection,
    extra: &DressPageInspection,
    pool: &[CatalogItem],
    base_frames: u32,
    top_unmasked: f64,
) {
    let w_prev = base_frames as f64;
    let w_next = w_prev + 1.0;
    let mut weak_cards = 0usize;

    for (b_row, e_row) in base.rows.iter_mut().zip(extra.rows.iter()) {
        let check_quality = b_row.ry >= top_unmasked;
        for b_card in &mut b_row.cards {
            if let Some(e_card) = e_row.cards.iter().find(|c| c.col == b_card.col) {
                for (dst, &src) in b_card.scores.iter_mut().zip(e_card.scores.iter()) {
                    *dst = (*dst * w_prev + src) / w_next;
                }
                let (best_score, margin, top1_id) = summarize_scores(&b_card.scores, pool);
                b_card.best_score = best_score;
                b_card.margin = margin;
                b_card.top1_id = top1_id;
                b_row.top1_ids[b_card.col] =
                    (best_score >= DRESS_MATCH_THRESHOLD).then_some(top1_id);
            }
            if check_quality && is_weak_dress_card(b_card.best_score, b_card.margin) {
                weak_cards += 1;
            }
        }
    }

    base.weak_cards = weak_cards;
}

/// Scroll and read all owned single-item sketches (Rare Pieces, Whim Fragrance, Momo's Cloaks).
pub(super) fn scan_item_grid(
    ctx: &mut ScanContext,
    ui: &UiTransform,
    catalog: &ScanCatalog,
    initial_frame: Frame,
    pool_kind: DressPoolKind,
    owned_sketches: &mut BTreeSet<u32>,
) -> Result<Frame, Error> {
    let target = ctx.target;
    let pool = pool_kind.items(catalog);
    let key = pool_kind.key();
    let tile_bottom = ui.design_h - 53.0;
    let list_h = (tile_bottom - DRESS_LIST_TOP_Y).max(1.0);
    let top_mask_end = DRESS_LIST_TOP_Y + MASK_UV_FRACTION * list_h;
    let bot_mask_start = tile_bottom - MASK_UV_FRACTION * list_h;
    let x0 = DRESS_X0 + ui.center_dx;
    let sb_x = 1879.0 + ui.center_dx;
    let sb_top = 100.0;
    let sb_bot = tile_bottom - 14.0;
    let dress_grid_rect = [
        x0,
        DRESS_LIST_TOP_Y,
        DRESS_COLS as f64 * DRESS_COL_STEP,
        (tile_bottom - DRESS_LIST_TOP_Y).max(100.0),
    ];
    let fallback_scroll_bounds = [
        ui.px(x0 + 40.0).round() as i32,
        ui.py(150.0).round() as i32,
        ui.px(x0 + 3.5 * DRESS_COL_STEP)
            .round()
            .min((target.width - 4) as f64) as i32,
        ui.py(tile_bottom - 40.0)
            .round()
            .min((target.height - 4) as f64) as i32,
    ];
    let dress_row_step_px = ui.py(DRESS_ROW_STEP).round().max(32.0) as i32;

    ctx.progress.category = key.to_string();
    ctx.progress.category_count = 0;
    ctx.set_stage(Stage::Collecting);

    let park_pt = ui.point(PARK_X, PARK_Y);

    let mut observed: Vec<ObservedDressCard> = Vec::new();
    let mut obs_index: HashMap<(usize, usize), usize> = HashMap::new();
    let mut row_top1_ids: Vec<Vec<Option<u32>>> = Vec::new();
    let mut prev_frame = initial_frame;
    let mut phase = DRESS_TOP_Y;
    let mut accepted_rows = 0usize;
    let mut prev_start_row = 0usize;
    let mut prev_first_y = DRESS_TOP_Y;
    let mut pixels_per_notch = 0.0f64;
    let mut duplicate_rows = 0usize;
    let mut exit_reason = "scroll_limit";
    let mut bottom_rescanned = false;

    for scroll_idx in 0..=MAX_DRESS_SCROLLS {
        ctx.check_window()?;

        let sb = detect_scrollbar(&prev_frame.bgr, ui, sb_x, sb_top, sb_bot);
        let at_bottom = sb.at_bottom || bottom_rescanned;
        let readable_bottom = if sb.present && !at_bottom {
            bot_mask_start
        } else {
            tile_bottom
        };
        let top_unmasked = if sb.present && !sb.at_top {
            top_mask_end
        } else {
            0.0
        };

        let row_ys = visible_row_ys(phase, 85.0, DRESS_ROW_STEP, 360.0, readable_bottom);
        if row_ys.is_empty() {
            exit_reason = "no_readable_rows";
            break;
        }

        // Pass 1: inspect all readable rows; on grid/weak anomaly, re-capture up to 2 frames and fuse.
        let mut page = inspect_dress_page(
            &prev_frame.bgr,
            ui,
            catalog,
            pool,
            pool_kind,
            x0,
            &row_ys,
            top_unmasked,
        );
        let mut page_frames = 1u32;
        if page.has_grid_hole || page.has_non_final_partial || page.weak_cards > 0 {
            let before = (
                page.has_grid_hole,
                page.has_non_final_partial,
                page.weak_cards,
            );
            for (retry, delay_ms) in [120u64, 220u64].into_iter().enumerate() {
                let Some(extra_frame) = ctx.capture_fresh_frame(delay_ms)? else {
                    break;
                };
                let extra = inspect_dress_page(
                    &extra_frame.bgr,
                    ui,
                    catalog,
                    pool,
                    pool_kind,
                    x0,
                    &row_ys,
                    top_unmasked,
                );
                let base_shape = (page.has_grid_hole, page.has_non_final_partial);
                let extra_shape = (extra.has_grid_hole, extra.has_non_final_partial);
                if extra_shape < base_shape {
                    page = extra;
                    prev_frame = extra_frame;
                    page_frames = 1;
                } else if extra_shape == base_shape {
                    fuse_dress_page(&mut page, &extra, pool, page_frames, top_unmasked);
                    page_frames += 1;
                }
                ctx.trace.log(format!(
                    "  {key} p={scroll_idx} multiframe retry={retry} frames={page_frames} before=(h={},p={},w={}) after=(h={},p={},w={})",
                    before.0,
                    before.1,
                    before.2,
                    page.has_grid_hole,
                    page.has_non_final_partial,
                    page.weak_cards,
                ));
                if !page.has_grid_hole && !page.has_non_final_partial && page.weak_cards == 0 {
                    break;
                }
            }
        }

        let card_hover_pts = page.hover_pts;
        let page_rows = page.rows;

        // Pass 2: snap integer row index via overlapping row IDs.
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

            if row.present_count == DRESS_COLS {
                full_row_ys.push(ry);
            }
            if row.present_count < DRESS_COLS {
                saw_partial_or_empty = true;
            }
            if row.present_count > 0 {
                accepted_rows = accepted_rows.max(global_row + 1);
            }

            let mut weak_count = 0usize;
            if rel_idx < first_new && row.present_count > 0 && ry >= top_unmasked {
                // Free multi-frame score fusion across unmasked overlap rows.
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
                            summarize_scores(&existing.scores, pool);
                        existing.best_score = best_score;
                        existing.margin = margin;
                        existing.top1_id = top1_id;
                    }
                }
            } else if rel_idx >= first_new && row.present_count > 0 {
                for card in row.cards {
                    if card.best_score < DRESS_MATCH_THRESHOLD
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
                    observed.push(ObservedDressCard {
                        scores: card.scores,
                        frames: page_frames,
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
                "r{global_row}@{ry:.0}:{}/{DRESS_COLS}{}",
                row.present_count,
                if weak_count > 0 {
                    format!("(weak={weak_count})")
                } else {
                    String::new()
                }
            ));
        }

        ctx.progress.category_count = observed.len() as i32;
        ctx.progress.accepted_count = (owned_sketches.len() + observed.len()) as i32;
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

        let safe_strip_top_y = (top_mask_end + 12.0).max(170.0);
        let anchor_y = full_row_ys
            .last()
            .copied()
            .unwrap_or_else(|| *row_ys.last().unwrap());
        let (strip_y_design, strip_h_design) = if full_row_ys.len() >= 3 {
            let prev_row_y = full_row_ys[full_row_ys.len() - 2];
            let last_row_y = full_row_ys[full_row_ys.len() - 1];
            (
                prev_row_y + DRESS_ICON_DY,
                (last_row_y + 250.0 - (prev_row_y + DRESS_ICON_DY)).max(DRESS_STRIP_H),
            )
        } else {
            (anchor_y + DRESS_STRIP_DY, DRESS_STRIP_H)
        };

        let readable_rows = row_ys.len();
        let max_safe_design = (strip_y_design - safe_strip_top_y).max(DRESS_ROW_STEP * 0.45);
        let keep_overlap_rows = if readable_rows >= 4 { 2 } else { 1 };
        let notches = if pixels_per_notch > 0.0 {
            let target_design = (((readable_rows.saturating_sub(keep_overlap_rows)).max(1) as f64)
                * DRESS_ROW_STEP)
                .min(max_safe_design);
            ((target_design * ui.scale) / pixels_per_notch)
                .floor()
                .clamp(1.0, window::MAX_WHEEL_NOTCHES as f64) as i32
        } else if readable_rows <= 3 {
            4
        } else {
            8
        };

        let strip = ShiftStrip {
            x: ui.px(x0 + 40.0).round() as i32,
            y: ui.py(strip_y_design).round() as i32,
            w: ui.px(DRESS_COLS as f64 * DRESS_COL_STEP - 80.0).round() as i32,
            h: ui.py(strip_h_design).round() as i32,
            min_y: ui.py(DRESS_TOP_Y).round() as i32,
            fb_y: ui.py(anchor_y + DRESS_ICON_DY).round() as i32,
            fb_h: ui.py(220.0).round() as i32,
            row_step_px: dress_row_step_px,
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
                dress_grid_rect,
                20,
                0.008,
                readable_bottom < tile_bottom && !bottom_rescanned,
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
        update_pixels_per_notch(
            &mut pixels_per_notch,
            &next_sb,
            mv.disp_px,
            mv.notches,
            mv.score,
        );

        let disp_design = mv.disp_px / ui.scale;
        let mut next_phase = phase - disp_design;
        let lock_bot = if next_sb.present && !next_sb.at_bottom {
            bot_mask_start
        } else {
            tile_bottom
        };
        let lock_rows = visible_row_ys(next_phase, top_mask_end, DRESS_ROW_STEP, 310.0, lock_bot);
        let phase_corr = refine_dress_phase(&mv.frame.bgr, ui, x0, &lock_rows);
        next_phase += phase_corr;

        let next_first_y = first_row_y(next_phase, 85.0, DRESS_ROW_STEP);
        let advance = ((next_first_y - prev_first_y + disp_design) / DRESS_ROW_STEP)
            .round()
            .max(0.0) as usize;

        ctx.trace.log(format!(
            "  {key} p={scroll_idx} scrolled notches={} disp={:.2}px({disp_design:.1}d) score={:.3} m={:.3} corr={phase_corr:+.2}d adv={advance} ppn={pixels_per_notch:.2}",
            mv.notches, mv.disp_px, mv.score, mv.margin
        ));

        prev_first_y = next_first_y;
        prev_start_row = current_start_row + advance;
        phase = next_phase;
        prev_frame = mv.frame;
    }

    let score_vecs: Vec<Vec<f64>> = observed.iter().map(|c| c.scores.clone()).collect();
    let resolved = resolve_unique_matches_with_margins(
        &score_vecs,
        pool,
        DRESS_MATCH_THRESHOLD,
        DRESS_LOW_CONF_SCORE,
    );
    let mut resolved_count = 0usize;
    let mut unresolved = Vec::new();
    let mut low_conf = Vec::new();
    for (idx, item) in resolved.into_iter().enumerate() {
        let c = &observed[idx];
        if let Some(m) = item {
            if m.score < DRESS_LOW_CONF_SCORE && m.margin < DRESS_LOW_CONF_MARGIN {
                low_conf.push(format!(
                    "r{}c{}(id={},sc={:.3},m={:.3},f={})",
                    c.global_row, c.col, m.obfs_id, m.score, m.margin, c.frames
                ));
            }
            owned_sketches.insert(m.obfs_id);
            resolved_count += 1;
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
        "{key} DONE exit={exit_reason} rows={accepted_rows} detected={} resolved={resolved_count} unresolved={} low_conf={} dup_rows={duplicate_rows}",
        observed.len(),
        unresolved.len(),
        low_conf.len(),
    ));

    ctx.progress.accepted_count = owned_sketches.len() as i32;
    ctx.publish_progress();
    Ok(prev_frame)
}
