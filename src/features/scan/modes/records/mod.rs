mod vision;

use std::collections::BTreeSet;
use std::thread;
use std::time::{Duration, Instant};

use crate::core::{Error, error, error_with, text_key, with_detail};
use crate::features::catalog::ScanCatalog;
use crate::features::result::ExportData;
use crate::features::scan::capture::{self, Frame};
use crate::features::scan::context::{ScanContext, ScanInterrupt};
use crate::features::scan::shared::UiTransform;
use crate::features::scan::shared::visual::{measure_vertical_shift, region_diff_fraction};
use crate::features::scan::types::{CategorySummary, Stage};
use crate::features::window;
use vision::{
    COLUMNS, Row, album_rows, empty_album_slot, identify_cover, is_popup, language, locked_cover,
    resolve_tracks, score_cover_icon, track_rows,
};

const STABLE_SECS: f64 = 0.15;
const INITIAL_TIMEOUT: f64 = 2.5;
const ACTION_TIMEOUT: f64 = 1.5;
const SCROLL_CHANGE_TIMEOUT: f64 = 0.9;
const SWITCH_TIMEOUT: f64 = 2.0;

const ALBUM_SCROLL_NOTCHES: i32 = 9;
const TRACK_SCROLL_STEPS: i32 = 3;
const TRACK_TICK_INTERVAL_MS: u64 = 16;
const REWIND_TICK_INTERVAL_MS: u64 = 8;

type ShelfIcons = [Option<usize>; COLUMNS.len()];

struct Slot {
    shelf_row: usize,
    col: usize,
    icon: usize,
}

fn interrupted(detail: &str) -> Error {
    with_detail(
        error("error.scan.interrupted"),
        format!("records: {detail}"),
    )
}

fn click_ui(
    ctx: &mut ScanContext,
    ui: &UiTransform,
    x: i32,
    y: i32,
    require_change: bool,
    timeout: f64,
) -> Result<Frame, Error> {
    let before = capture::source_time();
    window::click_and_park(
        &*ctx.control,
        &ctx.target,
        ui.point(x as f64, y as f64),
        ui.point(90.0, 95.0),
    )?;
    ctx.settled_frame_after(before, timeout, require_change, true, "records click")
}

fn wheel_popup(ctx: &mut ScanContext, ui: &UiTransform, notches: i32) -> Result<Frame, Error> {
    window::position_pointer(&*ctx.control, &ctx.target, ui.point(675.0, 530.0))?;
    thread::sleep(Duration::from_millis(35));
    let before = capture::source_time();
    window::wheel(&*ctx.control, &ctx.target, notches)?;
    thread::sleep(Duration::from_millis(60));
    window::park_pointer(&*ctx.control, &ctx.target, ui.point(90.0, 95.0))?;
    if notches > 0 {
        ctx.settled_frame_after(
            before,
            SCROLL_CHANGE_TIMEOUT,
            true,
            true,
            "records popup scroll",
        )
    } else {
        ctx.settled_frame_after(
            capture::source_time(),
            ACTION_TIMEOUT,
            false,
            false,
            "records popup rewind",
        )
    }
}

/// Send `count` discrete one-notch wheel events in a single continuous hover session without
/// parking between ticks.
fn send_track_wheel_stream(
    ctx: &mut ScanContext,
    ui: &UiTransform,
    dir: i32,
    count: usize,
    interval_ms: u64,
) -> Result<(), Error> {
    if count == 0 {
        return Ok(());
    }
    window::position_pointer(&*ctx.control, &ctx.target, ui.point(540.0, 527.0))?;
    thread::sleep(Duration::from_millis(55));
    for tick in 0..count {
        if tick > 0 {
            let pause = if dir < 0 && tick + 1 == count {
                // Let at least one frame regenerate entry 0 at offset 0 before the final snap.
                45
            } else {
                interval_ms
            };
            thread::sleep(Duration::from_millis(pause));
        }
        window::wheel(&*ctx.control, &ctx.target, dir)?;
    }
    thread::sleep(Duration::from_millis(65));
    window::park_pointer(&*ctx.control, &ctx.target, ui.point(90.0, 95.0))
}

/// The curved track list snaps by one slot per wheel message regardless of delta magnitude,
/// so advance multiple tracks by sending discrete one-notch events across separate frames.
fn wheel_tracks(ctx: &mut ScanContext, ui: &UiTransform, steps: i32) -> Result<Frame, Error> {
    let interval = if steps < 0 {
        REWIND_TICK_INTERVAL_MS
    } else {
        TRACK_TICK_INTERVAL_MS
    };
    let before = capture::source_time();
    send_track_wheel_stream(
        ctx,
        ui,
        steps.signum(),
        steps.unsigned_abs() as usize,
        interval,
    )?;
    if steps > 0 {
        // Require a post-input change before settling so low-FPS pre-scroll frames never
        // masquerade as end-of-list, falling back cleanly when the list is genuinely at bottom.
        ctx.settled_frame_after(
            before,
            SCROLL_CHANGE_TIMEOUT,
            true,
            true,
            "records track scroll",
        )
    } else {
        ctx.settled_frame_after(
            capture::source_time(),
            ACTION_TIMEOUT,
            false,
            false,
            "records track rewind",
        )
    }
}

fn collect_slots(
    ctx: &mut ScanContext,
    ui: &UiTransform,
    cat: &ScanCatalog,
) -> Result<(Vec<Slot>, Vec<ShelfIcons>, Frame), Error> {
    let mut frame = wheel_popup(ctx, ui, -window::MAX_WHEEL_NOTCHES)?;
    let mut slots = Vec::new();
    let mut shelf_rows = Vec::new();
    let mut offset = 0;
    let mut last_row = None;

    for page in 0..=cat.record_albums.len() + 4 {
        if !is_popup(&frame.bgr) {
            return Err(interrupted("album popup not visible"));
        }
        for y in album_rows(&frame.bgr, cat) {
            // The custom-playlist row holds at most three entries, leaving the last column blank,
            // whereas full album rows always fill all six columns.
            if last_row.is_none() && empty_album_slot(&frame.bgr, COLUMNS[5], y) {
                continue;
            }
            let global_y = y + offset;
            if last_row.is_some_and(|prev| global_y - prev < 150) {
                continue;
            }
            if last_row.is_some_and(|prev| global_y - prev > 340) {
                return Err(interrupted("missing album row"));
            }
            last_row = Some(global_y);

            let shelf_row = shelf_rows.len();
            let mut row_icons = [None; COLUMNS.len()];
            let mut reached_end = false;
            for (col, x) in COLUMNS.into_iter().enumerate() {
                if locked_cover(&frame.bgr, x, y)
                    || (col > 0 && empty_album_slot(&frame.bgr, x, y))
                    || slots.len() == cat.record_albums.len()
                {
                    reached_end = true;
                    break;
                }
                let Some((icon, score)) = identify_cover(&frame.bgr, cat, x, y) else {
                    return Err(interrupted("no catalog covers"));
                };
                if score < 0.38 {
                    return Err(interrupted("unrecognized album cover"));
                }
                ctx.trace.log(format!(
                    "records slot={} row={shelf_row} col={col} page={page} ({x},{y}) icon={icon} score={score:.3}",
                    slots.len()
                ));
                row_icons[col] = Some(icon);
                slots.push(Slot {
                    shelf_row,
                    col,
                    icon,
                });
            }
            if row_icons.iter().any(Option::is_some) {
                shelf_rows.push(row_icons);
            }
            if reached_end {
                return Ok((slots, shelf_rows, frame));
            }
        }

        let next = wheel_popup(ctx, ui, ALBUM_SCROLL_NOTCHES)?;
        if region_diff_fraction(&frame.bgr, &next.bgr, ui, [390.0, 275.0, 1145.0, 505.0], 18)
            < 0.006
        {
            return if last_row.is_some() {
                Ok((slots, shelf_rows, next))
            } else {
                Err(interrupted("no album rows"))
            };
        }

        let shift = measure_vertical_shift(&frame.bgr, &next.bgr, 404, 535, 1110, 125, 240, 253);
        if shift.score < 0.42 || shift.disp_px < 2.0 {
            return Err(interrupted("unresolved album scroll"));
        }
        offset += shift.disp_px.round() as i32;
        frame = next;
    }
    Err(interrupted("album scroll limit"))
}

fn shelf_row_matches(
    bgr: &crate::vision::BgrImage,
    cat: &ScanCatalog,
    y: i32,
    row_idx: usize,
    expected: &ShelfIcons,
    required_col: Option<usize>,
) -> bool {
    let full_album_rows = cat.record_albums.len() / COLUMNS.len();
    if row_idx < full_album_rows && empty_album_slot(bgr, COLUMNS[5], y) {
        return false;
    }
    let mut active_expected = 0usize;
    let mut active_matched = 0usize;
    for (col, &want) in expected.iter().enumerate() {
        let x = COLUMNS[col];
        let inactive = locked_cover(bgr, x, y) || (col > 0 && empty_album_slot(bgr, x, y));
        match want {
            Some(want_icon) => {
                if inactive {
                    return false;
                }
                active_expected += 1;
                let matched = identify_cover(bgr, cat, x, y)
                    .is_some_and(|(icon, score)| icon == want_icon && score >= 0.36)
                    || (required_col == Some(col)
                        && score_cover_icon(bgr, cat, x, y, want_icon) >= 0.55);
                if matched {
                    active_matched += 1;
                } else if required_col == Some(col) {
                    return false;
                }
            }
            None => {
                if !inactive {
                    return false;
                }
            }
        }
    }
    let min_matches = if active_expected >= 4 {
        active_expected - 1
    } else {
        active_expected
    };
    active_expected > 0 && active_matched >= min_matches
}

fn locate_shelf_row(
    bgr: &crate::vision::BgrImage,
    cat: &ScanCatalog,
    target_row: usize,
    target_col: usize,
    shelf_rows: &[ShelfIcons],
) -> (Option<i32>, Option<usize>) {
    let ys = album_rows(bgr, cat);
    for &y in &ys {
        if shelf_row_matches(
            bgr,
            cat,
            y,
            target_row,
            &shelf_rows[target_row],
            Some(target_col),
        ) {
            return (Some(y), Some(target_row));
        }
    }
    let mut visible_idx = None;
    for &y in &ys {
        for (idx, expected) in shelf_rows.iter().enumerate() {
            if shelf_row_matches(bgr, cat, y, idx, expected, None) {
                visible_idx = Some(idx);
                break;
            }
        }
    }
    (None, visible_idx)
}

/// Compute the continuous upward wheel ticks needed to reset a carried-over scroll offset to 0.
/// Covers the full prior offset plus margin so neither oversized offsets nor exact multiples of
/// the new album's track count can remain non-zero.
fn compute_rewind_ticks(prev_offset: usize, max_rows: usize) -> usize {
    if prev_offset == 0 || max_rows <= 1 {
        0
    } else {
        prev_offset.max(max_rows) + 5
    }
}

/// Wait for staggered `0.07s * index` track-row fade-in animations to settle after switching
/// albums or rewinding, failing cleanly if zero rows become readable within ~1.5s.
fn wait_for_initial_tracks(
    ctx: &mut ScanContext,
    cat: &ScanCatalog,
    mut frame: Frame,
    expected_initial: usize,
) -> Result<Frame, Error> {
    let deadline = Instant::now() + Duration::from_millis(1500);
    let mut prev_count = 0usize;
    let mut stable_nonzero = 0usize;

    loop {
        if !is_popup(&frame.bgr) {
            let count = track_rows(&frame.bgr, cat).len();
            if count >= expected_initial {
                return Ok(frame);
            }
            if count > 0 && count == prev_count {
                stable_nonzero += 1;
                if stable_nonzero >= 2 {
                    return Ok(frame);
                }
            } else {
                stable_nonzero = 0;
            }
            prev_count = count;
        }
        if Instant::now() >= deadline {
            break;
        }
        if let Some(fresh) = ctx.capture_fresh_frame(120)? {
            frame = fresh;
        }
    }

    if !is_popup(&frame.bgr) && !track_rows(&frame.bgr, cat).is_empty() {
        return Ok(frame);
    }
    Err(interrupted("no readable track rows"))
}

#[allow(clippy::too_many_arguments)]
fn open_album(
    ctx: &mut ScanContext,
    ui: &UiTransform,
    cat: &ScanCatalog,
    slot: &Slot,
    shelf_rows: &[ShelfIcons],
    popup_frame: &mut Option<Frame>,
    rewind_ticks: usize,
    expected_initial: usize,
) -> Result<Frame, Error> {
    let mut frame = match popup_frame.take() {
        Some(open) => open,
        None => {
            let opened = click_ui(ctx, ui, 942, 945, true, ACTION_TIMEOUT)?;
            if !is_popup(&opened.bgr) {
                return Err(interrupted("cannot reopen album list"));
            }
            opened
        }
    };

    let mut reset_to_top = false;
    let mut found_y = None;
    for _ in 0..=shelf_rows.len() * 2 + 4 {
        if !is_popup(&frame.bgr) {
            return Err(interrupted("album popup not visible"));
        }
        let (target_y, visible_row) =
            locate_shelf_row(&frame.bgr, cat, slot.shelf_row, slot.col, shelf_rows);
        if let Some(y) = target_y {
            found_y = Some(y);
            break;
        }
        if !reset_to_top && visible_row.is_none_or(|cur| cur > slot.shelf_row) {
            reset_to_top = true;
            frame = wheel_popup(ctx, ui, -window::MAX_WHEEL_NOTCHES)?;
        } else {
            let next = wheel_popup(ctx, ui, ALBUM_SCROLL_NOTCHES)?;
            if !reset_to_top
                && region_diff_fraction(
                    &frame.bgr,
                    &next.bgr,
                    ui,
                    [390.0, 275.0, 1145.0, 505.0],
                    18,
                ) < 0.006
            {
                reset_to_top = true;
                frame = wheel_popup(ctx, ui, -window::MAX_WHEEL_NOTCHES)?;
            } else {
                frame = next;
            }
        }
    }
    let y = found_y.ok_or_else(|| interrupted("album slot changed"))?;

    window::click_at(
        &*ctx.control,
        &ctx.target,
        ui.point((COLUMNS[slot.col] + 80) as f64, (y + 80) as f64),
    )?;
    if rewind_ticks > 0 {
        window::click_at(&*ctx.control, &ctx.target, ui.point(1157.0, 846.0))?;
    } else {
        window::click_and_park(
            &*ctx.control,
            &ctx.target,
            ui.point(1157.0, 846.0),
            ui.point(90.0, 95.0),
        )?;
    }

    // Confirm the album popup has actually closed before sending any track-list wheel input.
    thread::sleep(Duration::from_millis(90));
    let close_deadline = Instant::now() + Duration::from_millis(1600);
    let mut popup_closed = false;
    while Instant::now() < close_deadline {
        if let Some(fresh) = ctx.capture_fresh_frame(110)?
            && !is_popup(&fresh.bgr)
        {
            popup_closed = true;
            break;
        }
    }
    if !popup_closed {
        return Err(interrupted("album did not open"));
    }

    if rewind_ticks > 0 {
        send_track_wheel_stream(ctx, ui, -1, rewind_ticks, REWIND_TICK_INTERVAL_MS)?;
    }

    let main = ctx.settled_frame_after(
        capture::source_time(),
        SWITCH_TIMEOUT,
        false,
        false,
        "records open album",
    )?;
    let main = wait_for_initial_tracks(ctx, cat, main, expected_initial)?;
    if is_popup(&main.bgr) {
        return Err(interrupted("album did not open"));
    }
    Ok(main)
}

fn find_track_overlap(seen: &[Row], visible: &[Row]) -> usize {
    if let Some(n) = (1..=seen.len().min(visible.len())).rev().find(|&n| {
        seen[seen.len() - n..]
            .iter()
            .zip(visible)
            .all(|(a, b)| a.same(b))
    }) {
        return n;
    }
    // Tolerate a transient obstruction on `visible[0]` when `visible[1..]` still aligns cleanly.
    if seen.len() >= 2 && visible.len() >= 2 {
        for n in (2..=seen.len().min(visible.len())).rev() {
            if seen[seen.len() - n + 1..]
                .iter()
                .zip(&visible[1..n])
                .all(|(a, b)| a.same(b))
            {
                return n;
            }
        }
    }
    0
}

fn has_reached_track_list_end(
    page: usize,
    added: usize,
    last_y: i32,
    seen_len: usize,
    max_rows: usize,
    candidate_lengths: &[usize],
) -> bool {
    seen_len >= max_rows
        || (page > 0 && added == 0)
        || (last_y < 680 && candidate_lengths.contains(&seen_len))
}

fn scan_album(
    ctx: &mut ScanContext,
    ui: &UiTransform,
    cat: &ScanCatalog,
    mut frame: Frame,
    max_rows: usize,
    expected_initial: usize,
    candidate_lengths: &[usize],
) -> Result<(Vec<Row>, usize), Error> {
    if track_rows(&frame.bgr, cat)
        .first()
        .is_some_and(|r| r.y < 400)
    {
        frame = wheel_tracks(ctx, ui, -((max_rows + 5) as i32))?;
        frame = wait_for_initial_tracks(ctx, cat, frame, expected_initial)?;
    }

    let mut retried_from_top = false;
    'attempt: loop {
        let mut seen: Vec<Row> = Vec::new();
        let mut scrolled_steps = 0usize;

        for page in 0..=max_rows + 3 {
            let mut visible = track_rows(&frame.bgr, cat);
            if visible.is_empty()
                && let Some(fresh) = ctx.capture_fresh_frame(160)?
            {
                frame = fresh;
                visible = track_rows(&frame.bgr, cat);
            }
            if visible.is_empty() {
                return Err(interrupted("no readable track rows"));
            }

            let mut overlap = if page == 0 {
                0
            } else {
                find_track_overlap(&seen, &visible)
            };
            if page > 0
                && overlap == 0
                && let Some(fresh) = ctx.capture_fresh_frame(160)?
            {
                frame = fresh;
                visible = track_rows(&frame.bgr, cat);
                overlap = find_track_overlap(&seen, &visible);
            }
            if page > 0 && overlap == 0 {
                if !retried_from_top {
                    retried_from_top = true;
                    ctx.trace
                        .log("records overlap recovery: rewinding continuously to slot 0");
                    frame = wheel_tracks(ctx, ui, -((max_rows + 5) as i32))?;
                    frame = wait_for_initial_tracks(ctx, cat, frame, expected_initial)?;
                    continue 'attempt;
                }
                return Err(interrupted("missing track overlap"));
            }
            ctx.trace.log(format!(
                "records page={page} overlap={overlap} rows={:?}",
                visible
                    .iter()
                    .map(|r| (r.y, r.rank, r.duration))
                    .collect::<Vec<_>>()
            ));

            let last_y = visible.last().map_or(0, |r| r.y);
            let added = visible.len().saturating_sub(overlap);
            seen.extend(visible.drain(overlap..));
            if let Some(i) = seen.iter().position(|r| r.rank == 2) {
                seen.truncate(i + 1);
                return Ok((seen, scrolled_steps));
            }
            if has_reached_track_list_end(
                page,
                added,
                last_y,
                seen.len(),
                max_rows,
                candidate_lengths,
            ) {
                return Ok((seen, scrolled_steps));
            }

            let steps = (max_rows - seen.len()).clamp(1, TRACK_SCROLL_STEPS as usize);
            scrolled_steps += steps;
            let next = wheel_tracks(ctx, ui, steps as i32)?;
            if region_diff_fraction(&frame.bgr, &next.bgr, ui, [220.0, 152.0, 860.0, 760.0], 18)
                < 0.006
            {
                return Ok((seen, scrolled_steps));
            }
            frame = next;
        }
        return Err(interrupted("track scroll limit"));
    }
}

fn collect(
    ctx: &mut ScanContext,
    ui: &UiTransform,
    cat: &ScanCatalog,
    initial: Frame,
) -> Result<Vec<u32>, Error> {
    let max_catalog_tracks = cat
        .record_albums
        .iter()
        .map(|a| a.tracks.len())
        .max()
        .unwrap_or(0);
    let mut lang = None;
    let mut prev_offset = max_catalog_tracks;

    if !is_popup(&initial.bgr) {
        let (language_id, score) = language(&initial.bgr, cat);
        ctx.trace.log(format!(
            "records language={language_id} confidence={score:.3}"
        ));
        let initial_rows = track_rows(&initial.bgr, cat);
        if score < 0.3 && initial_rows.is_empty() {
            return Err(error_with(
                "error.page.not_found",
                vec![text_key("mode.records")],
            ));
        }
        if initial_rows.first().is_some_and(|r| r.y >= 420) {
            prev_offset = 0;
        }
        if score >= 0.45 {
            lang = Some(language_id);
        }
        let opened = click_ui(ctx, ui, 942, 945, true, ACTION_TIMEOUT)?;
        if !is_popup(&opened.bgr) {
            return Err(interrupted("album popup did not open"));
        }
    }

    let (slots, shelf_rows, last_popup) = collect_slots(ctx, ui, cat)?;
    let mut popup_frame = Some(last_popup);
    ctx.progress.planned_categories = slots.len() as i32;
    let mut albums = BTreeSet::new();
    let mut owned = BTreeSet::new();

    for (i, slot) in slots.iter().enumerate() {
        ctx.set_navigation_stage(format!("record album {}/{}", i + 1, slots.len()));
        ctx.set_stage(Stage::SwitchingCategory);
        let candidates: Vec<_> = cat
            .record_albums
            .iter()
            .filter(|a| a.cover_icon_idx == slot.icon && !albums.contains(&a.obfs_album_id))
            .collect();
        let max_rows = candidates
            .iter()
            .map(|a| a.tracks.len())
            .max()
            .ok_or_else(|| interrupted("duplicate album"))?;

        ctx.progress.category = format!("record_album_{}", candidates[0].obfs_album_id);
        ctx.progress.category_count = 0;
        ctx.publish_progress();

        // An album appears unlocked in the shelf popup iff at least one of its tracks is owned,
        // so an unlocked single-track album with a unique cover needs no detail inspection.
        // Preserve `prev_offset` untouched because the underlying track list was not switched.
        if candidates.len() == 1 && candidates[0].tracks.len() == 1 {
            let album = candidates[0];
            albums.insert(album.obfs_album_id);
            owned.insert(album.tracks[0].obfs_track_id);
            ctx.trace.log(format!(
                "records album={} single-track fast-path owned=1",
                album.obfs_album_id
            ));
            ctx.progress.category = format!("record_album_{}", album.obfs_album_id);
            ctx.progress.category_count = 1;
            ctx.summaries.push(CategorySummary {
                id: ctx.progress.category.clone(),
                count: 1,
                owned: 1,
            });
            ctx.progress.accepted_count = owned.len() as i32;
            ctx.progress.completed_categories = (i + 1) as i32;
            ctx.publish_progress();
            continue;
        }

        let candidate_lengths: Vec<usize> = candidates.iter().map(|a| a.tracks.len()).collect();
        let expected_initial = candidate_lengths.iter().copied().min().unwrap_or(1).min(3);
        let rewind_ticks = compute_rewind_ticks(prev_offset, max_rows);
        let frame = open_album(
            ctx,
            ui,
            cat,
            slot,
            &shelf_rows,
            &mut popup_frame,
            rewind_ticks,
            expected_initial,
        )?;
        if lang.is_none() {
            let (id, score) = language(&frame.bgr, cat);
            if score > 0.45 {
                lang = Some(id);
            }
        }

        ctx.set_stage(Stage::Collecting);
        let (rows, scrolled_steps) = scan_album(
            ctx,
            ui,
            cat,
            frame,
            max_rows,
            expected_initial,
            &candidate_lengths,
        )?;
        prev_offset = scrolled_steps;

        let locked = rows.last().is_some_and(|r| r.rank == 2);
        let count = rows.len() - usize::from(locked);
        if count == 0 {
            return Err(interrupted("unlocked album has no owned tracks"));
        }

        let mut matches = Vec::new();
        for album in candidates {
            if album.tracks.len() < rows.len() || (!locked && album.tracks.len() != count) {
                continue;
            }
            for id in 0..crate::features::catalog::LANG_COUNT {
                if lang.is_some_and(|selected| selected != id) {
                    continue;
                }
                if let Some((ids, score)) = resolve_tracks(&rows[..count], album, id) {
                    matches.push((album, id, ids, score));
                }
            }
        }

        matches.sort_by(|a, b| b.3.total_cmp(&a.3));
        let Some((album, id, ids, score)) = matches.first() else {
            return Err(interrupted("album cannot account for observed tracks"));
        };
        if matches
            .iter()
            .any(|m| m.0.obfs_album_id != album.obfs_album_id && score - m.3 < 0.05)
        {
            return Err(interrupted("ambiguous shared album cover"));
        }
        if locked && *score < 0.28 * count as f32 {
            return Err(interrupted("uncertain track identities"));
        }
        if *score > 0.65 * count as f32 {
            lang = Some(*id);
        }

        albums.insert(album.obfs_album_id);
        if locked {
            owned.extend(ids.iter().copied());
        } else {
            owned.extend(album.tracks.iter().map(|track| track.obfs_track_id));
        }

        ctx.trace.log(format!(
            "records album={} language={id} owned={count} score={score:.3}",
            album.obfs_album_id
        ));
        ctx.progress.category = format!("record_album_{}", album.obfs_album_id);
        ctx.progress.category_count = count as i32;
        ctx.summaries.push(CategorySummary {
            id: ctx.progress.category.clone(),
            count: album.tracks.len() as i32,
            owned: count as i32,
        });
        ctx.progress.accepted_count = owned.len() as i32;
        ctx.progress.completed_categories = (i + 1) as i32;
        ctx.publish_progress();
    }
    Ok(owned.into_iter().collect())
}

pub fn run(ctx: &mut ScanContext) -> Result<ExportData, ScanInterrupt> {
    let cat = ctx.load_catalog()?;
    let target = ctx.prepare_window(1920, 1080)?;
    let ui = UiTransform::new(target.width, target.height);
    // Monitor only the interior track/shelf list strip so the spinning vinyl waves on the right
    // (`x >= 890`) and floating note particles in the lower-left (`y >= 776`) never stall settling.
    ctx.start_capture(capture::Settings {
        width: target.width,
        height: target.height,
        comparison_rect: [360, 180, 860, 760],
        stable_seconds: STABLE_SECS,
        channel_tolerance: 16,
        max_diff_fraction: 0.012,
    })?;

    let initial =
        ctx.settled_frame_after(0, INITIAL_TIMEOUT, false, false, "records initial frame");
    let initial = ctx.must(initial)?;
    let result = collect(ctx, &ui, &cat, initial);
    let ids = ctx.must(result)?;
    ctx.finish_progress();
    Ok(ExportData::Records(ids))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::catalog::PackedTextMask;

    fn sample_row(seed: usize, secs: i16) -> Row {
        let len = 40 * 8;
        let mut pixels = vec![0u8; len];
        for i in 0..16 {
            pixels[(seed * 11 + i) % len] = 240;
        }
        Row {
            y: 0,
            rank: 0,
            duration: Some(secs),
            duration_hidden: false,
            title: PackedTextMask {
                w: 40,
                h: 8,
                active_w: 40,
                pixels,
            },
        }
    }

    #[test]
    fn track_overlap_handles_multi_row_and_obstructed_top_slot() {
        let seen = [sample_row(1, 99), sample_row(2, 92), sample_row(3, 94)];
        let visible = [
            sample_row(2, 92),
            sample_row(3, 94),
            sample_row(4, 109),
            sample_row(5, 96),
        ];
        assert_eq!(find_track_overlap(&seen, &visible), 2);

        let obstructed_first = [
            sample_row(9, 180),
            sample_row(3, 94),
            sample_row(4, 109),
            sample_row(5, 96),
        ];
        assert_eq!(find_track_overlap(&seen, &obstructed_first), 2);
    }

    #[test]
    fn end_of_track_list_stops_for_shorter_shared_cover_album_without_truncating_longer_ones() {
        assert!(has_reached_track_list_end(1, 2, 604, 5, 10, &[5, 10]));
        assert!(has_reached_track_list_end(2, 0, 462, 5, 10, &[5, 10]));
        assert!(!has_reached_track_list_end(3, 3, 604, 12, 34, &[30, 34]));
    }

    #[test]
    fn rewind_ticks_cover_full_prior_offset_and_wraparound_multiples() {
        assert_eq!(compute_rewind_ticks(0, 10), 0);
        // 10-track album (`prev_offset = 9`) -> 7-track album (`7 % 7 == 0` wraparound case)
        assert_eq!(compute_rewind_ticks(9, 7), 14);
        // 34-track album (`prev_offset = 29`) -> 2-track album (`26 % 2 == 0` wraparound case)
        assert_eq!(compute_rewind_ticks(29, 2), 34);
    }
}
