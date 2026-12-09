use std::collections::{BTreeMap, HashMap};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::POINT;

use crate::core::{Error, error};
use crate::features::result::ExportData;
use crate::features::scan::capture::{self, Frame};
use crate::features::scan::catalog::{
    self, CatalogItem, GridPhaseKind, IconBounds, ScanCatalog, UiTransform, classify_rejuv_level,
    detect_rejuv_prop, detect_rejuv_quality, detect_scrollbar, downsample_bgr_to_rgb,
    has_rejuv_card, match_items, measure_vertical_shift, refine_grid_phase, region_diff_fraction,
    rejuv_category_key, resolve_unique_matches_with_margins, score_all_items,
};
use crate::features::scan::progress::publish_progress;
use crate::features::scan::runtime::{self, ScanInterrupt};
use crate::features::scan::state::WorkerContext;
use crate::features::scan::types::{CategorySummary, Stage};
use crate::features::window;
use crate::vision::BgrImage;

const STABLE_SECONDS: f64 = 0.25;
// Background 3D bubbles drift across card gaps between still frames (~1.7-4.4% at tol 36-48 vs ~30%+ on scroll).
const CHANNEL_TOLERANCE: u8 = 42;
const MAX_DIFF_FRACTION: f64 = 0.06;

const VK_W: u16 = 0x57;
const VK_S: u16 = 0x53;

const SIDEBAR_CLICK_X: f64 = 130.0;
const SIDEBAR_SLOT_X0: f64 = 78.0;
const SIDEBAR_SLOT_X1: f64 = 182.0;
const SIDEBAR_SLOT_Y0: f64 = 215.0;
const SIDEBAR_SLOT_H: f64 = 105.0;
const SIDEBAR_SLOT_STEP: f64 = 112.0;
const MAX_SIDEBAR_SLOTS: usize = 24;
// Left sidebar is top-anchored (~9 major + 5 expanded accessory sub-slots, y=180..1800) regardless of tall viewport height.
const SIDEBAR_DIFF_MAX_H: f64 = 1620.0;
const SWITCH_SB_DIFF_MIN: f64 = 0.012;
const SWITCH_GRID_DIFF_MIN: f64 = 0.04;

const PARK_X: f64 = 600.0;
const PARK_Y: f64 = 40.0;

const GRID_X0: f64 = 238.0;
const GRID_TOP_Y: f64 = 136.0;
const GRID_RIGHT_MARGIN: f64 = 32.0;
const COL_STEP: f64 = 264.0;
const ROW_STEP: f64 = 368.0;

const ICON_DX: f64 = 30.0;
const ICON_DY: f64 = 32.0;
const ICON_SZ: f64 = 205.0;
// Exclude outer card frame borders and edge bubble bleed from 24x24 icon ZNCC.
const REJUV_ICON_BOUNDS: IconBounds = IconBounds::new(2, 22, 1, 21);

// List edge fade dims roughly the top 7.4% and bottom 7.0% of the visible grid height.
const MASK_UV_FRACTION: f64 = 0.075;

// Card existence is verified by `has_rejuv_card` before matching, so tiny/thin accessories with
// low full-box ZNCC (down to ~0.18 with huge top1-top2 margin) are safely resolved.
const RESOLVE_MIN_SCORE: f64 = 0.15;
const PROP_MISMATCH_PENALTY: f64 = 0.20;
const QUALITY_MISMATCH_PENALTY: f64 = 0.08;
const LOW_CONF_SCORE: f64 = 0.28;
const LOW_CONF_MARGIN: f64 = 0.02;

const MAX_CATEGORY_SCROLLS: usize = 400;

fn wait_frame(
    ctx: &mut WorkerContext,
    after_source_time: i64,
    timeout_secs: f64,
    require_change: bool,
) -> Result<Option<Frame>, Error> {
    let target = ctx.session.resources.target;
    let ctrl = &ctx.control;
    let deadline = Instant::now() + Duration::from_secs_f64(timeout_secs);
    let frame = capture::wait_stable_frame(
        &mut ctx.capture,
        after_source_time,
        deadline,
        || window::check(ctrl, &target, true),
        require_change,
    )?;
    if let Some(ref f) = frame {
        ctx.session.last_frame = Some(f.bgr.clone());
    }
    Ok(frame)
}

fn settled_frame_after(
    ctx: &mut WorkerContext,
    after_source_time: i64,
    timeout_secs: f64,
    require_change: bool,
) -> Result<Frame, Error> {
    if let Some(frame) = wait_frame(ctx, after_source_time, timeout_secs, require_change)? {
        return Ok(frame);
    }
    let target = ctx.session.resources.target;
    let ctrl = &ctx.control;
    let deadline = Instant::now() + Duration::from_secs(2);
    if let Some(frame) = capture::read_reference(&ctx.capture, deadline, &|| {
        window::check(ctrl, &target, true)
    })? {
        ctx.session.last_frame = Some(frame.bgr.clone());
        return Ok(frame);
    }
    Err(crate::core::with_detail(
        error("error.scan.interrupted"),
        "rejuvenate sample_timeout",
    ))
}

fn capture_fresh_frame(ctx: &mut WorkerContext, delay_ms: u64) -> Result<Option<Frame>, Error> {
    if delay_ms > 0 {
        thread::sleep(Duration::from_millis(delay_ms));
    }
    wait_frame(ctx, capture::source_time(), 1.2, false)
}

/// Detect which visible sidebar slot (`0..MAX_SIDEBAR_SLOTS`) is highlighted in warm gold.
/// Note: on shorter viewports the sidebar scrolls to keep lower categories centered, so slot index
/// is visual position rather than global category.
fn detect_selected_sidebar_slot(bgr: &BgrImage, ui: &UiTransform) -> Option<usize> {
    let max_y = ui.design_h - 62.0;
    let x0 = ui.px(SIDEBAR_SLOT_X0).round().max(0.0) as usize;
    let x1 = ui.px(SIDEBAR_SLOT_X1).round().min(bgr.width() as f64) as usize;
    if x1 <= x0 {
        return None;
    }

    let mut stats: Vec<(usize, f64, f64)> = Vec::with_capacity(MAX_SIDEBAR_SLOTS);
    for slot in 0..MAX_SIDEBAR_SLOTS {
        let dy0 = SIDEBAR_SLOT_Y0 + slot as f64 * SIDEBAR_SLOT_STEP;
        let dy1 = dy0 + SIDEBAR_SLOT_H;
        if dy1 > max_y {
            break;
        }
        let y0 = ui.py(dy0).round().max(0.0) as usize;
        let y1 = ui.py(dy1).round().min(bgr.height() as f64) as usize;
        if y1 <= y0 {
            continue;
        }
        let mut r_sum = 0.0f64;
        let mut b_sum = 0.0f64;
        let mut n = 0usize;
        let bytes = bgr.as_bytes();
        let stride = bgr.width() * 3;
        for y in (y0..y1).step_by(2) {
            let row = &bytes[y * stride..y * stride + stride];
            for x in (x0..x1).step_by(2) {
                b_sum += row[x * 3] as f64;
                r_sum += row[x * 3 + 2] as f64;
                n += 1;
            }
        }
        if n > 0 {
            let mean_r = r_sum / n as f64;
            let warmth = (r_sum - b_sum) / n as f64;
            stats.push((slot, mean_r, warmth));
        }
    }
    if stats.len() < 3 {
        return None;
    }

    let &(best_slot, best_r, best_warmth) = stats.iter().max_by(|a, b| a.2.total_cmp(&b.2))?;
    let mut others: Vec<f64> = stats
        .iter()
        .filter(|&&(s, _, _)| s != best_slot)
        .map(|&(_, _, w)| w)
        .collect();
    others.sort_by(f64::total_cmp);
    let median_other = others[others.len() / 2];

    if best_warmth > 5.0 && best_r > 145.0 && (best_warmth - median_other) >= 35.0 {
        Some(best_slot)
    } else {
        None
    }
}

fn sidebar_slot_center_y(slot: usize) -> f64 {
    SIDEBAR_SLOT_Y0 + SIDEBAR_SLOT_H * 0.5 + slot as f64 * SIDEBAR_SLOT_STEP
}

fn click_sidebar_slot(ctx: &WorkerContext, ui: &UiTransform, slot: usize) -> Result<(), Error> {
    let target = ctx.session.resources.target;
    let pt = ui.point(SIDEBAR_CLICK_X, sidebar_slot_center_y(slot));
    window::click_at(&ctx.control, &target, pt)?;
    thread::sleep(Duration::from_millis(25));
    let _ = window::position_pointer(&ctx.control, &target, ui.point(PARK_X, PARK_Y));
    Ok(())
}

fn sidebar_and_grid_diff(a: &BgrImage, b: &BgrImage, ui: &UiTransform) -> (f64, f64) {
    let sb_h = (ui.design_h - 240.0).clamp(1.0, SIDEBAR_DIFF_MAX_H);
    let sb = region_diff_fraction(a, b, ui, [76.0, 180.0, 108.0, sb_h], 36);
    let grid_h = (ui.design_h - GRID_TOP_Y).clamp(1.0, ROW_STEP * 2.0);
    let grid = region_diff_fraction(
        a,
        b,
        ui,
        [
            GRID_X0,
            GRID_TOP_Y,
            ui.design_w - GRID_X0 - GRID_RIGHT_MARGIN,
            grid_h,
        ],
        42,
    );
    (sb, grid)
}

/// Navigate reliably to slot 0 (Suits) at the top of the sidebar before stepping through all 23 categories.
/// Verifies top-of-list by confirming an extra `W` press produces no sidebar or grid change.
fn reset_to_suits(
    ctx: &mut WorkerContext,
    ui: &UiTransform,
    initial: Frame,
) -> Result<Frame, Error> {
    let target = ctx.session.resources.target;
    let mut frame = initial;
    let mut total_w = 0usize;

    for step in 0..16 {
        let sel = detect_selected_sidebar_slot(&frame.bgr, ui);
        ctx.session.trace.log(format!(
            "reset_to_suits step={step} sel={sel:?} total_w={total_w}"
        ));

        if sel == Some(0) {
            window::press_key(&ctx.control, &target, VK_W)?;
            total_w += 1;
            thread::sleep(Duration::from_millis(260));
            let after = capture::source_time();
            let verify = settled_frame_after(ctx, after, 1.5, false)?;
            let (sb_diff, grid_diff) = sidebar_and_grid_diff(&frame.bgr, &verify.bgr, ui);
            let verify_sel = detect_selected_sidebar_slot(&verify.bgr, ui);
            ctx.session.trace.log(format!(
                "reset_to_suits verify_w: verify_sel={verify_sel:?} sb_diff={sb_diff:.4} grid_diff={grid_diff:.4}"
            ));
            if verify_sel == Some(0) && sb_diff < 0.025 && grid_diff < 0.06 {
                return Ok(verify);
            }
            frame = verify;
            continue;
        }

        let presses = match sel {
            Some(s) if s > 0 => s,
            _ => 3,
        };
        for _ in 0..presses {
            window::press_key(&ctx.control, &target, VK_W)?;
            total_w += 1;
            thread::sleep(Duration::from_millis(75));
        }
        thread::sleep(Duration::from_millis(240));
        let after = capture::source_time();
        frame = settled_frame_after(ctx, after, 1.5, false)?;
        if total_w >= 30 && detect_selected_sidebar_slot(&frame.bgr, ui) != Some(0) {
            break;
        }
    }

    ctx.session.trace.issue(
        format!(
            "reset_to_suits failed after {total_w} W presses (sel={:?})",
            detect_selected_sidebar_slot(&frame.bgr, ui)
        ),
        Some(&frame.bgr),
        Some("anomaly_reset_to_suits"),
    );
    Err(crate::core::error_with(
        "error.page.not_found",
        vec![crate::core::text_key("mode.rejuvenate")],
    ))
}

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

fn summarize_scores(scores: &[f64], items: &[CatalogItem]) -> (f64, f64, u32) {
    let mut best_idx = 0usize;
    let mut best_score = f64::NEG_INFINITY;
    let mut second_score = f64::NEG_INFINITY;
    for (i, &s) in scores.iter().enumerate() {
        if s > best_score {
            second_score = best_score;
            best_score = s;
            best_idx = i;
        } else if s > second_score {
            second_score = s;
        }
    }
    let margin = if second_score.is_finite() {
        best_score - second_score
    } else {
        best_score
    };
    let top1_id = items.get(best_idx).map(|it| it.obfs_id).unwrap_or(0);
    (best_score, margin, top1_id)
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

fn pick_scroll_point(
    ctx: &WorkerContext,
    ui: &UiTransform,
    card_pts: &[(f64, f64)],
    attempt: usize,
) -> Result<POINT, Error> {
    let target = ctx.session.resources.target;
    if !card_pts.is_empty() {
        for offset in 0..card_pts.len() {
            let (dx, dy) = card_pts[(attempt + offset) % card_pts.len()];
            let pt = ui.point(dx, dy);
            if window::position_pointer(&ctx.control, &target, pt).is_ok() {
                return Ok(pt);
            }
        }
    }
    let fallback_bounds = [
        ui.px(GRID_X0 + 40.0).round() as i32,
        ui.py(GRID_TOP_Y + 60.0).round() as i32,
        ui.px(GRID_X0 + 2.5 * COL_STEP)
            .round()
            .min((target.width - 4) as f64) as i32,
        ui.py(GRID_TOP_Y + 220.0)
            .round()
            .min((target.height - 40) as f64) as i32,
    ];
    window::scroll_point(&target, &fallback_bounds)
}

/// Align `current_start_row` on a newly scrolled page against previously accepted rows by matching
/// top-1 icon IDs across overlapping rows, preventing periodic `±k * ROW_STEP` shift mismatches.
fn align_start_row(
    page_rows: &[ScannedRow],
    accepted_rows_ids: &[Vec<Option<u32>>],
    estimated_start: usize,
) -> (usize, usize) {
    if accepted_rows_ids.is_empty() || page_rows.is_empty() {
        return (estimated_start, 0);
    }

    let search_lo = estimated_start.saturating_sub(24);
    let search_hi = accepted_rows_ids.len();
    let mut best_start = estimated_start;
    let mut best_matches = 0usize;

    for cand in search_lo..=search_hi {
        let mut matches = 0usize;
        for (rel_idx, row) in page_rows.iter().enumerate() {
            let global_r = cand + rel_idx;
            if global_r >= accepted_rows_ids.len() {
                break;
            }
            let earlier = &accepted_rows_ids[global_r];
            matches += earlier
                .iter()
                .zip(row.top1_ids.iter())
                .filter(|(a, b)| a.is_some() && a == b)
                .count();
        }
        let closer = cand.abs_diff(estimated_start) < best_start.abs_diff(estimated_start);
        if matches > best_matches || (matches == best_matches && matches > 0 && closer) {
            best_matches = matches;
            best_start = cand;
        }
    }

    if best_matches >= 4 {
        (best_start, best_matches)
    } else {
        (estimated_start, best_matches)
    }
}

fn scan_category(
    ctx: &mut WorkerContext,
    ui: &UiTransform,
    catalog: &ScanCatalog,
    cat_idx: usize,
    initial_frame: Frame,
    pixels_per_notch: &mut f64,
) -> Result<(Vec<(u32, u8)>, BgrImage), Error> {
    let target = ctx.session.resources.target;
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
        window::check(&ctx.control, &target, true)?;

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

        let mut row_ys = Vec::new();
        let mut y = phase;
        while y < 126.0 {
            y += ROW_STEP;
        }
        while y - ROW_STEP >= 126.0 {
            y -= ROW_STEP;
        }
        while y + 260.0 <= readable_bottom {
            row_ys.push(y);
            y += ROW_STEP;
        }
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
                let Some(extra_frame) = capture_fresh_frame(ctx, delay_ms)? else {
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
                ctx.session.trace.log(format!(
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
            let (snapped, matches) = align_start_row(&page_rows, &row_top1_ids, estimated_start);
            if snapped != estimated_start {
                ctx.session.trace.log(format!(
                    "  {key} p={scroll_idx} overlap_snap: est_start={estimated_start} -> snapped={snapped} (matches={matches})"
                ));
            }
            snapped
        };
        if current_start_row > accepted_rows {
            ctx.session.trace.issue(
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
                ctx.session.trace.issue(
                    format!(
                        "{key} p={scroll_idx} row={global_row}(y={ry:.1}): grid_hole empty_at={:?} present_after={:?}",
                        row.first_empty, row.hole_cols
                    ),
                    Some(&prev_frame.bgr),
                    Some(&format!("anomaly_{key}_hole_p{scroll_idx}")),
                );
            }
            if saw_partial_or_empty && row.present_count > 0 {
                ctx.session.trace.issue(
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
                            ctx.session.trace.log(format!(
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
                        ctx.session.trace.log(format!(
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

                // Duplicate-row sanity check against earlier accepted rows in this category.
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
                        ctx.session.trace.issue(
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
        ctx.session.progress.accepted_count += count_now - ctx.session.progress.category_count;
        ctx.session.progress.category_count = count_now;
        publish_progress(ctx);

        ctx.session.trace.log(format!(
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
                ctx.session.trace.issue(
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

        // Use a 2-row icon strip when >= 3 full rows are visible (breaks card-frame periodicity);
        // keep destination strictly below the top fade margin (`top_mask_end + 12.0`).
        let safe_strip_top_y = top_mask_end + 12.0;
        let (strip_y_design, strip_h_design) = if full_row_ys.len() >= 3 {
            let prev_row_y = full_row_ys[full_row_ys.len() - 2];
            let last_row_y = full_row_ys[full_row_ys.len() - 1];
            (
                prev_row_y + ICON_DY,
                (last_row_y + 210.0 - (prev_row_y + ICON_DY)).max(180.0),
            )
        } else {
            let anchor_y = full_row_ys
                .last()
                .copied()
                .unwrap_or_else(|| *row_ys.last().unwrap());
            (anchor_y + 100.0, 160.0)
        };

        let readable_rows = row_ys.len();
        let max_safe_design = (strip_y_design - safe_strip_top_y).max(ROW_STEP * 0.45);
        // Keep >= 2 overlapping rows on tall views and >= 1 row on short views.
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

        let strip_x = ui.px(GRID_X0 + 20.0).round() as i32;
        let strip_y = ui.py(strip_y_design).round() as i32;
        let strip_w = ui.px(cols as f64 * COL_STEP - 40.0).round() as i32;
        let strip_h = ui.py(strip_h_design).round() as i32;
        let min_y = ui.py(GRID_TOP_Y).round() as i32;

        let mut moved: Option<(Frame, f64, f64, f64, i32)> = None;
        for attempt in 0..3 {
            if attempt > 0 {
                thread::sleep(Duration::from_millis(240));
            }
            let scroll_pt = pick_scroll_point(ctx, ui, &card_hover_pts, attempt)?;
            window::scroll_with_hover(&ctx.control, &target, scroll_pt, notches, Some(park_pt))?;
            let after_wheel = capture::source_time();
            thread::sleep(Duration::from_millis(140));
            let Some(mut cand) = wait_frame(ctx, after_wheel, 1.2, false)? else {
                ctx.session.trace.log(format!(
                    "  {key} p={scroll_idx} scroll attempt={attempt} pt=({},{}) notches={notches}: wait_frame timeout",
                    scroll_pt.x, scroll_pt.y
                ));
                continue;
            };

            let measure_pair = |cand_bgr: &BgrImage| {
                let mut shift = measure_vertical_shift(
                    &prev_frame.bgr,
                    cand_bgr,
                    strip_x,
                    strip_y,
                    strip_w,
                    strip_h,
                    min_y,
                    row_step_px,
                );
                if shift.disp_px <= 3.0 || shift.score < 0.58 || shift.margin < 0.04 {
                    let anchor_y = full_row_ys
                        .last()
                        .copied()
                        .unwrap_or_else(|| *row_ys.last().unwrap());
                    let fb_y = ui.py(anchor_y + ICON_DY).round() as i32;
                    let fb_h = ui.py(210.0).round() as i32;
                    let fb = measure_vertical_shift(
                        &prev_frame.bgr,
                        cand_bgr,
                        strip_x,
                        fb_y,
                        strip_w,
                        fb_h,
                        0,
                        row_step_px,
                    );
                    let fb_better = fb.disp_px > 3.0
                        && ((fb.margin >= 0.04 && shift.margin < 0.04 && fb.score >= 0.55)
                            || fb.score > shift.score);
                    if fb_better {
                        shift = fb;
                    }
                }
                shift
            };

            let mut shift = measure_pair(&cand.bgr);
            if shift.disp_px <= 3.0
                && let Some(later) = wait_frame(ctx, capture::source_time(), 0.45, false)?
            {
                let later_shift = measure_pair(&later.bgr);
                if later_shift.disp_px > shift.disp_px {
                    cand = later;
                    shift = later_shift;
                }
            }

            if shift.disp_px > 3.0 && shift.score >= 0.55 {
                moved = Some((cand, shift.disp_px, shift.score, shift.margin, notches));
                break;
            }
            ctx.session.trace.log(format!(
                "  {key} p={scroll_idx} scroll attempt={attempt} pt=({},{}) notches={notches}: weak shift disp={:.2}px score={:.3} margin={:.3}",
                scroll_pt.x, scroll_pt.y, shift.disp_px, shift.score, shift.margin
            ));
            if shift.disp_px > 3.0 {
                break;
            }
        }

        let Some((next_frame, disp_px, shift_score, shift_margin, used_notches)) = moved else {
            let latest = wait_frame(ctx, capture::source_time(), 0.6, false)?.or({
                let deadline = Instant::now() + Duration::from_secs(1);
                capture::read_reference(&ctx.capture, deadline, &|| {
                    window::check(&ctx.control, &target, true)
                })?
            });
            let check_bgr = latest.as_ref().map(|f| &f.bgr).unwrap_or(&prev_frame.bgr);
            let check_sb = detect_scrollbar(check_bgr, ui, sb_x, sb_top, sb_bot);
            let grid_diff = region_diff_fraction(&prev_frame.bgr, check_bgr, ui, grid_rect, 42);
            if !check_sb.present
                || check_sb.at_bottom
                || (check_sb.track_below_thumb <= 1 && grid_diff < 0.015)
            {
                // If the bottom fade hid the final row on this pass and the scrollbar has now settled
                // at the bottom, run one final unmasked pass before exiting.
                if readable_bottom < ui.design_h && !bottom_rescanned {
                    bottom_rescanned = true;
                    if let Some(frame) = latest {
                        prev_frame = frame;
                    }
                    prev_start_row = current_start_row;
                    continue;
                }
                exit_reason = "confirmed_at_bottom_after_probe";
            } else {
                exit_reason = "scroll_stalled";
                ctx.session.trace.issue(
                    format!(
                        "{key} p={scroll_idx}: scrollbar_not_at_bottom_stalled (track={}, below_thumb={}, last_thumb={:.0}, sb_bot={sb_bot:.0})",
                        check_sb.track_samples, check_sb.track_below_thumb, check_sb.last_thumb_y
                    ),
                    Some(check_bgr),
                    Some(&format!("anomaly_{key}_stalled")),
                );
            }
            break;
        };

        let next_sb = detect_scrollbar(&next_frame.bgr, ui, sb_x, sb_top, sb_bot);
        if !next_sb.at_bottom
            && next_sb.track_below_thumb > 20
            && disp_px >= 40.0
            && shift_score >= 0.80
        {
            let sample_ppn = disp_px / used_notches as f64;
            if *pixels_per_notch <= 0.0 {
                *pixels_per_notch = sample_ppn;
            } else {
                *pixels_per_notch = *pixels_per_notch * 0.7 + sample_ppn * 0.3;
            }
        }

        let disp_design = disp_px / ui.scale;
        let mut next_phase = phase - disp_design;
        let mut lock_rows = Vec::new();
        let mut ly = next_phase;
        while ly < top_mask_end {
            ly += ROW_STEP;
        }
        let lock_bot = if next_sb.present && !next_sb.at_bottom {
            bot_mask_start
        } else {
            ui.design_h
        };
        while ly + 275.0 <= lock_bot {
            lock_rows.push(ly);
            ly += ROW_STEP;
        }
        let phase_corr = refine_grid_phase(
            &next_frame.bgr,
            ui,
            GridPhaseKind::Rejuvenate,
            GRID_X0,
            cols,
            COL_STEP,
            &lock_rows,
        );
        next_phase += phase_corr;

        let mut next_first_y = next_phase;
        while next_first_y < 126.0 {
            next_first_y += ROW_STEP;
        }
        while next_first_y - ROW_STEP >= 126.0 {
            next_first_y -= ROW_STEP;
        }
        let advance = ((next_first_y - prev_first_y + disp_design) / ROW_STEP)
            .round()
            .max(0.0) as usize;

        ctx.session.trace.log(format!(
            "  {key} p={scroll_idx} scrolled notches={used_notches} disp={disp_px:.2}px({disp_design:.1}d) score={shift_score:.3} m={shift_margin:.3} corr={phase_corr:+.2}d adv={advance} ppn={:.2}",
            *pixels_per_notch
        ));

        prev_first_y = next_first_y;
        prev_start_row = current_start_row + advance;
        phase = next_phase;
        prev_frame = next_frame;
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

    if !unresolved.is_empty() {
        let sample = unresolved
            .iter()
            .take(5)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        ctx.session.trace.issue(
            format!(
                "{key}: unresolved_cards={}/{} [{sample}]",
                unresolved.len(),
                observed.len()
            ),
            Some(&prev_frame.bgr),
            Some(&format!("anomaly_{key}_unresolved")),
        );
    }
    if !low_conf.is_empty() {
        let sample = low_conf
            .iter()
            .take(5)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        ctx.session.trace.issue(
            format!(
                "{key}: low_confidence_cards={}/{} [{sample}]",
                low_conf.len(),
                observed.len()
            ),
            Some(&prev_frame.bgr),
            Some(&format!("anomaly_{key}_lowconf")),
        );
    }

    ctx.session.trace.log(format!(
        "{key} DONE exit={exit_reason} rows={accepted_rows} detected={} resolved={} unresolved={} low_conf={} dup_rows={duplicate_rows}",
        observed.len(),
        out.len(),
        unresolved.len(),
        low_conf.len(),
    ));

    Ok((out, prev_frame.bgr))
}

/// Cross-check row 0 icons against `cat_idx` vs adjacent categories (`cat_idx ± 1`) to detect
/// dropped or double-fired `S` keypresses before scanning the wrong category.
fn probe_category_desync(
    bgr: &BgrImage,
    ui: &UiTransform,
    catalog: &ScanCatalog,
    cat_idx: usize,
    cols: usize,
) -> Option<(usize, f64, f64)> {
    let mut caps = Vec::with_capacity(cols.min(6));
    for col in 0..cols.min(6) {
        let cx = GRID_X0 + col as f64 * COL_STEP;
        let (present, _) = has_rejuv_card(bgr, ui, cx, GRID_TOP_Y);
        if !present {
            break;
        }
        caps.push(downsample_bgr_to_rgb(
            bgr,
            ui.px(cx + ICON_DX),
            ui.py(GRID_TOP_Y + ICON_DY),
            ui.px(ICON_SZ),
            ui.py(ICON_SZ),
            catalog.icon_sz,
            catalog.icon_sz,
        ));
    }
    if caps.is_empty() {
        return None;
    }

    let avg_score = |idx: usize| -> f64 {
        let items = &catalog.rejuv_categories[idx].items;
        if items.is_empty() {
            return 0.0;
        }
        let sum: f64 = caps
            .iter()
            .filter_map(|cap| match_items(cap, items, catalog, REJUV_ICON_BOUNDS, 0.008))
            .map(|m| m.score)
            .sum();
        sum / caps.len() as f64
    };

    let cur_avg = avg_score(cat_idx);
    if cur_avg >= 0.65 {
        return None;
    }
    let mut best_adj: Option<(usize, f64)> = None;
    for adj in [
        cat_idx.checked_sub(1),
        (cat_idx + 1 < catalog.rejuv_categories.len()).then_some(cat_idx + 1),
    ]
    .into_iter()
    .flatten()
    {
        let score = avg_score(adj);
        if best_adj.is_none_or(|(_, prev)| score > prev) {
            best_adj = Some((adj, score));
        }
    }
    let (adj_idx, adj_avg) = best_adj?;
    let (min_adj, min_gap) = if caps.len() == 1 {
        (0.78, 0.30)
    } else {
        (0.65, 0.20)
    };
    if adj_avg >= min_adj && adj_avg >= cur_avg + min_gap {
        Some((adj_idx, cur_avg, adj_avg))
    } else {
        None
    }
}

pub fn run(ctx: &mut WorkerContext) -> Result<(), ScanInterrupt> {
    let ctrl = ctx.control.clone();
    ctx.session.trace.reset(ctx.request.debug_diagnostics);

    let catalog = match ctx.session.catalog.take() {
        Some(cat) => cat,
        None => runtime::must(&ctrl, catalog::load())?,
    };
    let target = ctx.session.resources.target;
    let ui = UiTransform::new(target.width, target.height);

    let cols = ((ui.design_w - GRID_X0 - GRID_RIGHT_MARGIN) / COL_STEP)
        .floor()
        .max(1.0) as u64;
    let max_vis_rows = ((ui.design_h - GRID_TOP_Y) / ROW_STEP)
        .ceil()
        .clamp(2.0, 24.0) as u64;

    ctx.session.trace.log(format!(
        "rejuvenate start: target={}x{} scale={:.4} design={:.1}x{:.1} cols={cols} max_vis_rows={max_vis_rows} debug={}",
        target.width,
        target.height,
        ui.scale,
        ui.design_w,
        ui.design_h,
        ctx.request.debug_diagnostics
    ));

    let comp_rect = [
        ui.px(GRID_X0).round().max(0.0) as i32,
        ui.py(GRID_TOP_Y).round().max(0.0) as i32,
        ui.px(ui.design_w - GRID_RIGHT_MARGIN)
            .round()
            .min(target.width as f64) as i32,
        target.height,
    ];
    let started = capture::start(
        ctx,
        target.hwnd,
        capture::Settings {
            width: target.width,
            height: target.height,
            comparison_rect: comp_rect,
            stable_seconds: STABLE_SECONDS,
            channel_tolerance: CHANNEL_TOLERANCE,
            max_diff_fraction: MAX_DIFF_FRACTION,
        },
    );
    runtime::must(&ctrl, started)?;
    ctx.session.progress.stage = Stage::WaitingLayout;
    ctx.session.progress.planned_categories = catalog.rejuv_categories.len() as i32;
    publish_progress(ctx);

    let first = wait_frame(ctx, 0, 8.0, false);
    let initial = runtime::must(&ctrl, first)?.ok_or_else(|| {
        runtime::fail(
            &ctrl,
            crate::core::with_detail(
                error("error.scan.interrupted"),
                "rejuvenate initial timeout",
            ),
        )
    })?;

    let mut prev_cat_bgr = runtime::must(&ctrl, reset_to_suits(ctx, &ui, initial))?.bgr;

    let mut levels: BTreeMap<String, u8> = BTreeMap::new();
    let mut summaries = Vec::with_capacity(catalog.rejuv_categories.len());
    let mut pixels_per_notch = 0.0f64;

    for cat_idx in 0..catalog.rejuv_categories.len() {
        let minor = catalog.rejuv_categories[cat_idx].minor;
        let key = rejuv_category_key(minor);
        // Card grids stagger entry fade-ins by `(cols + displayed_rows - 1) * 70ms` and ignore input until finished.
        let cat_rows = catalog.rejuv_categories[cat_idx]
            .items
            .len()
            .div_ceil(cols as usize)
            .clamp(1, max_vis_rows as usize) as u64;
        let entry_anim_ms = (cols + cat_rows - 1) * 70 + 240;

        ctx.session.progress.category = key.to_string();
        ctx.session.progress.category_count = 0;
        ctx.session.progress.stage = Stage::SwitchingCategory;
        publish_progress(ctx);

        runtime::must(&ctrl, window::press_key(&ctrl, &target, VK_S))?;
        thread::sleep(Duration::from_millis(entry_anim_ms));
        let after_anim = capture::source_time();
        let mut frame = runtime::must(&ctrl, settled_frame_after(ctx, after_anim, 2.0, false))?;
        let (mut sb_diff, mut grid_diff) = sidebar_and_grid_diff(&prev_cat_bgr, &frame.bgr, &ui);

        if sb_diff < SWITCH_SB_DIFF_MIN && grid_diff < SWITCH_GRID_DIFF_MIN {
            ctx.session.trace.log(format!(
                "{key} (cat {cat_idx}) S switch unchanged (sb={sb_diff:.4} grid={grid_diff:.4}), retrying S"
            ));
            runtime::must(&ctrl, window::press_key(&ctrl, &target, VK_S))?;
            thread::sleep(Duration::from_millis(entry_anim_ms));
            let after_retry = capture::source_time();
            frame = runtime::must(&ctrl, settled_frame_after(ctx, after_retry, 2.0, false))?;
            (sb_diff, grid_diff) = sidebar_and_grid_diff(&prev_cat_bgr, &frame.bgr, &ui);

            if sb_diff < SWITCH_SB_DIFF_MIN && grid_diff < SWITCH_GRID_DIFF_MIN && cat_idx == 0 {
                runtime::must(&ctrl, click_sidebar_slot(ctx, &ui, 1))?;
                thread::sleep(Duration::from_millis(entry_anim_ms));
                let after_click = capture::source_time();
                frame = runtime::must(&ctrl, settled_frame_after(ctx, after_click, 2.0, false))?;
                (sb_diff, grid_diff) = sidebar_and_grid_diff(&prev_cat_bgr, &frame.bgr, &ui);
            }

            if sb_diff < SWITCH_SB_DIFF_MIN && grid_diff < SWITCH_GRID_DIFF_MIN {
                ctx.session.trace.issue(
                    format!(
                        "{key}: category_switch_no_change (sb={sb_diff:.4} grid={grid_diff:.4})"
                    ),
                    Some(&frame.bgr),
                    Some(&format!("anomaly_{key}_switch")),
                );
            }
        }

        if let Some((adj_idx, cur_avg, adj_avg)) =
            probe_category_desync(&frame.bgr, &ui, &catalog, cat_idx, cols as usize)
        {
            let adj_key = rejuv_category_key(catalog.rejuv_categories[adj_idx].minor);
            ctx.session.trace.log(format!(
                "{key} (cat {cat_idx}) category_desync detected: cur={cur_avg:.3} vs {adj_key}({adj_avg:.3}), nudging"
            ));
            let nudge_key = if adj_idx < cat_idx { VK_S } else { VK_W };
            runtime::must(&ctrl, window::press_key(&ctrl, &target, nudge_key))?;
            thread::sleep(Duration::from_millis(entry_anim_ms));
            let after_nudge = capture::source_time();
            frame = runtime::must(&ctrl, settled_frame_after(ctx, after_nudge, 2.0, false))?;
            if let Some((still_idx, still_cur, still_adj)) =
                probe_category_desync(&frame.bgr, &ui, &catalog, cat_idx, cols as usize)
            {
                let still_key = rejuv_category_key(catalog.rejuv_categories[still_idx].minor);
                ctx.session.trace.issue(
                    format!(
                        "{key}: category_desync_persisted (cur={still_cur:.3} vs {still_key}={still_adj:.3})"
                    ),
                    Some(&frame.bgr),
                    Some(&format!("anomaly_{key}_desync")),
                );
            }
        }

        ctx.session.trace.log(format!(
            "=== cat {cat_idx}/{} {key} (minor={minor}) switch_diff=(sb={sb_diff:.3}, grid={grid_diff:.3}) sel={:?} ===",
            catalog.rejuv_categories.len(),
            detect_selected_sidebar_slot(&frame.bgr, &ui),
        ));

        ctx.session.progress.stage = Stage::Collecting;
        publish_progress(ctx);

        let scanned = scan_category(ctx, &ui, &catalog, cat_idx, frame, &mut pixels_per_notch);
        let (entries, last_bgr) = runtime::must(&ctrl, scanned)?;
        prev_cat_bgr = last_bgr;

        if cat_idx == 0 && entries.is_empty() {
            return Err(runtime::fail(
                &ctrl,
                crate::core::error_with(
                    "error.page.not_found",
                    vec![crate::core::text_key("mode.rejuvenate")],
                ),
            ));
        }

        let mut refreshed = 0i32;
        let mut cross_dups = 0usize;
        for (obfs_id, lv) in &entries {
            if *lv == 11 {
                refreshed += 1;
            }
            if levels.insert(obfs_id.to_string(), *lv).is_some() {
                cross_dups += 1;
            }
        }
        if cross_dups > 0 {
            ctx.session.trace.issue(
                format!("{key}: cross_category_duplicate={cross_dups}"),
                Some(&prev_cat_bgr),
                Some(&format!("anomaly_{key}_xdup")),
            );
        }

        summaries.push(CategorySummary {
            id: key.to_string(),
            count: entries.len() as i32,
            owned: refreshed,
        });
        ctx.session.progress.completed_categories = (cat_idx + 1) as i32;
        ctx.session.progress.category_count = 0;
        publish_progress(ctx);
    }

    ctx.session.trace.log(format!(
        "rejuvenate finished: total_unique={} sanity_issues={}",
        levels.len(),
        ctx.session.trace.sanity_issues.len()
    ));

    ctx.session.summaries = summaries;
    ctx.session.export = ExportData::Levels(levels);
    runtime::publish(ctx);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paint_rect(
        buf: &mut [u8],
        width: usize,
        x0: usize,
        y0: usize,
        x1: usize,
        y1: usize,
        bgr: [u8; 3],
    ) {
        for y in y0..y1 {
            for x in x0..x1 {
                let o = (y * width + x) * 3;
                buf[o..o + 3].copy_from_slice(&bgr);
            }
        }
    }

    #[test]
    fn sidebar_and_grid_diff_detects_empty_subcat_switch_on_tall_viewport() {
        let (w, h) = (960usize, 3840usize);
        let ui = UiTransform::new(w as i32, h as i32);
        let a_buf = vec![110u8; w * h * 3];
        let mut b_buf = a_buf.clone();

        // Simulate 5 expanded accessory sub-icons (~44x44d each) scrolling inside y=1240..1700 on two empty categories.
        for sub in 0..5 {
            let cy = 1265.0 + sub as f64 * 96.0;
            let x0 = ui.px(108.0).round() as usize;
            let x1 = ui.px(152.0).round() as usize;
            let y0 = ui.py(cy - 22.0).round() as usize;
            let y1 = ui.py(cy + 22.0).round() as usize;
            paint_rect(&mut b_buf, w, x0, y0, x1, y1, [245, 245, 245]);
        }

        let a = BgrImage::from_raw(w, h, a_buf);
        let b = BgrImage::from_raw(w, h, b_buf);

        let (same_sb, same_grid) = sidebar_and_grid_diff(&a, &a, &ui);
        assert_eq!(same_sb, 0.0);
        assert_eq!(same_grid, 0.0);

        let (sb_diff, grid_diff) = sidebar_and_grid_diff(&a, &b, &ui);
        assert!(
            sb_diff >= SWITCH_SB_DIFF_MIN,
            "expected empty subcat switch sb_diff={sb_diff:.4} >= {SWITCH_SB_DIFF_MIN}"
        );
        assert_eq!(grid_diff, 0.0);

        // A single row-0 card appearing on a tall viewport must also clear the grid diff threshold.
        let mut c_buf = a.as_bytes().to_vec();
        paint_rect(
            &mut c_buf,
            w,
            ui.px(GRID_X0).round() as usize,
            ui.py(GRID_TOP_Y).round() as usize,
            ui.px(GRID_X0 + 250.0).round() as usize,
            ui.py(GRID_TOP_Y + 340.0).round() as usize,
            [230, 210, 180],
        );
        let c = BgrImage::from_raw(w, h, c_buf);
        let (_, one_card_grid) = sidebar_and_grid_diff(&a, &c, &ui);
        assert!(
            one_card_grid >= SWITCH_GRID_DIFF_MIN,
            "expected single-card grid_diff={one_card_grid:.4} >= {SWITCH_GRID_DIFF_MIN}"
        );
    }
}
