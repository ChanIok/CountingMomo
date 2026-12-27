mod grid;
mod layout;
mod vision;

use std::collections::BTreeMap;
use std::thread;
use std::time::{Duration, Instant};

use crate::core::{Error, error, error_with, text_key, with_detail};
use crate::features::catalog::ScanCatalog;
use crate::features::result::ExportData;
use crate::features::scan::capture::{self, Frame};
use crate::features::scan::context::{FRAME_TIMEOUT, STABLE_SECONDS, ScanContext, ScanInterrupt};
use crate::features::scan::modes::readables::grid::scan_readables_grid;
use crate::features::scan::modes::readables::layout::{
    CAPTURE_HEIGHT, CAPTURE_WIDTH, CHANNEL_TOLERANCE, COL_XS, COMPARISON_RECT, FIRST_ROW_Y,
    MAX_DIFF_FRACTION, PARK_X, PARK_Y, READABLES_TAB_CLICK, READABLES_TAB_INDEX,
    SCROLLED_MIN_ROW_TOP, SORT_BTN_CLICK, TILE_VIEW_LEFT, TILE_VIEW_RIGHT, UNMASKED_VIEW_BOTTOM,
};
use crate::features::scan::modes::readables::vision::{
    HeaderLangCandidates, TileOwnership, classify_tile, detect_active_left_tab,
    detect_header_language_candidates, load_search_template, parse_header_counts,
    search_header_score,
};
use crate::features::scan::shared::UiTransform;
use crate::features::scan::shared::visual::region_diff_fraction;
use crate::features::scan::types::{CategorySummary, Stage};
use crate::features::window;
use crate::vision::FloatImage;

const SEARCH_HEADER_MIN_SCORE: f64 = 0.65;
const HEADER_ANCHOR_DIRECT_MIN: f32 = 0.55;
const HEADER_ANCHOR_ACTIVE_MIN: f32 = 0.42;

/// Wait for the diagonal tile-grid reveal wave across the visible rows
/// to finish after switching tabs or toggling sort order, without fixed padding on fast/short grids.
fn wait_for_grid_wave_settle(
    ctx: &mut ScanContext,
    ui: &UiTransform,
    after_action: i64,
    timeout_detail: &str,
) -> Result<Frame, Error> {
    thread::sleep(Duration::from_millis(180));
    let mut frame = ctx.settled_frame_after(after_action, 4.2, true, true, timeout_detail)?;
    let lower_rect = [
        TILE_VIEW_LEFT,
        ui.design_h * 0.55,
        TILE_VIEW_RIGHT - TILE_VIEW_LEFT,
        UNMASKED_VIEW_BOTTOM - ui.design_h * 0.55,
    ];
    let deadline = Instant::now() + Duration::from_millis(1200);
    while Instant::now() < deadline {
        let Some(fresh) = ctx.capture_fresh_frame(140)? else {
            break;
        };
        let diff = region_diff_fraction(
            &frame.bgr,
            &fresh.bgr,
            ui,
            lower_rect,
            CHANNEL_TOLERANCE + 4,
        );
        frame = fresh;
        if diff < 0.002 {
            break;
        }
    }
    Ok(frame)
}

fn ensure_readables_tab(
    ctx: &mut ScanContext,
    ui: &UiTransform,
    catalog: &ScanCatalog,
    search_tpl: &FloatImage,
    mut frame: Frame,
) -> Result<(Frame, HeaderLangCandidates), Error> {
    let search_score = search_header_score(&frame.bgr, ui, search_tpl);
    let mut header_lang = detect_header_language_candidates(&frame.bgr, ui, catalog);
    let mut active_tab = detect_active_left_tab(&frame.bgr, ui);

    ctx.trace.log(format!(
        "readables entry check: search={search_score:.3} tab={active_tab:?} anchor={:?} raw_anchor={:?}",
        header_lang.candidates, header_lang.raw_best
    ));

    if search_score < SEARCH_HEADER_MIN_SCORE
        && header_lang.best_score() < HEADER_ANCHOR_DIRECT_MIN
        && active_tab.is_none()
    {
        return Err(with_detail(
            error_with("error.page.not_found", vec![text_key("mode.readables")]),
            format!(
                "search={search_score:.3} anchor={:.3}",
                header_lang.best_score()
            ),
        ));
    }

    if active_tab == Some(READABLES_TAB_INDEX)
        && header_lang.best_score() >= HEADER_ANCHOR_ACTIVE_MIN
    {
        return Ok((frame, header_lang));
    }

    let target = ctx.target;
    let tab_pt = ui.point(READABLES_TAB_CLICK[0] as f64, READABLES_TAB_CLICK[1] as f64);
    let park_pt = ui.point(PARK_X, PARK_Y);

    for attempt in 0..2 {
        ctx.set_stage(Stage::SwitchingCategory);
        let after_click = capture::source_time();
        window::click_and_park(&*ctx.control, &target, tab_pt, park_pt)?;
        frame = wait_for_grid_wave_settle(ctx, ui, after_click, "readables tab_switch_timeout")?;

        active_tab = detect_active_left_tab(&frame.bgr, ui);
        header_lang = detect_header_language_candidates(&frame.bgr, ui, catalog);
        ctx.trace.log(format!(
            "readables tab switch attempt={attempt}: tab={active_tab:?} anchor={:?}",
            header_lang.candidates
        ));
        if active_tab == Some(READABLES_TAB_INDEX)
            && header_lang.best_score() >= HEADER_ANCHOR_ACTIVE_MIN
        {
            return Ok((frame, header_lang));
        }
    }

    Err(with_detail(
        error_with("error.page.not_found", vec![text_key("mode.readables")]),
        format!(
            "readables_tab_inactive tab={active_tab:?} anchor={:.3}",
            header_lang.best_score()
        ),
    ))
}

/// Rewind the tile grid all the way to row 0 without parking between wheel bursts.
fn reset_grid_to_top(
    ctx: &mut ScanContext,
    ui: &UiTransform,
    catalog: &ScanCatalog,
    mut frame: Frame,
) -> Result<Frame, Error> {
    const MAX_REWIND_ROUNDS: usize = 4;
    let target = ctx.target;
    let scroll_pt = ui.point(COL_XS[1] + 200.0, 520.0);
    let park_pt = ui.point(PARK_X, PARK_Y);
    let check_rect = [
        TILE_VIEW_LEFT,
        SCROLLED_MIN_ROW_TOP,
        TILE_VIEW_RIGHT - TILE_VIEW_LEFT,
        UNMASKED_VIEW_BOTTOM - SCROLLED_MIN_ROW_TOP,
    ];
    let first_burst = catalog.readable_books.len().div_ceil(120) + 2;

    window::position_pointer(&*ctx.control, &target, scroll_pt)?;
    thread::sleep(Duration::from_millis(60));

    let mut settled = false;
    for round in 0..MAX_REWIND_ROUNDS {
        let ticks = if round == 0 { first_burst } else { 3 };
        for tick in 0..ticks {
            if tick > 0 {
                thread::sleep(Duration::from_millis(15));
            }
            window::wheel(&*ctx.control, &target, -window::MAX_WHEEL_NOTCHES)?;
        }
        thread::sleep(Duration::from_millis(60));
        let after_burst = capture::source_time();
        let next =
            ctx.settled_frame_after(after_burst, 1.5, false, false, "readables reset_top")?;
        let diff = region_diff_fraction(&frame.bgr, &next.bgr, ui, check_rect, CHANNEL_TOLERANCE);
        frame = next;
        if diff < 0.003 {
            ctx.trace
                .log(format!("readables reset_top settled at round={round}"));
            settled = true;
            break;
        }
    }

    if !settled {
        return Err(with_detail(
            error("error.scan.interrupted"),
            "readables reset_top did not settle",
        ));
    }

    window::park_pointer(&*ctx.control, &target, park_pt)?;
    thread::sleep(Duration::from_millis(40));
    let after_park = capture::source_time();
    ctx.settled_frame_after(after_park, 1.0, false, false, "readables reset_top_park")
}

/// Ensure default collected-first sorting when tile 0 appears uncollected despite owned books.
fn ensure_collected_first_sort(
    ctx: &mut ScanContext,
    ui: &UiTransform,
    mut frame: Frame,
    expected_owned: Option<usize>,
) -> Result<Frame, Error> {
    if expected_owned == Some(0) {
        return Ok(frame);
    }

    let first_tile = classify_tile(&frame.bgr, ui, COL_XS[0], FIRST_ROW_Y);
    if !matches!(first_tile, TileOwnership::Uncollected) {
        return Ok(frame);
    }

    let target = ctx.target;
    let sort_pt = ui.point(SORT_BTN_CLICK[0] as f64, SORT_BTN_CLICK[1] as f64);
    let park_pt = ui.point(PARK_X, PARK_Y);
    let after_click = capture::source_time();
    window::click_and_park(&*ctx.control, &target, sort_pt, park_pt)?;
    frame = wait_for_grid_wave_settle(ctx, ui, after_click, "readables sort_toggle_timeout")?;

    let after_tile = classify_tile(&frame.bgr, ui, COL_XS[0], FIRST_ROW_Y);
    ctx.trace.log(format!(
        "readables sort toggle: expected_owned={expected_owned:?} tile0 {first_tile:?} -> {after_tile:?}"
    ));

    // When header count was unavailable and toggling still shows uncollected, restore original sort.
    if expected_owned.is_none() && matches!(after_tile, TileOwnership::Uncollected) {
        let after_restore = capture::source_time();
        window::click_and_park(&*ctx.control, &target, sort_pt, park_pt)?;
        frame =
            wait_for_grid_wave_settle(ctx, ui, after_restore, "readables sort_restore_timeout")?;
    }

    Ok(frame)
}

fn build_province_summaries(
    catalog: &ScanCatalog,
    owned_book_indices: &[usize],
) -> Vec<CategorySummary> {
    let mut owned_flags = vec![false; catalog.readable_books.len()];
    for &idx in owned_book_indices {
        if idx < owned_flags.len() {
            owned_flags[idx] = true;
        }
    }

    let mut counts: BTreeMap<u8, (i32, i32)> = BTreeMap::new();
    for (idx, book) in catalog.readable_books.iter().enumerate() {
        let entry = counts.entry(book.province_id).or_insert((0, 0));
        entry.0 += 1;
        if owned_flags[idx] {
            entry.1 += 1;
        }
    }

    counts
        .into_iter()
        .map(|(province_id, (count, owned))| CategorySummary {
            id: format!("readable_prov_{province_id}"),
            count,
            owned,
        })
        .collect()
}

pub fn run(ctx: &mut ScanContext) -> Result<ExportData, ScanInterrupt> {
    let started = Instant::now();
    let catalog = ctx.load_catalog()?;
    let search_tpl = ctx.must(load_search_template())?;
    let target = ctx.prepare_window(CAPTURE_WIDTH, CAPTURE_HEIGHT)?;
    let ui = UiTransform::new(target.width, target.height);

    ctx.progress.planned_categories = 1;
    ctx.publish_progress();

    ctx.trace.log(format!(
        "readables start: target={}x{} regions={} books={}",
        target.width,
        target.height,
        catalog.readable_regions.len(),
        catalog.readable_books.len(),
    ));

    ctx.start_capture(capture::Settings {
        width: target.width,
        height: target.height,
        comparison_rect: COMPARISON_RECT.map(|v| (v as f64 * ui.scale).round() as i32),
        stable_seconds: STABLE_SECONDS,
        channel_tolerance: CHANNEL_TOLERANCE,
        max_diff_fraction: MAX_DIFF_FRACTION,
    })?;

    let initial = ctx.wait_frame(0, FRAME_TIMEOUT, false);
    let initial_frame = ctx.must(initial)?.ok_or_else(|| {
        ctx.fail(with_detail(
            error("error.scan.interrupted"),
            "readables initial timeout",
        ))
    })?;

    let verified = ensure_readables_tab(ctx, &ui, &catalog, &search_tpl, initial_frame);
    let (tab_frame, header_lang) = ctx.must(verified)?;

    let reset = reset_grid_to_top(ctx, &ui, &catalog, tab_frame);
    let frame = ctx.must(reset)?;

    let parsed_counts = parse_header_counts(&frame.bgr, &ui, &catalog, header_lang.top_lang());
    let expected_owned = parsed_counts.map(|(owned, _)| owned);
    ctx.trace.log(format!(
        "readables header: lang_candidates={:?} counts={parsed_counts:?}",
        header_lang.candidates
    ));

    let sorted = ensure_collected_first_sort(ctx, &ui, frame, expected_owned);
    let frame = ctx.must(sorted)?;

    ctx.progress.category = "readables".to_string();
    ctx.progress.category_count = 0;
    ctx.set_stage(Stage::Collecting);

    let first_tile = classify_tile(&frame.bgr, &ui, COL_XS[0], FIRST_ROW_Y);
    let owned_book_indices = if expected_owned == Some(0)
        && !matches!(first_tile, TileOwnership::Collected)
    {
        ctx.trace
            .log("readables: header reports 0 owned and tile 0 is not collected; skipping scroll");
        Vec::new()
    } else {
        let scanned = scan_readables_grid(
            ctx,
            &ui,
            &catalog,
            frame,
            &header_lang.candidates,
            expected_owned,
        );
        let grid_out = ctx.must(scanned)?;

        if let Some(expected) = expected_owned
            && grid_out.owned_book_indices.len() != expected
        {
            ctx.trace.issue(
                format!(
                    "readables: owned_count_mismatch resolved={} observed={} expected_header={expected} lang={}",
                    grid_out.owned_book_indices.len(),
                    grid_out.observed_collected,
                    grid_out.locked_lang,
                ),
                Some(&grid_out.last_frame),
                Some("anomaly_readables_count_mismatch"),
            );
        }
        grid_out.owned_book_indices
    };

    let editions: Vec<String> = owned_book_indices
        .iter()
        .map(|&idx| catalog.readable_books[idx].edition_id.clone())
        .collect();

    ctx.summaries = build_province_summaries(&catalog, &owned_book_indices);
    ctx.progress.completed_categories = 1;
    ctx.progress.category_count = editions.len() as i32;
    ctx.progress.accepted_count = editions.len() as i32;

    ctx.trace.log(format!(
        "readables finished: total_ms={} owned={} expected={expected_owned:?} provinces={} issues={}",
        started.elapsed().as_millis(),
        editions.len(),
        ctx.summaries.len(),
        ctx.trace.sanity_issues.len(),
    ));

    ctx.finish_progress();
    Ok(ExportData::Readables(editions))
}
