use std::collections::HashMap;

use crate::core::{Error, error, with_detail};
use crate::features::catalog::{CatalogItem, ReadableBookEntry, ScanCatalog};
use crate::features::scan::capture::Frame;
use crate::features::scan::context::ScanContext;
use crate::features::scan::modes::readables::layout::{
    CHANNEL_TOLERANCE, COL_COUNT, COL_XS, FIRST_ROW_Y, MAX_READABLE_SCROLLS, MIN_ROW_TOP, PARK_X,
    PARK_Y, READABLE_CARD_H, ROW_STEP, SCROLLED_MIN_ROW_TOP, TILE_VIEW_BOTTOM, TILE_VIEW_LEFT,
    TILE_VIEW_RIGHT, TILE_VIEW_TOP, TILE_W, UNMASKED_VIEW_BOTTOM,
};
use crate::features::scan::modes::readables::vision::{
    TileInks, TileOwnership, TileScoreSummary, classify_tile, extract_tile_inks,
    refine_readable_phase, resolve_borderline_collected, sample_row_border_profile,
    score_tile_for_lang, summarize_book_scores,
};
use crate::features::scan::shared::UiTransform;
use crate::features::scan::shared::grid::{
    ShiftStrip, align_start_row, first_row_y, report_resolution_issues, scroll_and_measure_shift,
    visible_row_ys,
};
use crate::features::scan::shared::matcher::resolve_unique_matches_with_margins;
use crate::features::scan::shared::visual::region_diff_fraction;
use crate::features::window;
use crate::vision::BgrImage;

const RESOLVE_MIN_SCORE: f64 = 0.25;
const LOW_CONF_SCORE: f64 = 0.45;
const LOW_CONF_MARGIN: f64 = 0.03;

/// Tie-break bonus for candidates consistent with catalog display order between
/// surrounding high-confidence anchors.
const MONOTONIC_TIGHT_BRACKET_BONUS: f64 = 0.12;
const MONOTONIC_ORDER_BONUS: f64 = 0.08;
const MONOTONIC_EDGE_BONUS: f64 = 0.015;
const PREREQ_PREFERENCE_BONUS: f64 = 0.002;
const ANCHOR_MIN_SCORE: f64 = 0.65;
const ANCHOR_MIN_MARGIN: f64 = 0.08;
const DUP_SWAP_MAX_GAP: f64 = 0.05;

pub(super) struct GridScanOutput {
    pub owned_book_indices: Vec<usize>,
    pub locked_lang: usize,
    pub observed_collected: usize,
    pub last_frame: BgrImage,
}

struct ObservedTile {
    scores: Vec<f64>,
    frames: u32,
    global_row: usize,
    col: usize,
    best_book_idx: usize,
    best_score: f64,
    margin: f64,
}

struct CapturedTile {
    col: usize,
    inks: TileInks,
}

struct CapturedRow {
    ry: f64,
    tiles: Vec<CapturedTile>,
    saw_uncollected: bool,
    saw_empty: bool,
}

struct ScoredRow {
    top1_ids: Vec<Option<u32>>,
    tiles: Vec<(usize, TileScoreSummary)>,
}

struct GlobalResolution {
    owned_book_indices: Vec<usize>,
    unresolved: Vec<String>,
    low_conf: Vec<String>,
}

struct PageCapture {
    rows: Vec<CapturedRow>,
    hover_pts: Vec<(f64, f64)>,
    hit_uncollected: bool,
    saw_empty: bool,
}

/// Required consecutive uncollected tiles to early-stop when `observed < expected_owned` or
/// when the header counter could not be parsed. Once `observed >= expected_owned`, a single
/// confirmed uncollected tile stops immediately.
fn required_uncollected_stop_run(
    total_collected_so_far: usize,
    expected_owned: Option<usize>,
) -> usize {
    match expected_owned {
        Some(exp) if total_collected_so_far >= exp => 1,
        _ => 3,
    }
}

/// Inspect all readable rows on a single page, extracting ink patches for collected tiles and
/// confirming the collected->uncollected boundary without prematurely truncating on an isolated
/// low-contrast tile before `expected_owned`.
fn capture_page_tiles(
    ctx: &mut ScanContext,
    frame: &mut Frame,
    catalog: &ScanCatalog,
    row_ys: &[f64],
    observed_before_page: usize,
    expected_owned: Option<usize>,
) -> Result<PageCapture, Error> {
    let mut confirmed_frame = false;
    let mut rows: Vec<CapturedRow> = Vec::with_capacity(row_ys.len());
    let mut hover_pts = Vec::new();
    let mut hit_uncollected = false;
    let mut saw_empty = false;
    let mut page_collected = 0usize;
    let mut pending_suspects: Vec<(usize, usize, f64, f64)> = Vec::new();

    'rows: for &ry in row_ys {
        ctx.check_window()?;
        let row_idx = rows.len();
        rows.push(CapturedRow {
            ry,
            tiles: Vec::with_capacity(COL_COUNT),
            saw_uncollected: false,
            saw_empty: false,
        });

        for (col, &cx) in COL_XS.iter().enumerate() {
            let total_so_far = observed_before_page + page_collected;
            let mut state = classify_tile(&frame.bgr, cx, ry);

            // Re-capture once before accepting a borderline tile or stopping early before expected_owned.
            let confirm_uncollected = matches!(state, TileOwnership::Uncollected)
                && expected_owned.is_none_or(|exp| total_so_far < exp);
            if !confirmed_frame
                && (matches!(state, TileOwnership::Borderline { .. }) || confirm_uncollected)
                && let Some(fresh) = ctx.capture_fresh_frame(180)?
            {
                *frame = fresh;
                confirmed_frame = true;
                state = classify_tile(&frame.bgr, cx, ry);
            }

            let is_collected = match state {
                TileOwnership::Empty => {
                    if let Some(&(first_suspect_row, _, _, _)) = pending_suspects.first() {
                        rows[first_suspect_row].saw_uncollected = true;
                        hit_uncollected = true;
                    }
                    rows[row_idx].saw_empty = true;
                    saw_empty = true;
                    break 'rows;
                }
                TileOwnership::Collected => true,
                TileOwnership::Uncollected => false,
                TileOwnership::Borderline { mean, std } => {
                    let decided = resolve_borderline_collected(mean, std);
                    ctx.trace.log(format!(
                        "  readables borderline tile y={ry:.0} c={col} mean={mean:.1} std={std:.1} -> collected={decided}"
                    ));
                    decided
                }
            };

            hover_pts.push((cx + TILE_W * 0.5, ry + 90.0));
            if !is_collected {
                pending_suspects.push((row_idx, col, cx, ry));
                let stop_run = required_uncollected_stop_run(total_so_far, expected_owned);
                if pending_suspects.len() >= stop_run {
                    let first_suspect_row = pending_suspects[0].0;
                    rows[first_suspect_row].saw_uncollected = true;
                    rows.truncate(first_suspect_row + 1);
                    hit_uncollected = true;
                    break 'rows;
                }
                continue;
            }

            // A subsequent collected tile proves any buffered dark/borderline tile was interior to
            // the collected block rather than the collected->uncollected boundary.
            if !pending_suspects.is_empty() {
                for (s_row, s_col, s_cx, s_ry) in pending_suspects.drain(..) {
                    ctx.trace.log(format!(
                        "  readables rescued interior dark tile y={s_ry:.0} c={s_col} before confirmed collected tile"
                    ));
                    let inks = extract_tile_inks(&frame.bgr, catalog, s_cx, s_ry);
                    rows[s_row].tiles.push(CapturedTile { col: s_col, inks });
                    page_collected += 1;
                }
            }

            let inks = extract_tile_inks(&frame.bgr, catalog, cx, ry);
            rows[row_idx].tiles.push(CapturedTile { col, inks });
            page_collected += 1;
        }
    }

    // Drop any trailing unconfirmed uncollected rows at the very bottom of an intermediate page so
    // the next scroll re-evaluates them cleanly with full multi-tile lookahead.
    if !hit_uncollected
        && !saw_empty
        && let Some(&(first_suspect_row, _, _, _)) = pending_suspects.first()
    {
        if rows[first_suspect_row].tiles.is_empty() {
            rows.truncate(first_suspect_row);
        } else {
            rows.truncate(first_suspect_row + 1);
        }
    }

    Ok(PageCapture {
        rows,
        hover_pts,
        hit_uncollected,
        saw_empty,
    })
}

const LANG_LOCK_SAMPLE_TILES: usize = 12;

fn score_tiles_parallel(
    catalog: &ScanCatalog,
    tiles: &[&CapturedTile],
    lang: usize,
) -> Vec<TileScoreSummary> {
    let n = tiles.len();
    if n == 0 {
        return Vec::new();
    }
    if n <= 2 {
        return tiles
            .iter()
            .map(|tile| score_tile_for_lang(&tile.inks, catalog, lang))
            .collect();
    }

    let workers = std::thread::available_parallelism()
        .map_or(4, |p| p.get())
        .clamp(1, n);
    let chunk_size = n.div_ceil(workers);
    let chunks: Vec<Vec<TileScoreSummary>> = std::thread::scope(|scope| {
        let handles: Vec<_> = tiles
            .chunks(chunk_size)
            .map(|chunk| {
                scope.spawn(move || {
                    chunk
                        .iter()
                        .map(|tile| score_tile_for_lang(&tile.inks, catalog, lang))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("readables tile scoring worker panicked"))
            .collect()
    });

    let mut out = Vec::with_capacity(n);
    for chunk in chunks {
        out.extend(chunk);
    }
    out
}

fn assemble_scored_rows(
    captured_rows: &[CapturedRow],
    summaries: Vec<TileScoreSummary>,
) -> Vec<ScoredRow> {
    let mut iter = summaries.into_iter();
    captured_rows
        .iter()
        .map(|row| {
            let mut top1_ids = vec![None; COL_COUNT];
            let mut tiles = Vec::with_capacity(row.tiles.len());
            for tile in &row.tiles {
                let summary = iter.next().expect("tile score summary count mismatch");
                if summary.best_score >= RESOLVE_MIN_SCORE {
                    top1_ids[tile.col] = Some(summary.best_book_idx as u32);
                }
                tiles.push((tile.col, summary));
            }
            ScoredRow { top1_ids, tiles }
        })
        .collect()
}

/// Lock ambiguous top-2 header language candidates by scoring up to `LANG_LOCK_SAMPLE_TILES`
/// page-0 collected tiles in parallel, then scoring any remaining tiles once for the winner.
fn lock_language_on_first_page(
    ctx: &mut ScanContext,
    catalog: &ScanCatalog,
    candidates: &[(usize, f32)],
    captured_rows: &[CapturedRow],
) -> (usize, Vec<ScoredRow>) {
    let default_lang = candidates.first().map_or(0, |&(l, _)| l);
    let flat: Vec<&CapturedTile> = captured_rows
        .iter()
        .flat_map(|row| row.tiles.iter())
        .collect();

    if candidates.len() <= 1 || flat.is_empty() {
        let summaries = score_tiles_parallel(catalog, &flat, default_lang);
        return (default_lang, assemble_scored_rows(captured_rows, summaries));
    }

    let (lang0, anchor0) = candidates[0];
    let (lang1, anchor1) = candidates[1];
    let sample_len = flat.len().min(LANG_LOCK_SAMPLE_TILES);
    let sample = &flat[..sample_len];

    let scored0 = score_tiles_parallel(catalog, sample, lang0);
    let scored1 = score_tiles_parallel(catalog, sample, lang1);
    let sum0: f64 = scored0.iter().map(|s| s.best_score.max(0.0)).sum();
    let sum1: f64 = scored1.iter().map(|s| s.best_score.max(0.0)).sum();
    let chosen = if sum1 > sum0 + 1e-6 { lang1 } else { lang0 };

    ctx.trace.log(format!(
        "readables lang_lock: sample={sample_len}/{} cand0=(lang={lang0},anchor={anchor0:.3},tiles={sum0:.3}) vs cand1=(lang={lang1},anchor={anchor1:.3},tiles={sum1:.3}) -> lang={chosen}",
        flat.len(),
    ));

    let mut winning_scores = if chosen == lang1 { scored1 } else { scored0 };
    if sample_len < flat.len() {
        let rest = score_tiles_parallel(catalog, &flat[sample_len..], chosen);
        winning_scores.extend(rest);
    }
    (chosen, assemble_scored_rows(captured_rows, winning_scores))
}

fn score_captured_rows(
    catalog: &ScanCatalog,
    captured_rows: &[CapturedRow],
    lang: usize,
) -> Vec<ScoredRow> {
    let flat: Vec<&CapturedTile> = captured_rows
        .iter()
        .flat_map(|row| row.tiles.iter())
        .collect();
    let summaries = score_tiles_parallel(catalog, &flat, lang);
    assemble_scored_rows(captured_rows, summaries)
}

/// Globally assign observed collected tiles 1-to-1 to distinct catalog books with monotonic order
/// tie-breaking and prerequisite (`dep_book_idx`) resolution for duplicate-title pairs.
fn resolve_readables_global(
    observed: &[ObservedTile],
    books: &[ReadableBookEntry],
) -> GlobalResolution {
    let n_obs = observed.len();
    let n_books = books.len();
    if n_obs == 0 || n_books == 0 {
        return GlobalResolution {
            owned_book_indices: Vec::new(),
            unresolved: Vec::new(),
            low_conf: Vec::new(),
        };
    }

    let proxy_items: Vec<CatalogItem> = (0..n_books)
        .map(|idx| CatalogItem {
            obfs_id: idx as u32,
            quality: 0,
            prop: 0,
            icon_idx: 0,
        })
        .collect();

    // Pass 1: raw scores + tiny preference for non-dependent prerequisite books to identify anchors.
    let mut pass1_scores: Vec<Vec<f64>> = observed
        .iter()
        .map(|tile| {
            tile.scores
                .iter()
                .enumerate()
                .map(|(b_idx, &s)| {
                    if s >= RESOLVE_MIN_SCORE && books[b_idx].dep_book_idx.is_none() {
                        s + PREREQ_PREFERENCE_BONUS
                    } else {
                        s
                    }
                })
                .collect()
        })
        .collect();

    let pass1 = resolve_unique_matches_with_margins(
        &pass1_scores,
        &proxy_items,
        RESOLVE_MIN_SCORE,
        f64::NEG_INFINITY,
    );

    let anchors: Vec<Option<usize>> = (0..n_obs)
        .map(|i| {
            let m = pass1[i]?;
            let obs = &observed[i];
            if obs.best_score >= ANCHOR_MIN_SCORE && obs.margin >= ANCHOR_MIN_MARGIN {
                Some(m.obfs_id as usize)
            } else {
                None
            }
        })
        .collect();

    // Pass 2: add monotonic catalog-order tie-break bonus between surrounding anchors in the same
    // monotonic segment (naturally preserving any session-unread prefix before the wrap point).
    for (i, row) in pass1_scores.iter_mut().enumerate() {
        let prev_anchor = (0..i).rev().find_map(|p| anchors[p]);
        let next_anchor = (i + 1..n_obs).find_map(|q| anchors[q]);

        for (b_idx, score) in row.iter_mut().enumerate() {
            if *score < RESOLVE_MIN_SCORE {
                continue;
            }
            let bonus = match (prev_anchor, next_anchor) {
                (Some(lo), Some(hi)) if lo < hi && b_idx > lo && b_idx < hi => {
                    if hi - lo <= 6 {
                        MONOTONIC_TIGHT_BRACKET_BONUS
                    } else {
                        MONOTONIC_ORDER_BONUS
                    }
                }
                (Some(lo), Some(hi)) if lo > hi && (b_idx > lo || b_idx < hi) => {
                    // Across an unread-prefix wrap, either tail of unread or head of read fits.
                    MONOTONIC_EDGE_BONUS
                }
                (Some(lo), None) if b_idx > lo => MONOTONIC_EDGE_BONUS,
                (None, Some(hi)) if b_idx < hi => MONOTONIC_EDGE_BONUS,
                _ => 0.0,
            };
            *score += bonus;
        }
    }

    let pass2 = resolve_unique_matches_with_margins(
        &pass1_scores,
        &proxy_items,
        RESOLVE_MIN_SCORE,
        LOW_CONF_SCORE,
    );

    let mut assigned: Vec<Option<usize>> = pass2
        .iter()
        .map(|opt| opt.map(|m| m.obfs_id as usize))
        .collect();
    let mut owned = vec![false; n_books];
    for &opt in &assigned {
        if let Some(b_idx) = opt {
            owned[b_idx] = true;
        }
    }

    // Duplicate-title prerequisite invariant: when a book depends on an earlier same-region book
    // via `dep_book_idx` and only one of the pair is owned, assign it to the prerequisite book.
    loop {
        let mut swapped = false;
        for (tile_idx, slot) in assigned.iter_mut().enumerate() {
            let Some(b_idx) = *slot else { continue };
            let Some(prereq_u16) = books[b_idx].dep_book_idx else {
                continue;
            };
            let prereq_idx = prereq_u16 as usize;
            if prereq_idx >= b_idx || owned[prereq_idx] {
                continue;
            }
            if books[prereq_idx].region_idx != books[b_idx].region_idx {
                continue;
            }
            let s_cur = observed[tile_idx]
                .scores
                .get(b_idx)
                .copied()
                .unwrap_or(-1.0);
            let s_pre = observed[tile_idx]
                .scores
                .get(prereq_idx)
                .copied()
                .unwrap_or(-1.0);
            if s_pre >= RESOLVE_MIN_SCORE && s_cur - s_pre <= DUP_SWAP_MAX_GAP {
                owned[b_idx] = false;
                owned[prereq_idx] = true;
                *slot = Some(prereq_idx);
                swapped = true;
            }
        }
        if !swapped {
            break;
        }
    }

    let mut unresolved = Vec::new();
    let mut low_conf = Vec::new();
    for (tile_idx, opt_b) in assigned.iter().enumerate() {
        let obs = &observed[tile_idx];
        if let Some(b_idx) = *opt_b {
            let raw_s = obs.scores.get(b_idx).copied().unwrap_or(0.0);
            let margin = pass2[tile_idx].map_or(0.0, |m| m.margin);
            if raw_s < LOW_CONF_SCORE && margin < LOW_CONF_MARGIN {
                low_conf.push(format!(
                    "r{}c{}({},sc={raw_s:.3},m={margin:.3},f={})",
                    obs.global_row, obs.col, books[b_idx].edition_id, obs.frames
                ));
            }
        } else {
            let top_ed = books
                .get(obs.best_book_idx)
                .map(|b| b.edition_id.as_str())
                .unwrap_or("?");
            unresolved.push(format!(
                "r{}c{}(best={:.3},m={:.3},top1={top_ed})",
                obs.global_row, obs.col, obs.best_score, obs.margin
            ));
        }
    }

    let owned_book_indices: Vec<usize> = owned
        .into_iter()
        .enumerate()
        .filter_map(|(idx, is_owned)| is_owned.then_some(idx))
        .collect();

    GlobalResolution {
        owned_book_indices,
        unresolved,
        low_conf,
    }
}

const INITIAL_SCROLL_NOTCHES: i32 = 110;
const KEEP_OVERLAP_ROWS: usize = 3;

/// Compute the integer row advance from the current page's first inspected row (`prev_first_y`)
/// to the next page's first inspected row (`next_first_y`), handling changes in `min_top` across
/// the unmasked top edge (`MIN_ROW_TOP -> SCROLLED_MIN_ROW_TOP`) and sub-pixel phase refinement.
fn compute_row_advance(
    prev_first_y: f64,
    next_first_y: f64,
    disp_px: f64,
    phase_corr: f64,
) -> usize {
    ((next_first_y - prev_first_y + disp_px - phase_corr) / ROW_STEP)
        .round()
        .max(0.0) as usize
}

pub(super) fn scan_readables_grid(
    ctx: &mut ScanContext,
    ui: &UiTransform,
    catalog: &ScanCatalog,
    initial_frame: Frame,
    lang_candidates: &[(usize, f32)],
    expected_owned: Option<usize>,
) -> Result<GridScanOutput, Error> {
    let target = ctx.target;
    let key = "readables";
    let park_pt = ui.point(PARK_X, PARK_Y);
    let grid_rect = [
        TILE_VIEW_LEFT,
        TILE_VIEW_TOP,
        TILE_VIEW_RIGHT - TILE_VIEW_LEFT,
        TILE_VIEW_BOTTOM - TILE_VIEW_TOP,
    ];
    // Keep fallback scroll points inside the top visible monitor band to avoid window panning.
    let fallback_scroll_bounds: [i32; 4] = [
        318,
        260,
        1818i32.min(target.width - 8),
        920i32.min(target.height - 40),
    ];
    let row_step_px = ROW_STEP.round() as i32;

    let mut observed: Vec<ObservedTile> = Vec::new();
    let mut obs_index: HashMap<(usize, usize), usize> = HashMap::new();
    let mut row_top1_ids: Vec<Vec<Option<u32>>> = Vec::new();
    let mut prev_frame = initial_frame;
    let mut phase = FIRST_ROW_Y;
    let mut accepted_rows = 0usize;
    let mut prev_start_row = 0usize;
    let mut scrolled_from_top = false;
    let mut bottom_rescanned = false;
    let mut pixels_per_notch = 0.0f64;
    let mut ref_profile: Vec<f64> = Vec::new();
    let mut locked_lang = lang_candidates.first().map_or(0, |&(l, _)| l);
    let mut exit_reason = "scroll_limit";

    for scroll_idx in 0..=MAX_READABLE_SCROLLS {
        ctx.check_window()?;

        // Skip top and bottom list edge fade bands so darkened collected icons never misclassify.
        let min_top = if scrolled_from_top {
            SCROLLED_MIN_ROW_TOP
        } else {
            MIN_ROW_TOP
        };
        let view_bottom = if bottom_rescanned {
            TILE_VIEW_BOTTOM
        } else {
            UNMASKED_VIEW_BOTTOM
        };
        let row_ys = visible_row_ys(phase, min_top, ROW_STEP, READABLE_CARD_H, view_bottom);
        if row_ys.is_empty() {
            exit_reason = "no_readable_rows";
            break;
        }
        let prev_first_y = row_ys[0];

        let PageCapture {
            rows: captured_rows,
            hover_pts,
            hit_uncollected,
            saw_empty,
        } = capture_page_tiles(
            ctx,
            &mut prev_frame,
            catalog,
            &row_ys,
            observed.len(),
            expected_owned,
        )?;

        if scroll_idx == 0 && captured_rows.iter().any(|r| !r.tiles.is_empty()) {
            let profile_ys: Vec<f64> = captured_rows.iter().map(|r| r.ry).collect();
            ref_profile = sample_row_border_profile(&prev_frame.bgr, &profile_ys);
        }

        let scored_rows = if scroll_idx == 0 {
            let (lang, rows) =
                lock_language_on_first_page(ctx, catalog, lang_candidates, &captured_rows);
            locked_lang = lang;
            rows
        } else {
            score_captured_rows(catalog, &captured_rows, locked_lang)
        };
        ctx.check_window()?;

        let estimated_start = if scroll_idx == 0 { 0 } else { prev_start_row };
        let current_start_row = if scroll_idx == 0 {
            0
        } else {
            let (snapped, matches) =
                align_start_row(&scored_rows, &row_top1_ids, estimated_start, 2, |r| {
                    &r.top1_ids
                });
            if snapped != estimated_start {
                ctx.trace.log(format!(
                    "  {key} p={scroll_idx} overlap_snap: est={estimated_start} -> snapped={snapped} (matches={matches})"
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
            return Err(with_detail(
                error("error.scan.interrupted"),
                "readables scroll skipped rows",
            ));
        }

        let first_new = accepted_rows.saturating_sub(current_start_row);
        let mut new_tiles_this_page = 0usize;
        let mut row_summaries = Vec::with_capacity(scored_rows.len());

        for (rel_idx, (cap_row, scored_row)) in captured_rows.iter().zip(scored_rows).enumerate() {
            let global_row = current_start_row + rel_idx;
            let count = scored_row.tiles.len();
            if count > 0 {
                accepted_rows = accepted_rows.max(global_row + 1);
            }

            if rel_idx < first_new && count > 0 {
                for (col, summary) in scored_row.tiles {
                    if let Some(&obs_idx) = obs_index.get(&(global_row, col)) {
                        let existing = &mut observed[obs_idx];
                        let w_prev = existing.frames as f64;
                        let w_next = w_prev + 1.0;
                        for (dst, &src) in existing.scores.iter_mut().zip(summary.scores.iter()) {
                            if *dst > -0.5 && src > -0.5 {
                                *dst = (*dst * w_prev + src) / w_next;
                            } else if src > *dst {
                                *dst = src;
                            }
                        }
                        existing.frames += 1;
                        let (best_idx, best_s, margin) = summarize_book_scores(&existing.scores);
                        existing.best_book_idx = best_idx;
                        existing.best_score = best_s;
                        existing.margin = margin;
                    }
                }
            } else if rel_idx >= first_new && count > 0 {
                for (col, summary) in scored_row.tiles {
                    if summary.best_score < RESOLVE_MIN_SCORE {
                        ctx.trace.log(format!(
                            "  {key} weak_tile r{global_row}c{col} y={:.0} best={:.3} m={:.3} reg={}({:.3})",
                            cap_row.ry,
                            summary.best_score,
                            summary.margin,
                            summary.best_region_idx,
                            summary.best_region_score,
                        ));
                    }
                    let obs_idx = observed.len();
                    obs_index.insert((global_row, col), obs_idx);
                    observed.push(ObservedTile {
                        scores: summary.scores,
                        frames: 1,
                        global_row,
                        col,
                        best_book_idx: summary.best_book_idx,
                        best_score: summary.best_score,
                        margin: summary.margin,
                    });
                    new_tiles_this_page += 1;
                }

                while row_top1_ids.len() < global_row {
                    row_top1_ids.push(Vec::new());
                }
                if global_row == row_top1_ids.len() {
                    row_top1_ids.push(scored_row.top1_ids);
                }
            }

            let suffix = if cap_row.saw_uncollected {
                "[uncol]"
            } else if cap_row.saw_empty {
                "[empty]"
            } else {
                ""
            };
            row_summaries.push(format!(
                "r{global_row}@{:.0}:{count}/{COL_COUNT}{suffix}",
                cap_row.ry
            ));
        }

        let count_now = observed.len() as i32;
        ctx.progress.accepted_count = count_now;
        ctx.progress.category_count = count_now;
        ctx.publish_progress();

        ctx.trace.log(format!(
            "{key} p={scroll_idx} phase={phase:.1} [{}] new={new_tiles_this_page} obs={}",
            row_summaries.join(" "),
            observed.len(),
        ));

        if hit_uncollected {
            exit_reason = "early_stop_uncollected";
            break;
        }
        if saw_empty {
            exit_reason = "end_of_list_empty_slot";
            break;
        }
        if bottom_rescanned {
            exit_reason = "confirmed_at_bottom_after_rescan";
            break;
        }

        let (strip_y, strip_h) = if row_ys.len() >= 3 {
            let y0 = row_ys[row_ys.len() - 2] + 20.0;
            let y1 = row_ys[row_ys.len() - 1] + 150.0;
            (y0, (y1 - y0).max(130.0))
        } else {
            (*row_ys.last().unwrap() + 20.0, 130.0)
        };

        let readable_rows = row_ys.len();
        let max_safe_scroll = (strip_y - (SCROLLED_MIN_ROW_TOP + 20.0)).max(ROW_STEP);
        let notches = if pixels_per_notch > 0.0 {
            let target_px = (((readable_rows.saturating_sub(KEEP_OVERLAP_ROWS)).max(1) as f64)
                * ROW_STEP)
                .min(max_safe_scroll);
            (target_px / pixels_per_notch)
                .floor()
                .clamp(1.0, window::MAX_WHEEL_NOTCHES as f64) as i32
        } else {
            INITIAL_SCROLL_NOTCHES
        };

        let strip = ShiftStrip {
            x: (TILE_VIEW_LEFT + 18.0).round() as i32,
            y: strip_y.round() as i32,
            w: (TILE_VIEW_RIGHT - TILE_VIEW_LEFT - 36.0).round() as i32,
            h: strip_h.round() as i32,
            min_y: SCROLLED_MIN_ROW_TOP.round() as i32,
            fb_y: (*row_ys.last().unwrap() + 20.0).round() as i32,
            fb_h: 130,
            row_step_px,
        };

        let moved = scroll_and_measure_shift(
            ctx,
            ui,
            &prev_frame.bgr,
            key,
            scroll_idx,
            &hover_pts,
            &fallback_scroll_bounds,
            park_pt,
            notches,
            strip,
        )?;

        let Some(mv) = moved else {
            let Some(latest) = ctx.capture_fresh_frame(120)? else {
                return Err(with_detail(
                    error("error.scan.interrupted"),
                    "readables bottom confirmation timeout",
                ));
            };
            let grid_diff = region_diff_fraction(
                &prev_frame.bgr,
                &latest.bgr,
                ui,
                grid_rect,
                CHANNEL_TOLERANCE,
            );
            if grid_diff < 0.005 {
                bottom_rescanned = true;
                prev_start_row = current_start_row;
                prev_frame = latest;
                continue;
            }
            ctx.trace.issue(
                format!("{key} p={scroll_idx}: scroll_stalled grid_diff={grid_diff:.4}"),
                Some(&latest.bgr),
                Some("anomaly_readables_stalled"),
            );
            return Err(with_detail(
                error("error.scan.interrupted"),
                "readables unaligned scroll",
            ));
        };
        if scroll_idx == MAX_READABLE_SCROLLS {
            return Err(with_detail(
                error("error.scan.interrupted"),
                "readables scroll limit",
            ));
        }

        // Update wheel calibration EMA from normal full-stride scrolls (skipping tiny end bounces).
        if mv.disp_px >= 40.0 && mv.score >= 0.80 {
            let sample_ppn = mv.disp_px / mv.notches as f64;
            if pixels_per_notch <= 0.0 {
                pixels_per_notch = sample_ppn;
            } else if sample_ppn >= pixels_per_notch * 0.65 {
                pixels_per_notch = pixels_per_notch * 0.7 + sample_ppn * 0.3;
            }
        }

        let mut next_phase = phase - mv.disp_px;
        let lock_rows = visible_row_ys(
            next_phase,
            SCROLLED_MIN_ROW_TOP,
            ROW_STEP,
            READABLE_CARD_H,
            UNMASKED_VIEW_BOTTOM,
        );
        let phase_corr = refine_readable_phase(&mv.frame.bgr, &lock_rows, &ref_profile);
        next_phase += phase_corr;

        let next_first_y = first_row_y(next_phase, SCROLLED_MIN_ROW_TOP, ROW_STEP);
        let advance = compute_row_advance(prev_first_y, next_first_y, mv.disp_px, phase_corr);

        ctx.trace.log(format!(
            "  {key} p={scroll_idx} scrolled notches={} disp={:.2}px score={:.3} m={:.3} corr={phase_corr:+.2}px adv={advance} ppn={pixels_per_notch:.2}",
            mv.notches, mv.disp_px, mv.score, mv.margin
        ));

        scrolled_from_top = true;
        prev_start_row = current_start_row + advance;
        phase = next_phase;
        prev_frame = mv.frame;
    }

    let resolution = resolve_readables_global(&observed, &catalog.readable_books);
    report_resolution_issues(
        &mut ctx.trace,
        key,
        observed.len(),
        &resolution.unresolved,
        &resolution.low_conf,
        &prev_frame.bgr,
    );

    ctx.trace.log(format!(
        "{key} DONE exit={exit_reason} lang={locked_lang} rows={accepted_rows} observed={} resolved={} unresolved={} low_conf={}",
        observed.len(),
        resolution.owned_book_indices.len(),
        resolution.unresolved.len(),
        resolution.low_conf.len(),
    ));

    Ok(GridScanOutput {
        owned_book_indices: resolution.owned_book_indices,
        locked_lang,
        observed_collected: observed.len(),
        last_frame: prev_frame.bgr,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::catalog::{LANG_COUNT, PackedTextMask};

    fn dummy_book(
        edition_id: &str,
        region_idx: u8,
        dep_book_idx: Option<u16>,
    ) -> ReadableBookEntry {
        ReadableBookEntry {
            edition_id: edition_id.to_string(),
            province_id: 1,
            region_idx,
            dep_book_idx,
            title_masks: std::array::from_fn(|_| PackedTextMask::default()),
        }
    }

    fn obs_from_scores(row: usize, col: usize, scores: Vec<f64>) -> ObservedTile {
        let (best_book_idx, best_score, margin) = summarize_book_scores(&scores);
        ObservedTile {
            scores,
            frames: 1,
            global_row: row,
            col,
            best_book_idx,
            best_score,
            margin,
        }
    }

    #[test]
    fn duplicate_title_pair_prefers_prerequisite_when_only_one_is_owned() {
        let books = vec![
            dummy_book("book_106", 0, None),
            dummy_book("book_107", 0, None),
            dummy_book("book_108", 0, Some(1)),
            dummy_book("book_109", 0, None),
        ];

        // Single owned copy slightly noisy toward 108 -> invariant swaps to prerequisite 107.
        let single_obs = vec![
            obs_from_scores(0, 0, vec![0.92, 0.10, 0.10, 0.10]),
            obs_from_scores(0, 1, vec![0.10, 0.87, 0.88, 0.10]),
            obs_from_scores(0, 2, vec![0.10, 0.10, 0.10, 0.91]),
        ];
        let res_single = resolve_readables_global(&single_obs, &books);
        assert_eq!(res_single.owned_book_indices, vec![0, 1, 3]);

        // Both copies owned -> assigns both 107 and 108 cleanly.
        let both_obs = vec![
            obs_from_scores(0, 0, vec![0.92, 0.10, 0.10, 0.10]),
            obs_from_scores(0, 1, vec![0.10, 0.88, 0.88, 0.10]),
            obs_from_scores(0, 2, vec![0.10, 0.88, 0.88, 0.10]),
            obs_from_scores(1, 0, vec![0.10, 0.10, 0.10, 0.91]),
        ];
        let res_both = resolve_readables_global(&both_obs, &books);
        assert_eq!(res_both.owned_book_indices, vec![0, 1, 2, 3]);
    }

    #[test]
    fn monotonic_order_bonus_breaks_ties_and_tolerates_unread_prefix() {
        let books: Vec<ReadableBookEntry> = (0..6)
            .map(|i| dummy_book(&format!("book_{i}"), 0, None))
            .collect();

        // Tile 0 is an unread prefix item (book 5), followed by sorted anchors 0, ambiguous (1 vs 4), anchor 2.
        let obs = vec![
            obs_from_scores(0, 0, vec![0.10, 0.10, 0.10, 0.10, 0.10, 0.93]),
            obs_from_scores(0, 1, vec![0.94, 0.10, 0.10, 0.10, 0.10, 0.10]),
            obs_from_scores(0, 2, vec![0.10, 0.80, 0.10, 0.10, 0.805, 0.10]),
            obs_from_scores(1, 0, vec![0.10, 0.10, 0.95, 0.10, 0.10, 0.10]),
        ];
        let res = resolve_readables_global(&obs, &books);
        assert_eq!(res.owned_book_indices, vec![0, 1, 2, 5]);
        assert!(res.unresolved.is_empty());
        assert_eq!(LANG_COUNT, 12);
    }

    #[test]
    fn row_advance_stays_exact_across_top_fade_transition_and_subsequent_scrolls() {
        // Page 0: unmasked from top (`MIN_ROW_TOP = 178.0`) through `UNMASKED_VIEW_BOTTOM = 7008.0`.
        let p0_phase = FIRST_ROW_Y;
        let p0_rows = visible_row_ys(
            p0_phase,
            MIN_ROW_TOP,
            ROW_STEP,
            READABLE_CARD_H,
            UNMASKED_VIEW_BOTTOM,
        );
        assert_eq!(p0_rows.len(), 37);
        assert_eq!(p0_rows[0], FIRST_ROW_Y);

        // Scroll 0 -> 1: `min_top` shifts from 178.0 to 756.0 (`SCROLLED_MIN_ROW_TOP`).
        let disp0 = 3520.0;
        let corr0 = 0.75;
        let p1_phase = p0_phase - disp0 + corr0;
        let p1_rows = visible_row_ys(
            p1_phase,
            SCROLLED_MIN_ROW_TOP,
            ROW_STEP,
            READABLE_CARD_H,
            UNMASKED_VIEW_BOTTOM,
        );
        assert_eq!(p1_rows.len(), 34);
        let adv0 = compute_row_advance(p0_rows[0], p1_rows[0], disp0, corr0);
        // Global row `adv0` sits at `p0_phase - disp0 + corr0 + adv0 * ROW_STEP`.
        let expected_y1 = p0_phase - disp0 + corr0 + adv0 as f64 * ROW_STEP;
        assert!((p1_rows[0] - expected_y1).abs() < 1e-9);
        assert_eq!(adv0, 23);

        // Scroll 1 -> 2: steady-state scrolled transition with boundary-crossing negative `corr`.
        let disp1 = 5450.0;
        let corr1 = -2.0;
        let p2_phase = p1_phase - disp1 + corr1;
        let p2_rows = visible_row_ys(
            p2_phase,
            SCROLLED_MIN_ROW_TOP,
            ROW_STEP,
            READABLE_CARD_H,
            UNMASKED_VIEW_BOTTOM,
        );
        let adv1 = compute_row_advance(p1_rows[0], p2_rows[0], disp1, corr1);
        let start2 = adv0 + adv1;
        let expected_y2 = p0_phase - disp0 + corr0 - disp1 + corr1 + start2 as f64 * ROW_STEP;
        assert!((p2_rows[0] - expected_y2).abs() < 1e-9);
        assert!(expected_y2 >= SCROLLED_MIN_ROW_TOP);
        assert!(expected_y2 - ROW_STEP < SCROLLED_MIN_ROW_TOP);
    }

    #[test]
    fn uncollected_stop_run_requires_multi_tile_confirmation_before_expected_owned() {
        assert_eq!(required_uncollected_stop_run(120, Some(387)), 3);
        assert_eq!(required_uncollected_stop_run(386, Some(387)), 3);
        assert_eq!(required_uncollected_stop_run(387, Some(387)), 1);
        assert_eq!(required_uncollected_stop_run(400, Some(387)), 1);
        assert_eq!(required_uncollected_stop_run(0, None), 3);
        assert_eq!(required_uncollected_stop_run(250, None), 3);
    }
}
