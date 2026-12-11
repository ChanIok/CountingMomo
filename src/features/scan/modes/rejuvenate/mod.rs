mod grid;
mod vision;

use std::collections::BTreeMap;
use std::thread;
use std::time::Duration;

use crate::core::{Error, error, error_with, text_key, with_detail};
use crate::features::catalog::ScanCatalog;
use crate::features::result::ExportData;
use crate::features::scan::capture::{self, Frame};
use crate::features::scan::context::{
    FRAME_TIMEOUT, STABLE_SECONDS, ScanContext, ScanInterrupt, VERTICAL_HEIGHT, VERTICAL_WIDTH,
};
use crate::features::scan::modes::rejuvenate::grid::scan_category;
use crate::features::scan::modes::rejuvenate::vision::{
    CHANNEL_TOLERANCE, COL_STEP, GRID_RIGHT_MARGIN, GRID_TOP_Y, GRID_X0, ICON_DX, ICON_DY, ICON_SZ,
    MAX_DIFF_FRACTION, PARK_X, PARK_Y, REJUV_ICON_BOUNDS, ROW_STEP, SIDEBAR_CLICK_X,
    SWITCH_GRID_DIFF_MIN, SWITCH_SB_DIFF_MIN, detect_selected_sidebar_slot, has_rejuv_card,
    rejuv_category_key, sidebar_and_grid_diff, sidebar_slot_center_y,
};
use crate::features::scan::shared::UiTransform;
use crate::features::scan::shared::matcher::match_items;
use crate::features::scan::types::{CategorySummary, Stage};
use crate::features::window;
use crate::vision::BgrImage;
use crate::vision::ops::downsample_bgr_to_rgb;

const VK_W: u16 = 0x57;
const VK_S: u16 = 0x53;

fn click_sidebar_slot(ctx: &ScanContext, ui: &UiTransform, slot: usize) -> Result<(), Error> {
    let target = ctx.target;
    let pt = ui.point(SIDEBAR_CLICK_X, sidebar_slot_center_y(slot));
    window::click_at(&*ctx.control, &target, pt)?;
    thread::sleep(Duration::from_millis(25));
    window::park_pointer(&*ctx.control, &target, ui.point(PARK_X, PARK_Y))
}

/// Navigate reliably to slot 0 (Suits) at the top of the sidebar before stepping through all 23 categories.
/// Verifies top-of-list by confirming an extra `W` press produces no sidebar or grid change.
fn reset_to_suits(ctx: &mut ScanContext, ui: &UiTransform, initial: Frame) -> Result<Frame, Error> {
    let target = ctx.target;
    let mut frame = initial;
    let mut total_w = 0usize;

    for step in 0..16 {
        let sel = detect_selected_sidebar_slot(&frame.bgr, ui);
        ctx.trace.log(format!(
            "reset_to_suits step={step} sel={sel:?} total_w={total_w}"
        ));

        if sel == Some(0) {
            window::press_key(&*ctx.control, &target, VK_W)?;
            total_w += 1;
            thread::sleep(Duration::from_millis(260));
            let after = capture::source_time();
            let verify =
                ctx.settled_frame_after(after, 1.5, false, false, "rejuvenate sample_timeout")?;
            let (sb_diff, grid_diff) = sidebar_and_grid_diff(&frame.bgr, &verify.bgr, ui);
            let verify_sel = detect_selected_sidebar_slot(&verify.bgr, ui);
            ctx.trace.log(format!(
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
            window::press_key(&*ctx.control, &target, VK_W)?;
            total_w += 1;
            thread::sleep(Duration::from_millis(75));
        }
        thread::sleep(Duration::from_millis(240));
        let after = capture::source_time();
        frame = ctx.settled_frame_after(after, 1.5, false, false, "rejuvenate sample_timeout")?;
        if total_w >= 30 && detect_selected_sidebar_slot(&frame.bgr, ui) != Some(0) {
            break;
        }
    }

    ctx.trace.issue(
        format!(
            "reset_to_suits failed after {total_w} W presses (sel={:?})",
            detect_selected_sidebar_slot(&frame.bgr, ui)
        ),
        Some(&frame.bgr),
        Some("anomaly_reset_to_suits"),
    );
    Err(error_with(
        "error.page.not_found",
        vec![text_key("mode.rejuvenate")],
    ))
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

pub fn run(ctx: &mut ScanContext) -> Result<ExportData, ScanInterrupt> {
    let catalog = ctx.load_catalog()?;
    let target = ctx.prepare_window(VERTICAL_WIDTH, VERTICAL_HEIGHT)?;
    let ui = UiTransform::new(target.width, target.height);

    let cols = ((ui.design_w - GRID_X0 - GRID_RIGHT_MARGIN) / COL_STEP)
        .floor()
        .max(1.0) as u64;
    let max_vis_rows = ((ui.design_h - GRID_TOP_Y) / ROW_STEP)
        .ceil()
        .clamp(2.0, 24.0) as u64;

    ctx.trace.log(format!(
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
    ctx.progress.planned_categories = catalog.rejuv_categories.len() as i32;
    ctx.start_capture(capture::Settings {
        width: target.width,
        height: target.height,
        comparison_rect: comp_rect,
        stable_seconds: STABLE_SECONDS,
        channel_tolerance: CHANNEL_TOLERANCE,
        max_diff_fraction: MAX_DIFF_FRACTION,
    })?;

    let first = ctx.wait_frame(0, FRAME_TIMEOUT, false);
    let initial = ctx.must(first)?.ok_or_else(|| {
        ctx.fail(with_detail(
            error("error.scan.interrupted"),
            "rejuvenate initial timeout",
        ))
    })?;

    let mut prev_cat_bgr = {
        let reset = reset_to_suits(ctx, &ui, initial);
        ctx.must(reset)?.bgr
    };

    let mut levels: BTreeMap<String, u8> = BTreeMap::new();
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

        ctx.progress.category = key.to_string();
        ctx.progress.category_count = 0;
        ctx.set_stage(Stage::SwitchingCategory);

        ctx.must(window::press_key(&*ctx.control, &target, VK_S))?;
        thread::sleep(Duration::from_millis(entry_anim_ms));
        let after_anim = capture::source_time();
        let settled =
            ctx.settled_frame_after(after_anim, 2.0, false, false, "rejuvenate sample_timeout");
        let mut frame = ctx.must(settled)?;
        let (mut sb_diff, mut grid_diff) = sidebar_and_grid_diff(&prev_cat_bgr, &frame.bgr, &ui);

        if sb_diff < SWITCH_SB_DIFF_MIN && grid_diff < SWITCH_GRID_DIFF_MIN {
            ctx.trace.log(format!(
                "{key} (cat {cat_idx}) S switch unchanged (sb={sb_diff:.4} grid={grid_diff:.4}), retrying S"
            ));
            ctx.must(window::press_key(&*ctx.control, &target, VK_S))?;
            thread::sleep(Duration::from_millis(entry_anim_ms));
            let after_retry = capture::source_time();
            let retry = ctx.settled_frame_after(
                after_retry,
                2.0,
                false,
                false,
                "rejuvenate sample_timeout",
            );
            frame = ctx.must(retry)?;
            (sb_diff, grid_diff) = sidebar_and_grid_diff(&prev_cat_bgr, &frame.bgr, &ui);

            if sb_diff < SWITCH_SB_DIFF_MIN && grid_diff < SWITCH_GRID_DIFF_MIN && cat_idx == 0 {
                ctx.must(click_sidebar_slot(ctx, &ui, 1))?;
                thread::sleep(Duration::from_millis(entry_anim_ms));
                let after_click = capture::source_time();
                let clicked = ctx.settled_frame_after(
                    after_click,
                    2.0,
                    false,
                    false,
                    "rejuvenate sample_timeout",
                );
                frame = ctx.must(clicked)?;
                (sb_diff, grid_diff) = sidebar_and_grid_diff(&prev_cat_bgr, &frame.bgr, &ui);
            }

            if sb_diff < SWITCH_SB_DIFF_MIN && grid_diff < SWITCH_GRID_DIFF_MIN {
                ctx.trace.issue(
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
            ctx.trace.log(format!(
                "{key} (cat {cat_idx}) category_desync detected: cur={cur_avg:.3} vs {adj_key}({adj_avg:.3}), nudging"
            ));
            let nudge_key = if adj_idx < cat_idx { VK_S } else { VK_W };
            ctx.must(window::press_key(&*ctx.control, &target, nudge_key))?;
            thread::sleep(Duration::from_millis(entry_anim_ms));
            let after_nudge = capture::source_time();
            let nudged = ctx.settled_frame_after(
                after_nudge,
                2.0,
                false,
                false,
                "rejuvenate sample_timeout",
            );
            frame = ctx.must(nudged)?;
            if let Some((still_idx, still_cur, still_adj)) =
                probe_category_desync(&frame.bgr, &ui, &catalog, cat_idx, cols as usize)
            {
                let still_key = rejuv_category_key(catalog.rejuv_categories[still_idx].minor);
                ctx.trace.issue(
                    format!(
                        "{key}: category_desync_persisted (cur={still_cur:.3} vs {still_key}={still_adj:.3})"
                    ),
                    Some(&frame.bgr),
                    Some(&format!("anomaly_{key}_desync")),
                );
            }
        }

        ctx.trace.log(format!(
            "=== cat {cat_idx}/{} {key} (minor={minor}) switch_diff=(sb={sb_diff:.3}, grid={grid_diff:.3}) sel={:?} ===",
            catalog.rejuv_categories.len(),
            detect_selected_sidebar_slot(&frame.bgr, &ui),
        ));

        ctx.set_stage(Stage::Collecting);

        let scanned = scan_category(ctx, &ui, &catalog, cat_idx, frame, &mut pixels_per_notch);
        let (entries, last_bgr) = ctx.must(scanned)?;
        prev_cat_bgr = last_bgr;

        if cat_idx == 0 && entries.is_empty() {
            return Err(ctx.fail(error_with(
                "error.page.not_found",
                vec![text_key("mode.rejuvenate")],
            )));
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
            ctx.trace.issue(
                format!("{key}: cross_category_duplicate={cross_dups}"),
                Some(&prev_cat_bgr),
                Some(&format!("anomaly_{key}_xdup")),
            );
        }

        ctx.summaries.push(CategorySummary {
            id: key.to_string(),
            count: entries.len() as i32,
            owned: refreshed,
        });
        ctx.progress.completed_categories = (cat_idx + 1) as i32;
        ctx.progress.category_count = 0;
        ctx.publish_progress();
    }

    ctx.trace.log(format!(
        "rejuvenate finished: total_unique={} sanity_issues={}",
        levels.len(),
        ctx.trace.sanity_issues.len()
    ));

    ctx.finish_progress();
    Ok(ExportData::Levels(levels))
}
