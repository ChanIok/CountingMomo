use std::collections::{BTreeSet, HashSet};
use std::thread;
use std::time::Duration;

use crate::core::Error;
use crate::features::catalog::ScanCatalog;
use crate::features::scan::capture::{self, Frame};
use crate::features::scan::context::ScanContext;
use crate::features::scan::modes::sketches::suit_detail::{
    open_suit_detail_panel, scan_suit_detail_panel,
};
use crate::features::scan::modes::sketches::vision::{
    MASK_UV_FRACTION, MAX_SUIT_SCROLLS, PARK_X, PARK_Y, SUIT_CARD_X0, SUIT_CARD_Y0,
    SUIT_LIST_CLASSES, SUIT_LIST_COL_STEP, SUIT_LIST_COLS, SUIT_LIST_H, SUIT_LIST_ROW_STEP,
    SUIT_LIST_VIEW_BOTTOM_MARGIN, SUIT_LIST_VIEW_TOP, SUIT_LIST_W, SUIT_PORTRAIT_DX,
    SUIT_PORTRAIT_DY, SUIT_SB_X, has_suit_card, is_suit_card_done, match_suit_portrait_filtered,
    refine_suit_list_phase, suit_tab_key,
};
use crate::features::scan::shared::UiTransform;
use crate::features::scan::shared::grid::{
    ShiftStrip, StallCheck, align_start_row, first_row_y, pick_scroll_point,
    probe_bottom_or_stalled, scroll_and_measure_shift, update_pixels_per_notch, visible_row_ys,
};
use crate::features::scan::shared::visual::detect_scrollbar;
use crate::features::scan::types::Stage;
use crate::features::window;
use crate::vision::BgrImage;

struct ScannedSuitCard {
    col: usize,
    cx: f64,
    matched: Option<(usize, u32, f64, f64)>,
    done: bool,
}

struct ScannedSuitRow {
    ry: f64,
    present_count: usize,
    first_empty: Option<usize>,
    hole_cols: Vec<usize>,
    top1_ids: Vec<Option<u32>>,
    cards: Vec<ScannedSuitCard>,
}

struct SuitPageInspection {
    rows: Vec<ScannedSuitRow>,
    hover_pts: Vec<(f64, f64)>,
    tab_cls: Option<u8>,
    has_grid_hole: bool,
    has_non_final_partial: bool,
    unresolved_cards: usize,
}

fn inspect_suit_list_page(
    bgr: &BgrImage,
    ui: &UiTransform,
    catalog: &ScanCatalog,
    x0: f64,
    row_ys: &[f64],
    top_unmasked: f64,
    readable_bottom: f64,
) -> SuitPageInspection {
    let mut rows = Vec::with_capacity(row_ys.len());
    let mut hover_pts = Vec::new();
    let mut tab_cls: Option<u8> = None;
    let mut has_grid_hole = false;
    let mut has_non_final_partial = false;
    let mut saw_partial_or_empty = false;
    let mut unresolved_cards = 0usize;

    for &ry in row_ys {
        let mut present_count = 0usize;
        let mut first_empty: Option<usize> = None;
        let mut hole_cols: Vec<usize> = Vec::new();
        let mut top1_ids: Vec<Option<u32>> = vec![None; SUIT_LIST_COLS];
        let mut cards = Vec::with_capacity(SUIT_LIST_COLS);

        for (col, slot_id) in top1_ids.iter_mut().enumerate() {
            let cx = x0 + col as f64 * SUIT_LIST_COL_STEP;
            if cx + 280.0 > ui.design_w + 10.0 {
                break;
            }
            let (present, _) = has_suit_card(bgr, ui, cx, ry);
            if !present {
                if first_empty.is_none() {
                    first_empty = Some(col);
                }
                continue;
            }
            present_count += 1;
            if first_empty.is_some() {
                hole_cols.push(col);
            }
            let click_dx = cx + 150.0;
            let click_dy = ry + 185.0;
            hover_pts.push((click_dx, click_dy));

            let m = match_suit_portrait_filtered(
                bgr,
                ui.px(cx + SUIT_PORTRAIT_DX),
                ui.py(ry + SUIT_PORTRAIT_DY),
                ui.px(SUIT_LIST_W),
                ui.py(SUIT_LIST_H),
                catalog,
                17,
                Some(&SUIT_LIST_CLASSES),
            );
            let matched = m.and_then(|sm| {
                if sm.score >= 0.40 && sm.margin >= 0.05 {
                    let suit = &catalog.suits[sm.suit_index];
                    if tab_cls.is_none() {
                        tab_cls = Some(suit.classification);
                    }
                    *slot_id = Some(suit.obfs_id);
                    Some((sm.suit_index, suit.obfs_id, sm.score, sm.margin))
                } else {
                    None
                }
            });
            let unmasked = ry >= top_unmasked && ry + 390.0 <= readable_bottom;
            if matched.is_none() && unmasked {
                unresolved_cards += 1;
            }
            let done = unmasked && is_suit_card_done(bgr, ui, cx, ry);
            cards.push(ScannedSuitCard {
                col,
                cx,
                matched,
                done,
            });
        }

        if !hole_cols.is_empty() {
            has_grid_hole = true;
        }
        if saw_partial_or_empty && present_count > 0 {
            has_non_final_partial = true;
        }
        if present_count < SUIT_LIST_COLS {
            saw_partial_or_empty = true;
        }

        rows.push(ScannedSuitRow {
            ry,
            present_count,
            first_empty,
            hole_cols,
            top1_ids,
            cards,
        });
    }

    SuitPageInspection {
        rows,
        hover_pts,
        tab_cls,
        has_grid_hole,
        has_non_final_partial,
        unresolved_cards,
    }
}

/// Hybrid scanner for outfit grid tabs (Ability & Stylish):
/// 1. Scrolls the outfit grid to record every visible outfit card.
/// 2. Marks clearly completed cards (dark completion banner + gold checkmark) as fully owned immediately.
/// 3. Opens the detail view only for pending or unresolved outfits, exiting as soon as all are verified.
pub(super) fn scan_suit_list_tab(
    ctx: &mut ScanContext,
    ui: &UiTransform,
    catalog: &ScanCatalog,
    initial_frame: Frame,
    owned_sketches: &mut BTreeSet<u32>,
) -> Result<Frame, Error> {
    let target = ctx.target;
    let x0 = SUIT_CARD_X0 + ui.center_dx;
    let view_bottom = ui.design_h - SUIT_LIST_VIEW_BOTTOM_MARGIN;
    let list_h = (view_bottom - SUIT_LIST_VIEW_TOP).max(1.0);
    let top_mask_end = SUIT_LIST_VIEW_TOP + MASK_UV_FRACTION * list_h;
    let bot_mask_start = view_bottom - MASK_UV_FRACTION * list_h;
    let sb_x = SUIT_SB_X + ui.center_dx;
    let sb_top = 80.0;
    let sb_bot = view_bottom - 20.0;
    let suit_grid_rect = [
        x0,
        SUIT_LIST_VIEW_TOP,
        SUIT_LIST_COLS as f64 * SUIT_LIST_COL_STEP,
        (view_bottom - SUIT_LIST_VIEW_TOP).max(100.0),
    ];
    let fallback_scroll_bounds = [
        ui.px(x0 + 40.0).round() as i32,
        ui.py(150.0).round() as i32,
        ui.px(x0 + 3.5 * SUIT_LIST_COL_STEP)
            .round()
            .min((target.width - 4) as f64) as i32,
        ui.py(view_bottom - 40.0)
            .round()
            .min((target.height - 4) as f64) as i32,
    ];
    let suit_row_step_px = ui.py(SUIT_LIST_ROW_STEP).round().max(32.0) as i32;
    let park_pt = ui.point(PARK_X, PARK_Y);

    let mut prev_frame = initial_frame;
    let mut phase = SUIT_CARD_Y0;
    let mut accepted_rows = 0usize;
    let mut prev_start_row = 0usize;
    let mut prev_first_y = SUIT_CARD_Y0;
    let mut pixels_per_notch = 0.0f64;
    let mut bottom_rescanned = false;
    let mut scrolled_pages = 0usize;
    let mut tab_cls: Option<u8> = None;

    let mut row_top1_ids: Vec<Vec<Option<u32>>> = Vec::new();
    let mut seen_suits: HashSet<u32> = HashSet::new();
    let mut done_ids: HashSet<u32> = HashSet::new();
    let mut pending_ids: HashSet<u32> = HashSet::new();
    let mut pending_clicks: Vec<(usize, f64, f64)> = Vec::new();
    let mut page_hover_pts: Vec<(f64, f64)> = Vec::new();
    let mut unresolved_cards = 0usize;
    let mut exit_reason = "scroll_limit";

    for scroll_idx in 0..=MAX_SUIT_SCROLLS {
        ctx.check_window()?;

        let sb = detect_scrollbar(&prev_frame.bgr, ui, sb_x, sb_top, sb_bot);
        let at_bottom = sb.at_bottom || bottom_rescanned;
        let readable_bottom = if sb.present && !at_bottom {
            bot_mask_start
        } else {
            view_bottom
        };
        let top_unmasked = if sb.present && !sb.at_top {
            top_mask_end - 16.0
        } else {
            40.0
        };

        let row_ys = visible_row_ys(phase, 40.0, SUIT_LIST_ROW_STEP, 390.0, readable_bottom);
        if row_ys.is_empty() {
            exit_reason = "no_readable_rows";
            break;
        }

        let mut suit_page = inspect_suit_list_page(
            &prev_frame.bgr,
            ui,
            catalog,
            x0,
            &row_ys,
            top_unmasked,
            readable_bottom,
        );
        if suit_page.has_grid_hole
            || suit_page.has_non_final_partial
            || suit_page.unresolved_cards > 0
        {
            let retries: &[u64] = if suit_page.has_grid_hole || suit_page.has_non_final_partial {
                &[120, 220]
            } else {
                &[120]
            };
            let before = (
                suit_page.has_grid_hole,
                suit_page.has_non_final_partial,
                suit_page.unresolved_cards,
            );
            for (retry, &delay_ms) in retries.iter().enumerate() {
                let Some(extra_frame) = ctx.capture_fresh_frame(delay_ms)? else {
                    break;
                };
                let extra = inspect_suit_list_page(
                    &extra_frame.bgr,
                    ui,
                    catalog,
                    x0,
                    &row_ys,
                    top_unmasked,
                    readable_bottom,
                );
                let cur_key = (
                    suit_page.has_grid_hole,
                    suit_page.has_non_final_partial,
                    suit_page.unresolved_cards,
                );
                let new_key = (
                    extra.has_grid_hole,
                    extra.has_non_final_partial,
                    extra.unresolved_cards,
                );
                if new_key < cur_key {
                    suit_page = extra;
                    prev_frame = extra_frame;
                }
                ctx.trace.log(format!(
                    "  suit_list p={scroll_idx} multiframe retry={retry} before=(h={},p={},u={}) after=(h={},p={},u={})",
                    before.0,
                    before.1,
                    before.2,
                    suit_page.has_grid_hole,
                    suit_page.has_non_final_partial,
                    suit_page.unresolved_cards,
                ));
                if !suit_page.has_grid_hole
                    && !suit_page.has_non_final_partial
                    && suit_page.unresolved_cards == 0
                {
                    break;
                }
            }
        }
        if tab_cls.is_none() {
            tab_cls = suit_page.tab_cls;
        }
        page_hover_pts = suit_page.hover_pts;
        let page_rows = suit_page.rows;

        let tab_key = suit_tab_key(tab_cls.unwrap_or(3));
        ctx.progress.category = tab_key.to_string();
        ctx.progress.stage = Stage::Collecting;

        let estimated_start = if scroll_idx == 0 { 0 } else { prev_start_row };
        let current_start_row = if scroll_idx == 0 {
            0
        } else {
            let (snapped, matches) =
                align_start_row(&page_rows, &row_top1_ids, estimated_start, 3, |r| {
                    &r.top1_ids
                });
            if snapped != estimated_start {
                ctx.trace.log(format!(
                    "  {tab_key} p={scroll_idx} overlap_snap: est_start={estimated_start} -> snapped={snapped} (matches={matches})"
                ));
            }
            snapped
        };
        if current_start_row > accepted_rows {
            ctx.trace.issue(
                format!(
                    "{tab_key} p={scroll_idx}: skipped_rows start={current_start_row} > accepted={accepted_rows}"
                ),
                Some(&prev_frame.bgr),
                Some(&format!("anomaly_{tab_key}_skipped_p{scroll_idx}")),
            );
        }

        let first_new = accepted_rows.saturating_sub(current_start_row);
        let mut full_row_ys: Vec<f64> = Vec::with_capacity(page_rows.len());
        let mut saw_partial_or_empty = false;
        let mut row_summaries: Vec<String> = Vec::with_capacity(page_rows.len());

        for (rel_idx, row) in page_rows.into_iter().enumerate() {
            let global_row = current_start_row + rel_idx;
            let ry = row.ry;

            if !row.hole_cols.is_empty() {
                ctx.trace.issue(
                    format!(
                        "{tab_key} p={scroll_idx} row={global_row}(y={ry:.1}): grid_hole empty_at={:?} present_after={:?}",
                        row.first_empty, row.hole_cols
                    ),
                    Some(&prev_frame.bgr),
                    Some(&format!("anomaly_{tab_key}_hole_p{scroll_idx}")),
                );
            }
            if saw_partial_or_empty && row.present_count > 0 {
                ctx.trace.issue(
                    format!(
                        "{tab_key} p={scroll_idx} row={global_row}(y={ry:.1}): non_final_partial_row ({} cards below incomplete row)",
                        row.present_count
                    ),
                    Some(&prev_frame.bgr),
                    Some(&format!("anomaly_{tab_key}_partial_p{scroll_idx}")),
                );
            }

            if row.present_count == SUIT_LIST_COLS {
                full_row_ys.push(ry);
            }
            if row.present_count < SUIT_LIST_COLS {
                saw_partial_or_empty = true;
            }
            if row.present_count > 0 {
                accepted_rows = accepted_rows.max(global_row + 1);
            }

            let mut row_done = 0usize;
            let mut row_pend = 0usize;
            if rel_idx >= first_new && row.present_count > 0 {
                for card in row.cards {
                    let ScannedSuitCard {
                        col,
                        cx,
                        matched,
                        done,
                    } = card;
                    if let Some((suit_idx, obfs_id, score, margin)) = matched {
                        if !seen_suits.insert(obfs_id) {
                            continue;
                        }
                        let suit = &catalog.suits[suit_idx];
                        if done {
                            done_ids.insert(obfs_id);
                            row_done += 1;
                            for c in &suit.comps {
                                owned_sketches.insert(c.obfs_id);
                            }
                        } else {
                            row_pend += 1;
                            pending_ids.insert(obfs_id);
                            pending_clicks.push((scroll_idx, cx + 150.0, ry + 185.0));
                        }
                        ctx.trace.log(format!(
                            "  {tab_key} r{global_row}c{col} suit={obfs_id} score={score:.3} margin={margin:.3} done={done}"
                        ));
                    } else {
                        unresolved_cards += 1;
                        pending_clicks.push((scroll_idx, cx + 150.0, ry + 185.0));
                        ctx.trace.log(format!(
                            "  {tab_key} r{global_row}c{col} y={ry:.1} unresolved_suit_card"
                        ));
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
                "r{global_row}@{ry:.0}:{}/{SUIT_LIST_COLS}(d={row_done},p={row_pend})",
                row.present_count
            ));
        }

        ctx.progress.category_count = seen_suits.len() as i32;
        ctx.progress.accepted_count = owned_sketches.len() as i32;
        ctx.publish_progress();

        ctx.trace.log(format!(
            "{tab_key} p={scroll_idx} phase={phase:.1} [{}] seen={} done_fast={} pending={} sb=(pres={},top={},bot={},tr={},th={}@{:.0}..{:.0},below={})",
            row_summaries.join(" "),
            seen_suits.len(),
            done_ids.len(),
            pending_ids.len(),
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
        if saw_partial_or_empty && page_hover_pts.is_empty() {
            exit_reason = "empty_page_before_bottom";
            break;
        }

        let safe_strip_top_y = (top_mask_end + 12.0).max(160.0);
        let anchor_y = full_row_ys
            .last()
            .copied()
            .unwrap_or_else(|| *row_ys.last().unwrap());
        let (strip_y_design, strip_h_design) = if full_row_ys.len() >= 3 {
            let prev_row_y = full_row_ys[full_row_ys.len() - 2];
            let last_row_y = full_row_ys[full_row_ys.len() - 1];
            (
                prev_row_y + 60.0,
                (last_row_y + 340.0 - (prev_row_y + 60.0)).max(220.0),
            )
        } else {
            (anchor_y + 90.0, 250.0)
        };

        let readable_rows = row_ys.len();
        let max_safe_design = (strip_y_design - safe_strip_top_y).max(SUIT_LIST_ROW_STEP * 0.45);
        let keep_overlap_rows = if readable_rows >= 4 { 2 } else { 1 };
        let notches = if pixels_per_notch > 0.0 {
            let target_design = (((readable_rows.saturating_sub(keep_overlap_rows)).max(1) as f64)
                * SUIT_LIST_ROW_STEP)
                .min(max_safe_design);
            ((target_design * ui.scale) / pixels_per_notch)
                .floor()
                .clamp(1.0, window::MAX_WHEEL_NOTCHES as f64) as i32
        } else if readable_rows <= 2 {
            4
        } else {
            10
        };

        let strip = ShiftStrip {
            x: ui.px(x0 + 30.0).round() as i32,
            y: ui.py(strip_y_design).round() as i32,
            w: ui
                .px(SUIT_LIST_COLS as f64 * SUIT_LIST_COL_STEP - 60.0)
                .round() as i32,
            h: ui.py(strip_h_design).round() as i32,
            min_y: ui.py(SUIT_CARD_Y0).round() as i32,
            fb_y: ui.py(anchor_y + 60.0).round() as i32,
            fb_h: ui.py(260.0).round() as i32,
            row_step_px: suit_row_step_px,
        };

        let moved = scroll_and_measure_shift(
            ctx,
            ui,
            &prev_frame.bgr,
            tab_key,
            scroll_idx,
            &page_hover_pts,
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
                tab_key,
                scroll_idx,
                sb_x,
                sb_top,
                sb_bot,
                suit_grid_rect,
                20,
                0.008,
                readable_bottom < view_bottom && !bottom_rescanned,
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
            view_bottom
        };
        let lock_rows = visible_row_ys(
            next_phase,
            top_mask_end,
            SUIT_LIST_ROW_STEP,
            395.0,
            lock_bot,
        );
        let phase_corr = refine_suit_list_phase(&mv.frame.bgr, ui, x0, &lock_rows);
        next_phase += phase_corr;

        let next_first_y = first_row_y(next_phase, 40.0, SUIT_LIST_ROW_STEP);
        let advance = ((next_first_y - prev_first_y + disp_design) / SUIT_LIST_ROW_STEP)
            .round()
            .max(0.0) as usize;

        ctx.trace.log(format!(
            "  {tab_key} p={scroll_idx} scrolled notches={} disp={:.2}px({disp_design:.1}d) score={:.3} m={:.3} corr={phase_corr:+.2}d adv={advance} ppn={pixels_per_notch:.2}",
            mv.notches, mv.disp_px, mv.score, mv.margin
        ));

        scrolled_pages += 1;
        prev_first_y = next_first_y;
        prev_start_row = current_start_row + advance;
        phase = next_phase;
        prev_frame = mv.frame;
    }

    let tab_key = suit_tab_key(tab_cls.unwrap_or(3));
    let mut make_inspected = 0usize;

    if !pending_ids.is_empty() || unresolved_cards > 0 {
        let mut entry_click: Option<(f64, f64)> = pending_clicks
            .iter()
            .find(|(pg, _, _)| *pg == scrolled_pages)
            .map(|(_, dx, dy)| (*dx, *dy));

        if entry_click.is_none()
            && scrolled_pages > 0
            && let Some(&(0, dx, dy)) = pending_clicks.first()
            && let Ok(scroll_pt) =
                pick_scroll_point(&target, ui, &page_hover_pts, &fallback_scroll_bounds, 0)
        {
            for _ in 0..3 {
                if window::position_pointer(&*ctx.control, &target, scroll_pt).is_err() {
                    break;
                }
                thread::sleep(Duration::from_millis(60));
                let _ = window::wheel(&*ctx.control, &target, -45);
                thread::sleep(Duration::from_millis(50));
                window::park_pointer(&*ctx.control, &target, park_pt)?;
                let after_up = capture::source_time();
                thread::sleep(Duration::from_millis(180));
                if let Ok(Some(top_frame)) = ctx.wait_frame(after_up, 1.2, false) {
                    let top_sb = detect_scrollbar(&top_frame.bgr, ui, sb_x, sb_top, sb_bot);
                    prev_frame = top_frame;
                    if !top_sb.present || top_sb.at_top {
                        entry_click = Some((dx, dy));
                        break;
                    }
                } else {
                    break;
                }
            }
        }

        let (click_dx, click_dy) = entry_click
            .or_else(|| page_hover_pts.first().copied())
            .unwrap_or((x0 + 150.0, SUIT_CARD_Y0 + 185.0));

        if let Some(make_frame) = open_suit_detail_panel(ctx, ui, catalog, click_dx, click_dy)? {
            let (back_frame, inspected) = scan_suit_detail_panel(
                ctx,
                ui,
                catalog,
                make_frame,
                owned_sketches,
                &done_ids,
                &pending_ids,
                unresolved_cards,
                (seen_suits.len() + unresolved_cards).max(1),
            )?;
            make_inspected = inspected;
            if let Some(back) = back_frame {
                prev_frame = back;
            }
        } else {
            ctx.trace.issue(
                format!(
                    "{tab_key}: suit_list click ({click_dx:.0},{click_dy:.0}) did not open detail view (pending={})",
                    pending_ids.len()
                ),
                Some(&prev_frame.bgr),
                Some(&format!("anomaly_{tab_key}_make_open")),
            );
        }
    }

    ctx.trace.log(format!(
        "{tab_key} DONE exit={exit_reason} pages={} suits_seen={} done_fast={} pending={} make_inspected={make_inspected} unresolved={unresolved_cards}",
        scrolled_pages + 1,
        seen_suits.len(),
        done_ids.len(),
        pending_ids.len(),
    ));
    Ok(prev_frame)
}
