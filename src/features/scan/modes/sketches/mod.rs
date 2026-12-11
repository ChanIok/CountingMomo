mod item_grid;
mod suit_detail;
mod suit_grid;
mod vision;

use std::collections::BTreeSet;
use std::thread;
use std::time::Duration;

use crate::core::{error, error_with, text_key, with_detail};
use crate::features::result::ExportData;
use crate::features::scan::capture;
use crate::features::scan::context::{
    FRAME_TIMEOUT, STABLE_SECONDS, ScanContext, ScanInterrupt, VERTICAL_HEIGHT, VERTICAL_WIDTH,
};
use crate::features::scan::modes::sketches::item_grid::scan_item_grid;
use crate::features::scan::modes::sketches::suit_grid::scan_suit_list_tab;
use crate::features::scan::modes::sketches::vision::{
    CHANNEL_TOLERANCE, DRESS_COLS, DRESS_ROW_STEP, DRESS_TOP_Y, MAX_DIFF_FRACTION, MAX_TABS,
    PARK_X, PARK_Y, TAB_CLICK_X, TAB_FIRST_Y, TAB_STEP_Y, count_visible_tabs, detect_dress_pool,
    find_suit_list_slot, selected_tab, tab_slot_stats,
};
use crate::features::scan::shared::UiTransform;
use crate::features::scan::shared::visual::region_diff_fraction;
use crate::features::scan::types::{CategorySummary, Stage};
use crate::features::window;

pub fn run(ctx: &mut ScanContext) -> Result<ExportData, ScanInterrupt> {
    let catalog = ctx.load_catalog()?;
    let target = ctx.prepare_window(VERTICAL_WIDTH, VERTICAL_HEIGHT)?;
    let ui = UiTransform::new(target.width, target.height);

    ctx.trace.log(format!(
        "sketches start: target={}x{} scale={:.4} design={:.1}x{:.1} debug={}",
        target.width,
        target.height,
        ui.scale,
        ui.design_w,
        ui.design_h,
        ctx.request.debug_diagnostics
    ));

    let comp_rect = [
        (target.width as f64 * 0.16).round() as i32,
        (target.height as f64 * 0.08).round() as i32,
        (target.width as f64 * 0.96).round() as i32,
        (target.height as f64 * 0.94).round() as i32,
    ];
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
            "sketches initial timeout",
        ))
    })?;

    let tab_count = count_visible_tabs(&initial.bgr, &ui);
    let slot_summary = (0..MAX_TABS.min(tab_count + 1))
        .filter_map(|k| {
            let cy = TAB_FIRST_Y + k as f64 * TAB_STEP_Y;
            (cy + 30.0 <= ui.design_h).then(|| {
                let (_, std, hgrad) = tab_slot_stats(&initial.bgr, &ui, cy);
                format!("{k}:{std:.1}/{hgrad:.2}")
            })
        })
        .collect::<Vec<_>>()
        .join(" ");
    ctx.trace.log(format!(
        "sketches visible tabs={tab_count} initial_sel={:?} slots=[{slot_summary}]",
        selected_tab(&initial.bgr, &ui, tab_count)
    ));
    if tab_count < 4 {
        return Err(ctx.fail(error_with(
            "error.page.not_found",
            vec![text_key("mode.sketches")],
        )));
    }

    // Tab 0 is always Miracle Outfits (skipped along with Legendary Outfits).
    let planned_tabs = tab_count.saturating_sub(1);
    ctx.progress.planned_categories = planned_tabs as i32;
    ctx.publish_progress();

    let mut owned_sketches: BTreeSet<u32> = BTreeSet::new();
    let mut current_frame = initial;
    let mut scanned_tabs = 0usize;

    let dress_vis_rows = ((ui.design_h - DRESS_TOP_Y) / DRESS_ROW_STEP)
        .ceil()
        .clamp(2.0, 22.0) as u64;
    let tab_anim_ms = (DRESS_COLS as u64 + dress_vis_rows - 1) * 50 + 260;

    for (step, tab_idx) in (1..tab_count).enumerate() {
        ctx.must(ctx.check_window())?;
        ctx.progress.category_count = 0;
        ctx.set_stage(Stage::SwitchingCategory);

        let sel_before = selected_tab(&current_frame.bgr, &ui, tab_count);
        let mut switched = sel_before == Some(tab_idx);
        if !switched {
            let prev_bgr = current_frame.bgr.clone();
            let base_y = TAB_FIRST_Y + tab_idx as f64 * TAB_STEP_Y;
            let park_pt = ui.point(PARK_X, PARK_Y);
            for attempt in 0..3 {
                let y_jitter = [0.0, -8.0, 8.0][attempt];
                let tab_pt = ui.point(TAB_CLICK_X, base_y + y_jitter);
                let after_tab = capture::source_time();
                ctx.must(window::click_and_park(
                    &*ctx.control,
                    &target,
                    tab_pt,
                    park_pt,
                ))?;
                // Item grids stagger entry fade-ins by (cols + vis_rows - 1) * 50ms.
                thread::sleep(Duration::from_millis(tab_anim_ms));
                let settled =
                    ctx.settled_frame_after(after_tab, 2.5, true, true, "sketches sample_timeout");
                current_frame = ctx.must(settled)?;

                let sel_after = selected_tab(&current_frame.bgr, &ui, tab_count);
                let panel_diff = region_diff_fraction(
                    &prev_bgr,
                    &current_frame.bgr,
                    &ui,
                    [300.0, 90.0, ui.design_w - 340.0, ui.design_h - 150.0],
                    24,
                );
                if sel_after == Some(tab_idx) || panel_diff >= 0.05 {
                    switched = true;
                    break;
                }
                ctx.trace.log(format!(
                    "tab {tab_idx} click attempt={attempt} unchanged (sel={sel_after:?} diff={panel_diff:.4})"
                ));
                if attempt == 2 {
                    ctx.trace.issue(
                        format!(
                            "tab {tab_idx}: tab_switch_no_change (sel_before={sel_before:?} sel_after={sel_after:?} diff={panel_diff:.4})"
                        ),
                        Some(&current_frame.bgr),
                        Some(&format!("anomaly_tab{tab_idx}_switch")),
                    );
                }
            }
        }
        if !switched {
            ctx.progress.completed_categories = (step + 1) as i32;
            ctx.publish_progress();
            continue;
        }

        let sel_now = selected_tab(&current_frame.bgr, &ui, tab_count);
        let (dress_pool, dress_score) = detect_dress_pool(&current_frame.bgr, &ui, &catalog);
        let (suit_slot, suit_score) = if dress_pool.is_none() {
            find_suit_list_slot(&current_frame.bgr, &ui, &catalog)
        } else {
            (None, 0.0)
        };

        if let Some(pool_kind) = dress_pool {
            scanned_tabs += 1;
            ctx.trace.log(format!(
                "=== tab {tab_idx}/{tab_count}: dress_pool {} (sel={sel_now:?} score={dress_score:.3}) ===",
                pool_kind.key()
            ));
            let res = scan_item_grid(
                ctx,
                &ui,
                &catalog,
                current_frame.clone(),
                pool_kind,
                &mut owned_sketches,
            );
            current_frame = ctx.must(res)?;
        } else if let Some(slot_col) = suit_slot {
            scanned_tabs += 1;
            ctx.trace.log(format!(
                "=== tab {tab_idx}/{tab_count}: suit_list slot={slot_col} (sel={sel_now:?} score={suit_score:.3}) ==="
            ));
            let res = scan_suit_list_tab(
                ctx,
                &ui,
                &catalog,
                current_frame.clone(),
                &mut owned_sketches,
            );
            current_frame = ctx.must(res)?;
        } else {
            ctx.trace.log(format!(
                "=== tab {tab_idx}/{tab_count}: skipped (legendary/locked, sel={sel_now:?} dress={dress_score:.3} suit={suit_score:.3}) ==="
            ));
        }

        ctx.progress.completed_categories = (step + 1) as i32;
        ctx.publish_progress();
    }

    if scanned_tabs == 0 || owned_sketches.is_empty() {
        ctx.trace.issue(
            format!(
                "sketches: no_items_matched (tabs={tab_count} scanned_tabs={scanned_tabs} owned={})",
                owned_sketches.len()
            ),
            Some(&current_frame.bgr),
            Some("anomaly_sketches_empty"),
        );
    }

    // Build per-tab summary breakdown from catalog metadata (Ability, Stylish, Rare, Aroma, Cloak).
    let mut summaries = Vec::new();
    for (cls, key) in [(2u8, "sketches_ability"), (3u8, "sketches_stylish")] {
        let mut total = 0i32;
        let mut owned = 0i32;
        for suit in &catalog.suits {
            if suit.classification != cls {
                continue;
            }
            for c in &suit.comps {
                total += 1;
                if owned_sketches.contains(&c.obfs_id) {
                    owned += 1;
                }
            }
        }
        summaries.push(CategorySummary {
            id: key.to_string(),
            count: total,
            owned,
        });
    }
    for (items, key) in [
        (&catalog.rare_pieces, "sketches_rare"),
        (&catalog.aromas, "sketches_aroma"),
        (&catalog.momo_cloaks, "sketches_cloak"),
    ] {
        let owned = items
            .iter()
            .filter(|it| owned_sketches.contains(&it.obfs_id))
            .count() as i32;
        summaries.push(CategorySummary {
            id: key.to_string(),
            count: items.len() as i32,
            owned,
        });
    }

    ctx.trace.log(format!(
        "sketches finished: tabs={tab_count} scanned_tabs={scanned_tabs} owned={} sanity_issues={}",
        owned_sketches.len(),
        ctx.trace.sanity_issues.len()
    ));

    ctx.summaries = summaries;
    ctx.finish_progress();
    Ok(ExportData::Sketches(owned_sketches.into_iter().collect()))
}
