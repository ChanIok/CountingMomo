mod layout;
mod percent;
mod theme;
mod vision;

use std::collections::{BTreeMap, BTreeSet};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;

use crate::core::{Error, error, error_with, text_key, with_detail};
use crate::features::catalog::{CourseBookEntry, CourseThemeEntry, ScanCatalog};
use crate::features::result::ExportData;
use crate::features::scan::capture::{self, Frame};
use crate::features::scan::context::{FRAME_TIMEOUT, STABLE_SECONDS, ScanContext, ScanInterrupt};
use crate::features::scan::modes::courses::layout::{
    BACK_BTN_X, BACK_BTN_Y, CHANNEL_TOLERANCE, COURSES_HEIGHT, COURSES_WIDTH, MAX_DIFF_FRACTION,
    PARK_X, PARK_Y, VK_E, badge_icon_geometry, special_card_click_point, stability_rect,
    theme_badge_click_point,
};
use crate::features::scan::modes::courses::percent::{
    compute_theme_percent, read_theme_badge_percent, select_best_theme_entries,
};
use crate::features::scan::modes::courses::theme::scan_theme;
use crate::features::scan::modes::courses::vision::{
    BadgeLockState, classify_theme_badge_lock, identify_active_entrance_tab, is_detail_screen,
    is_entrance_screen, score_theme_badge_icon,
};
use crate::features::scan::shared::UiTransform;
use crate::features::scan::shared::visual::region_diff_fraction;
use crate::features::scan::types::{CategorySummary, Stage};
use crate::features::window;

/// Wait until the active entrance page settles and its theme icons finish loading, returning
/// the recognized `(tab_index, score)` when identified.
fn resolve_entrance_tab(
    ctx: &mut ScanContext,
    ui: &UiTransform,
    catalog: &ScanCatalog,
    mut frame: Frame,
) -> Result<(Frame, Option<(u8, f64)>), Error> {
    if let Some(hit) = identify_active_entrance_tab(&frame.bgr, ui, catalog) {
        return Ok((frame, Some(hit)));
    }
    let deadline = Instant::now() + Duration::from_millis(900);
    while Instant::now() < deadline {
        if let Some(fresh) = ctx.capture_fresh_frame(130)? {
            frame = fresh;
            if let Some(hit) = identify_active_entrance_tab(&frame.bgr, ui, catalog) {
                return Ok((frame, Some(hit)));
            }
        }
    }
    Ok((frame, None))
}

/// Advance the entrance screen by one unlocked tab via `E`, returning `(frame, Some(next_tab))`
/// when a new entrance page settles or `(frame, None)` when only one tab is unlocked.
fn step_next_entrance_tab(
    ctx: &mut ScanContext,
    ui: &UiTransform,
    catalog: &ScanCatalog,
    mut frame: Frame,
    prev_tab: u8,
) -> Result<(Frame, Option<u8>), Error> {
    let target = ctx.target;
    let content_rect = [260.0, ui.center_dy + 120.0, 1600.0, 860.0];
    let prev_bgr = frame.bgr.clone();

    let after_key = capture::source_time();
    window::press_key(&*ctx.control, &target, VK_E)?;
    thread::sleep(Duration::from_millis(140));
    frame = ctx.settled_frame_after(after_key, 2.2, true, true, "courses tab_key_timeout")?;

    let mut diff = region_diff_fraction(&prev_bgr, &frame.bgr, ui, content_rect, 24);
    if diff < 0.015
        && let Some(fresh) = ctx.capture_fresh_frame(150)?
    {
        diff = region_diff_fraction(&prev_bgr, &fresh.bgr, ui, content_rect, 24);
        frame = fresh;
    }
    if diff < 0.015 {
        ctx.trace.log(format!(
            "courses tab step from tab={prev_tab}: no page change (diff={diff:.3}), single tab unlocked"
        ));
        return Ok((frame, None));
    }

    // Wait for the staggered badge fade-in and async icon brushes on the newly activated tab.
    let deadline = Instant::now() + Duration::from_millis(950);
    let mut identified = identify_active_entrance_tab(&frame.bgr, ui, catalog);
    while Instant::now() < deadline {
        if identified.is_some_and(|(t, _)| t != prev_tab) {
            break;
        }
        if let Some(fresh) = ctx.capture_fresh_frame(130)? {
            frame = fresh;
            identified = identify_active_entrance_tab(&frame.bgr, ui, catalog);
        }
    }

    ctx.trace.log(format!(
        "courses tab step from tab={prev_tab} -> {identified:?} diff={diff:.3}"
    ));
    let Some((next_tab, _)) = identified else {
        return Err(with_detail(
            error("error.scan.interrupted"),
            "courses_unrecognized_entrance_tab",
        ));
    };
    Ok((frame, Some(next_tab)))
}

/// Wait until an individual entrance badge finishes its staggered slide/fade-in animation
/// (which continues briefly on higher slots after the full-window `stability_rect` settles).
/// Returns immediately with zero extra wait when the badge icon and percentage pill are already crisp.
fn settle_entrance_badge(
    ctx: &mut ScanContext,
    ui: &UiTransform,
    catalog: &ScanCatalog,
    book: &CourseBookEntry,
    theme: &CourseThemeEntry,
    frame: &mut Frame,
) -> Result<(), Error> {
    let icon0 = score_theme_badge_icon(&frame.bgr, ui, catalog, book, theme);
    let pct0 = read_theme_badge_percent(&frame.bgr, ui, catalog, book, theme);
    if icon0 >= 0.54 && pct0.is_some_and(|p| p.score >= 0.65) {
        return Ok(());
    }

    let is_special = book.themes.len() == 1;
    let (cx, cy, _) = badge_icon_geometry(
        book.ach_id,
        is_special,
        theme.slot_index,
        book.special_index,
    );
    let local_rect = [
        (cx + ui.center_dx - 165.0).max(0.0),
        (cy + ui.center_dy - 135.0).max(0.0),
        310.0,
        270.0,
    ];

    let start = Instant::now();
    let deadline = start + Duration::from_millis(1350);
    let mut stable_streak = 0u32;

    while Instant::now() < deadline {
        let prev_bgr = frame.bgr.clone();
        let Some(fresh) = ctx.capture_fresh_frame(140)? else {
            continue;
        };
        let local_diff = region_diff_fraction(&prev_bgr, &fresh.bgr, ui, local_rect, 12);
        *frame = fresh;

        if local_diff < 0.006 {
            stable_streak += 1;
        } else {
            stable_streak = 0;
        }

        let icon = score_theme_badge_icon(&frame.bgr, ui, catalog, book, theme);
        let pct = read_theme_badge_percent(&frame.bgr, ui, catalog, book, theme);
        if local_diff < 0.006 && icon >= 0.50 && pct.is_some() {
            return Ok(());
        }
        if stable_streak >= 3 && start.elapsed() >= Duration::from_millis(520) {
            return Ok(());
        }
    }
    Ok(())
}

/// Click a theme badge or special book card and poll for transition into the scrapbook detail view.
/// Returns `Ok(None)` when the theme is locked; fails explicitly if a visibly unlocked badge
/// fails to open after retries so dropped clicks never silently zero out progress.
fn open_theme_detail(
    ctx: &mut ScanContext,
    ui: &UiTransform,
    catalog: &ScanCatalog,
    book: &CourseBookEntry,
    theme: &CourseThemeEntry,
    entrance_frame: &mut Frame,
) -> Result<Option<Frame>, Error> {
    let (lock_state, icon_score) =
        classify_theme_badge_lock(&entrance_frame.bgr, ui, catalog, book, theme);
    ctx.trace.log(format!(
        "courses badge check ach={} slot={} sp={} lock={lock_state:?} icon={icon_score:.3}",
        book.ach_id, theme.slot_index, book.special_index
    ));
    if lock_state == BadgeLockState::Locked {
        return Ok(None);
    }

    let target = ctx.target;
    let park_pt = ui.point(PARK_X, PARK_Y);
    let is_special = book.themes.len() == 1;
    let jitters: &[f64] = if lock_state == BadgeLockState::Unlocked {
        &[0.0, -14.0, 12.0]
    } else {
        &[0.0, -14.0]
    };

    for (attempt, &jitter_y) in jitters.iter().enumerate() {
        let click_pt = if is_special {
            special_card_click_point(ui, book.special_index, jitter_y)
        } else {
            theme_badge_click_point(ui, book.ach_id, theme.slot_index, jitter_y)
        };
        let after_click = capture::source_time();
        window::click_and_park(&*ctx.control, &target, click_pt, park_pt)?;
        thread::sleep(Duration::from_millis(160));
        let mut frame =
            ctx.settled_frame_after(after_click, 2.2, true, true, "courses open_theme_timeout")?;
        if is_detail_screen(&frame.bgr, ui) {
            return Ok(Some(frame));
        }

        // Poll briefly on slower frame rates in case the scrapbook paper transition started late.
        let poll_deadline = Instant::now() + Duration::from_millis(550);
        while Instant::now() < poll_deadline {
            if let Some(fresh) = ctx.capture_fresh_frame(130)? {
                frame = fresh;
                if is_detail_screen(&frame.bgr, ui) {
                    return Ok(Some(frame));
                }
                if is_entrance_screen(&frame.bgr, ui)
                    && attempt == 0
                    && lock_state != BadgeLockState::Unlocked
                {
                    break;
                }
            }
        }
        *entrance_frame = frame;
        ctx.trace.log(format!(
            "courses open_theme ach={} slot={} sp={} attempt={attempt} jy={jitter_y:.0}: stayed on entrance",
            book.ach_id, theme.slot_index, book.special_index
        ));
    }

    if lock_state == BadgeLockState::Unlocked {
        ctx.trace.issue(
            format!(
                "courses: unlocked theme failed to open ach={} slot={} icon={icon_score:.3}",
                book.ach_id, theme.slot_index
            ),
            Some(&entrance_frame.bgr),
            Some("courses_unlocked_theme_open_failed"),
        );
        return Err(with_detail(
            error("error.scan.interrupted"),
            "courses_open_unlocked_theme_failed",
        ));
    }

    Ok(None)
}

/// Return from the theme scrapbook detail screen back to the course entrance screen via ESC or back button.
fn exit_theme_detail(ctx: &mut ScanContext, ui: &UiTransform) -> Result<Frame, Error> {
    let target = ctx.target;
    let park_pt = ui.point(PARK_X, PARK_Y);

    for attempt in 0..3 {
        let after_exit = capture::source_time();
        if attempt == 0 {
            window::press_key(&*ctx.control, &target, VK_ESCAPE.0)?;
        } else {
            let back_pt = ui.point(BACK_BTN_X, BACK_BTN_Y);
            window::click_and_park(&*ctx.control, &target, back_pt, park_pt)?;
        }
        thread::sleep(Duration::from_millis(140));
        let mut frame =
            ctx.settled_frame_after(after_exit, 2.2, true, true, "courses exit_theme_timeout")?;
        if !is_detail_screen(&frame.bgr, ui) && is_entrance_screen(&frame.bgr, ui) {
            return Ok(frame);
        }
        let poll_deadline = Instant::now() + Duration::from_millis(480);
        while Instant::now() < poll_deadline {
            if let Some(fresh) = ctx.capture_fresh_frame(120)? {
                frame = fresh;
                if !is_detail_screen(&frame.bgr, ui) && is_entrance_screen(&frame.bgr, ui) {
                    return Ok(frame);
                }
            }
        }
    }

    Err(with_detail(
        error("error.scan.interrupted"),
        "courses_exit_detail_failed",
    ))
}

pub fn run(ctx: &mut ScanContext) -> Result<ExportData, ScanInterrupt> {
    let started = Instant::now();
    let catalog = ctx.load_catalog()?;
    let target = ctx.prepare_window(COURSES_WIDTH, COURSES_HEIGHT)?;
    let ui = UiTransform::new(target.width, target.height);

    let planned_themes: usize = catalog.course_books.iter().map(|b| b.themes.len()).sum();
    ctx.progress.planned_categories = planned_themes as i32;
    ctx.publish_progress();

    ctx.trace.log(format!(
        "courses start: target={}x{} scale={:.4} design={:.1}x{:.1} books={} themes={planned_themes}",
        target.width,
        target.height,
        ui.scale,
        ui.design_w,
        ui.design_h,
        catalog.course_books.len(),
    ));

    ctx.start_capture(capture::Settings {
        width: target.width,
        height: target.height,
        comparison_rect: stability_rect(&ui),
        stable_seconds: STABLE_SECONDS,
        channel_tolerance: CHANNEL_TOLERANCE,
        max_diff_fraction: MAX_DIFF_FRACTION,
    })?;

    let first = ctx.wait_frame(0, FRAME_TIMEOUT, false);
    let initial_frame = ctx.must(first)?.ok_or_else(|| {
        ctx.fail(with_detail(
            error("error.scan.interrupted"),
            "courses initial timeout",
        ))
    })?;

    if !is_entrance_screen(&initial_frame.bgr, &ui) {
        return Err(ctx.fail(error_with(
            "error.page.not_found",
            vec![text_key("mode.courses")],
        )));
    }

    let resolved = resolve_entrance_tab(ctx, &ui, &catalog, initial_frame);
    let (mut entrance_frame, initial_tab) = ctx.must(resolved)?;
    let Some((mut current_tab, init_score)) = initial_tab else {
        return Err(ctx.fail(error_with(
            "error.page.not_found",
            vec![text_key("mode.courses")],
        )));
    };
    ctx.trace.log(format!(
        "courses initial entrance tab={current_tab} score={init_score:.3}"
    ));

    let mut courses_map: BTreeMap<String, u8> = BTreeMap::new();
    let mut completed_themes = 0i32;

    let mut unique_tabs: Vec<u8> = catalog.course_books.iter().map(|b| b.tab_index).collect();
    unique_tabs.sort_unstable();
    unique_tabs.dedup();
    let total_tabs = unique_tabs.len();

    let mut book_summaries: BTreeMap<u8, (i32, i32)> = BTreeMap::new();
    for book in &catalog.course_books {
        let total_tasks: i32 = book
            .themes
            .iter()
            .flat_map(|th| th.stories.iter())
            .map(|st| st.tasks.len() as i32)
            .sum();
        book_summaries.insert(book.ach_id, (total_tasks, 0));
    }

    let mut visited_tabs: BTreeSet<u8> = BTreeSet::new();

    for _step in 0..=total_tabs {
        if !visited_tabs.insert(current_tab) {
            break;
        }

        let mut tab_books: Vec<&CourseBookEntry> = catalog
            .course_books
            .iter()
            .filter(|b| b.tab_index == current_tab)
            .collect();
        tab_books.sort_by_key(|b| (b.special_index, b.ach_id));

        for book in tab_books {
            let book_key = format!("course_ach_{}", book.ach_id);
            ctx.must(ctx.check_window())?;
            ctx.progress.category = book_key;
            ctx.progress.category_count = 0;
            ctx.set_stage(Stage::SwitchingCategory);

            let mut book_owned = 0i32;
            for theme in &book.themes {
                ctx.must(ctx.check_window())?;
                ctx.set_stage(Stage::SwitchingCategory);

                let settled =
                    settle_entrance_badge(ctx, &ui, &catalog, book, theme, &mut entrance_frame);
                ctx.must(settled)?;
                let mut badge_pct =
                    read_theme_badge_percent(&entrance_frame.bgr, &ui, &catalog, book, theme);
                let pre_click_bgr = entrance_frame.bgr.clone();
                let opened =
                    open_theme_detail(ctx, &ui, &catalog, book, theme, &mut entrance_frame);
                let Some(detail_frame) = ctx.must(opened)? else {
                    ctx.trace.log(format!(
                        "courses book ach={} theme={} slot={}: skipped (locked) badge_pct={badge_pct:?}",
                        book.ach_id, theme.obfs_theme_id, theme.slot_index
                    ));
                    completed_themes += 1;
                    ctx.progress.completed_categories = completed_themes;
                    ctx.publish_progress();
                    continue;
                };

                ctx.set_stage(Stage::Collecting);
                let scanned = scan_theme(ctx, &ui, &catalog, book, theme, detail_frame);
                let outcome = ctx.must(scanned)?;
                let mut entries = outcome.entries;
                let mut stage_summary = outcome.stage_summary;
                let mut stage_images = outcome.stage_images;
                let mut unbound_progressed = outcome.unbound_progressed;
                let mut computed_pct = compute_theme_percent(theme, &entries);

                let returned = exit_theme_detail(ctx, &ui);
                entrance_frame = ctx.must(returned)?;
                if badge_pct.is_none() {
                    let settled =
                        settle_entrance_badge(ctx, &ui, &catalog, book, theme, &mut entrance_frame);
                    ctx.must(settled)?;
                    badge_pct =
                        read_theme_badge_percent(&entrance_frame.bgr, &ui, &catalog, book, theme);
                }

                ctx.trace.log(format!(
                    "courses book ach={} theme={} slot={}: badge_pct={badge_pct:?} computed_pct={computed_pct}% tasks={} unbound_progressed={unbound_progressed}",
                    book.ach_id,
                    theme.obfs_theme_id,
                    theme.slot_index,
                    entries.len(),
                ));

                let pct_mismatch = badge_pct.is_some_and(|badge| computed_pct != badge.value);
                if pct_mismatch || unbound_progressed > 0 {
                    ctx.trace.log(format!(
                        "courses book ach={} theme={} slot={}: anomaly badge={badge_pct:?} computed={computed_pct}% unbound_progressed={unbound_progressed}, retrying once",
                        book.ach_id, theme.obfs_theme_id, theme.slot_index,
                    ));

                    ctx.must(ctx.check_window())?;
                    ctx.set_stage(Stage::SwitchingCategory);
                    let reopened =
                        open_theme_detail(ctx, &ui, &catalog, book, theme, &mut entrance_frame);
                    if let Some(retry_detail) = ctx.must(reopened)? {
                        ctx.set_stage(Stage::Collecting);
                        let retry_scanned =
                            scan_theme(ctx, &ui, &catalog, book, theme, retry_detail);
                        let retry_outcome = ctx.must(retry_scanned)?;
                        let retry_pct = compute_theme_percent(theme, &retry_outcome.entries);

                        let retry_returned = exit_theme_detail(ctx, &ui);
                        entrance_frame = ctx.must(retry_returned)?;
                        if badge_pct.is_none() {
                            let settled = settle_entrance_badge(
                                ctx,
                                &ui,
                                &catalog,
                                book,
                                theme,
                                &mut entrance_frame,
                            );
                            ctx.must(settled)?;
                            badge_pct = read_theme_badge_percent(
                                &entrance_frame.bgr,
                                &ui,
                                &catalog,
                                book,
                                theme,
                            );
                        }

                        if let Some(badge) = badge_pct {
                            let expected = badge.value;
                            let (chosen, chosen_pct, source) = select_best_theme_entries(
                                theme,
                                expected,
                                entries,
                                retry_outcome.entries,
                            );
                            if source == "retry" {
                                stage_summary = retry_outcome.stage_summary;
                                stage_images = retry_outcome.stage_images;
                            } else if source == "merged" && chosen_pct != expected {
                                stage_images.extend(retry_outcome.stage_images);
                                stage_summary = format!(
                                    "initial {stage_summary} retry {}",
                                    retry_outcome.stage_summary
                                );
                            }
                            unbound_progressed = match source {
                                "retry" => retry_outcome.unbound_progressed,
                                "initial" => unbound_progressed,
                                _ => unbound_progressed.min(retry_outcome.unbound_progressed),
                            };
                            ctx.trace.log(format!(
                                "courses book ach={} theme={} slot={}: retry_pct={retry_pct}% selected={source} final_pct={chosen_pct}% expected={expected}% tasks={} unbound_progressed={unbound_progressed}",
                                book.ach_id,
                                theme.obfs_theme_id,
                                theme.slot_index,
                                chosen.len(),
                            ));
                            entries = chosen;
                            computed_pct = chosen_pct;
                        } else if retry_outcome.unbound_progressed < unbound_progressed
                            || retry_outcome.entries.len() > entries.len()
                        {
                            entries = retry_outcome.entries;
                            unbound_progressed = retry_outcome.unbound_progressed;
                            computed_pct = retry_pct;
                        }
                    }
                }

                if let Some(badge) = badge_pct {
                    let expected = badge.value;
                    if computed_pct != expected {
                        for (i, images) in stage_images.chunks(32).enumerate() {
                            if let Some(sheet) = theme::stage_sheet(images) {
                                let name =
                                    format!("course_stage_{}_{:02}", theme.obfs_theme_id, i + 1);
                                ctx.trace.snapshot(&name, &sheet);
                            }
                        }
                        ctx.trace.log(format!(
                            "course stage_check theme={} {stage_summary}",
                            theme.obfs_theme_id
                        ));
                        ctx.trace.issue(
                            format!(
                                "course_ach_{}: percent_mismatch theme={} slot={} expected={expected}% computed={computed_pct}% tasks={}",
                                book.ach_id,
                                theme.obfs_theme_id,
                                theme.slot_index,
                                entries.len(),
                            ),
                            Some(&pre_click_bgr),
                            Some("anomaly_course_percent_mismatch"),
                        );
                    } else if unbound_progressed > 0 {
                        ctx.trace.issue(
                            format!(
                                "course_ach_{}: unbound_progressed_card theme={} slot={} count={unbound_progressed}",
                                book.ach_id, theme.obfs_theme_id, theme.slot_index,
                            ),
                            Some(&pre_click_bgr),
                            Some("anomaly_course_unbound_card"),
                        );
                    }
                } else {
                    ctx.trace.issue(
                        format!(
                            "course_ach_{}: percent_unreadable theme={} slot={} computed={computed_pct}% tasks={}",
                            book.ach_id,
                            theme.obfs_theme_id,
                            theme.slot_index,
                            entries.len(),
                        ),
                        Some(&entrance_frame.bgr),
                        Some("anomaly_course_percent_unreadable"),
                    );
                }

                for item in entries {
                    let key = item.obfs_task_id.to_string();
                    let entry = courses_map.entry(key).or_insert(0);
                    if *entry == 0 {
                        book_owned += 1;
                    }
                    if item.completed_stage > *entry {
                        *entry = item.completed_stage;
                    }
                }

                ctx.progress.category_count = book_owned;
                ctx.progress.accepted_count = courses_map.len() as i32;
                completed_themes += 1;
                ctx.progress.completed_categories = completed_themes;
                ctx.publish_progress();
            }

            if let Some(summary) = book_summaries.get_mut(&book.ach_id) {
                summary.1 = book_owned;
            }
        }

        if visited_tabs.len() >= total_tabs {
            break;
        }

        ctx.must(ctx.check_window())?;
        ctx.set_stage(Stage::SwitchingCategory);
        let stepped = step_next_entrance_tab(ctx, &ui, &catalog, entrance_frame, current_tab);
        let (next_frame, maybe_next_tab) = ctx.must(stepped)?;
        entrance_frame = next_frame;
        let Some(next_tab) = maybe_next_tab else {
            break;
        };
        if visited_tabs.contains(&next_tab) {
            break;
        }
        current_tab = next_tab;
    }

    // Account for any locked tabs skipped by cyclic `E` traversal in progress totals.
    for book in &catalog.course_books {
        if !visited_tabs.contains(&book.tab_index) {
            ctx.trace.log(format!(
                "courses book ach={} (tab={}): skipped (tab locked)",
                book.ach_id, book.tab_index
            ));
            completed_themes += book.themes.len() as i32;
        }
    }
    ctx.progress.completed_categories = completed_themes.min(planned_themes as i32);
    ctx.publish_progress();

    // Preserve catalog book order in summaries.
    for book in &catalog.course_books {
        let (count, owned) = book_summaries.get(&book.ach_id).copied().unwrap_or((0, 0));
        ctx.summaries.push(CategorySummary {
            id: format!("course_ach_{}", book.ach_id),
            count,
            owned,
        });
    }

    ctx.trace.log(format!(
        "courses finished: total_ms={} visited_tabs={visited_tabs:?} recorded_tasks={} sanity_issues={}",
        started.elapsed().as_millis(),
        courses_map.len(),
        ctx.trace.sanity_issues.len(),
    ));

    ctx.finish_progress();
    Ok(ExportData::Courses(courses_map))
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::features::catalog::load_from_path;
    use crate::features::scan::modes::courses::vision::{
        detect_column_cards, resolve_completed_stage, score_display_index,
    };
    use crate::utils::apartment::Apartment;
    use crate::utils::image;

    #[test]
    fn real_dataset_matches_ground_truth_when_configured() {
        let Some(dir_os) = std::env::var_os("COURSE_EVAL_DIR") else {
            return;
        };
        let dataset_dir = PathBuf::from(dir_os);
        let manifest_path = dataset_dir.join("manifest.json");
        assert!(
            manifest_path.is_file(),
            "missing manifest.json in COURSE_EVAL_DIR"
        );

        let _apartment = Apartment::init_mta().expect("WinRT MTA init");
        let cat_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("data/catalog.bin");
        let catalog = load_from_path(&cat_path).expect("load data/catalog.bin");
        let manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&manifest_path).expect("read manifest.json"))
                .expect("parse manifest.json");

        let mut failures: Vec<String> = Vec::new();
        let mut checked_badges = 0usize;
        let mut checked_cards = 0usize;

        for ent in manifest["entrance"]
            .as_array()
            .expect("entrance array in manifest")
        {
            let file = ent["file"].as_str().unwrap();
            let png_bytes = std::fs::read(dataset_dir.join(file)).expect("read entrance png");
            let bgr = image::load_memory(&png_bytes, file).expect("decode entrance png");
            let ui = UiTransform::new(bgr.width() as i32, bgr.height() as i32);

            if !is_entrance_screen(&bgr, &ui) || is_detail_screen(&bgr, &ui) {
                failures.push(format!(
                    "{file}: screen classification failed (entrance={}, detail={})",
                    is_entrance_screen(&bgr, &ui),
                    is_detail_screen(&bgr, &ui),
                ));
            }

            let first_ach = ent["ach_ids"][0].as_u64().unwrap() as u8;
            let expected_tab = catalog
                .course_books
                .iter()
                .find(|b| b.ach_id == first_ach)
                .map(|b| b.tab_index)
                .expect("book in catalog");
            let detected_tab = identify_active_entrance_tab(&bgr, &ui, &catalog);
            if detected_tab.map(|(t, _)| t) != Some(expected_tab) {
                failures.push(format!(
                    "{file}: expected tab={expected_tab}, got {detected_tab:?}"
                ));
            }

            for badge in ent["badges"].as_array().unwrap() {
                let ach_id = badge["ach_id"].as_u64().unwrap() as u8;
                let obfs_theme_id = badge["obfs_theme_id"].as_u64().unwrap() as u32;
                let unlocked = badge["unlocked"].as_bool().unwrap();
                let book = catalog
                    .course_books
                    .iter()
                    .find(|b| b.ach_id == ach_id)
                    .expect("badge book");
                let theme = book
                    .themes
                    .iter()
                    .find(|t| t.obfs_theme_id == obfs_theme_id)
                    .expect("badge theme");

                let (lock_state, icon_score) =
                    classify_theme_badge_lock(&bgr, &ui, &catalog, book, theme);
                checked_badges += 1;

                if unlocked {
                    if lock_state == BadgeLockState::Locked {
                        failures.push(format!(
                            "{file}: unlocked ach={ach_id} slot={} misclassified as Locked (icon={icon_score:.3})",
                            theme.slot_index,
                        ));
                    }
                    let exp_pct = badge["expected_percent"].as_u64().unwrap() as u8;
                    let got_pct = read_theme_badge_percent(&bgr, &ui, &catalog, book, theme);
                    if got_pct.map(|p| p.value) != Some(exp_pct) {
                        failures.push(format!(
                            "{file}: ach={ach_id} slot={} expected {exp_pct}%, got {got_pct:?}",
                            theme.slot_index,
                        ));
                    }
                } else if book.themes.len() > 1 && lock_state != BadgeLockState::Locked {
                    failures.push(format!(
                        "{file}: locked ach={ach_id} slot={} expected Locked, got {lock_state:?} (icon={icon_score:.3})",
                        theme.slot_index,
                    ));
                }
            }
        }

        for det in manifest["detail"]
            .as_array()
            .expect("detail array in manifest")
        {
            let file = det["file"].as_str().unwrap();
            let ach_id = det["ach_id"].as_u64().unwrap() as u8;
            let scroll_offset = det["scroll_offset"].as_f64().unwrap_or(0.0);
            let png_bytes = std::fs::read(dataset_dir.join(file)).expect("read detail png");
            let bgr = image::load_memory(&png_bytes, file).expect("decode detail png");
            let ui = UiTransform::new(bgr.width() as i32, bgr.height() as i32);

            if !is_detail_screen(&bgr, &ui) {
                failures.push(format!("{file}: is_detail_screen returned false"));
            }

            let book = catalog
                .course_books
                .iter()
                .find(|b| b.ach_id == ach_id)
                .expect("detail book");
            let col1 = detect_column_cards(&bgr, &ui, &catalog, 1, book.digit_family);
            let col2 = detect_column_cards(&bgr, &ui, &catalog, 2, book.digit_family);

            let top_clear_y = if scroll_offset > 0.01 { 820.0 } else { 380.0 };
            let bot_clear_y = 7260.0;

            for card in det["cards"].as_array().unwrap() {
                let show_type = card["show_type"].as_u64().unwrap() as u8;
                let is_hidden = card["is_hidden"].as_bool().unwrap_or(false);
                let fully_in = card["fully_in_viewport"].as_bool().unwrap_or(false);
                let col = card["column"].as_u64().unwrap_or(1) as u8;
                let rect = card["card_rect"].as_array().unwrap();
                let y0 = rect[1].as_f64().unwrap();
                let y1 = rect[3].as_f64().unwrap();
                let detected_list = if col == 2 { &col2 } else { &col1 };

                if show_type == 3 || show_type == 4 || is_hidden {
                    if fully_in
                        && y0 >= top_clear_y
                        && y1 <= bot_clear_y
                        && let Some(hit) = detected_list
                            .iter()
                            .find(|d| d.y_banner >= y0 - 25.0 && d.y_banner <= y1 - 60.0)
                    {
                        failures.push(format!(
                            "{file}: non-playable card (show_type={show_type}, hidden={is_hidden}) at y={y0:.0}..{y1:.0} col={col} produced spurious detection at y_banner={:.1}",
                            hit.y_banner,
                        ));
                    }
                    continue;
                }

                if !fully_in || y0 < top_clear_y || y1 > bot_clear_y {
                    continue;
                }

                let display_index = card["display_index"].as_u64().unwrap() as u16;
                let total_stage = card["total_stage"].as_u64().unwrap() as u8;
                let exp_stage = card["expected_completed_stage"].as_u64().unwrap() as u8;
                let obfs_task_id = card["obfs_task_id"].as_u64().unwrap() as u32;
                checked_cards += 1;

                let matched = detected_list
                    .iter()
                    .filter(|d| d.y_banner >= y0 - 40.0 && d.y_banner <= y0 + 145.0)
                    .min_by(|a, b| (a.y_banner - y0).abs().total_cmp(&(b.y_banner - y0).abs()));

                let Some(det_card) = matched else {
                    failures.push(format!(
                        "{file}: missed playable card task={obfs_task_id} #{display_index:03} col={col} show_type={show_type} y={y0:.1}..{y1:.1}",
                    ));
                    continue;
                };

                let got_stage = resolve_completed_stage(&det_card.state, total_stage);
                if got_stage != exp_stage {
                    failures.push(format!(
                        "{file}: stage mismatch task={obfs_task_id} #{display_index:03} col={col} show_type={show_type} total={total_stage} expected={exp_stage} got={got_stage} state={:?} dscore={:.2}",
                        det_card.state,
                        score_display_index(&det_card.digit_scores, display_index),
                    ));
                }
            }

            // Cross-PC display/tone-mapping perturbation check (`0.84x` dim + `[1.06, 1.02, 0.96]` warm shift)
            // across representative detail frames from Books 1, 4, and 5.
            if file.contains("th101_bottom")
                || file.contains("th401_bottom")
                || file.contains("th402_mid")
                || file.contains("th504_top")
            {
                for (tag, gains) in [
                    ("dim_084", [0.84f32, 0.84, 0.84]),
                    ("warm_106", [1.06, 1.02, 0.95]),
                ] {
                    let mut pert = bgr.as_bytes().to_vec();
                    for px in pert.as_chunks_mut::<3>().0 {
                        px[0] = (f32::from(px[0]) * gains[2]).round().clamp(0.0, 255.0) as u8;
                        px[1] = (f32::from(px[1]) * gains[1]).round().clamp(0.0, 255.0) as u8;
                        px[2] = (f32::from(px[2]) * gains[0]).round().clamp(0.0, 255.0) as u8;
                    }
                    let pert_bgr =
                        crate::vision::BgrImage::from_raw(bgr.width(), bgr.height(), pert);
                    let p_col1 =
                        detect_column_cards(&pert_bgr, &ui, &catalog, 1, book.digit_family);
                    let p_col2 =
                        detect_column_cards(&pert_bgr, &ui, &catalog, 2, book.digit_family);

                    for card in det["cards"].as_array().unwrap() {
                        let show_type = card["show_type"].as_u64().unwrap() as u8;
                        let is_hidden = card["is_hidden"].as_bool().unwrap_or(false);
                        let fully_in = card["fully_in_viewport"].as_bool().unwrap_or(false);
                        let rect = card["card_rect"].as_array().unwrap();
                        let y0 = rect[1].as_f64().unwrap();
                        let y1 = rect[3].as_f64().unwrap();
                        if show_type >= 3
                            || is_hidden
                            || !fully_in
                            || y0 < top_clear_y
                            || y1 > bot_clear_y
                        {
                            continue;
                        }
                        let col = card["column"].as_u64().unwrap_or(1) as u8;
                        let total_stage = card["total_stage"].as_u64().unwrap() as u8;
                        let exp_stage = card["expected_completed_stage"].as_u64().unwrap() as u8;
                        let obfs_task_id = card["obfs_task_id"].as_u64().unwrap() as u32;
                        let dlist = if col == 2 { &p_col2 } else { &p_col1 };
                        let matched = dlist
                            .iter()
                            .filter(|d| d.y_banner >= y0 - 40.0 && d.y_banner <= y0 + 145.0)
                            .min_by(|a, b| {
                                (a.y_banner - y0).abs().total_cmp(&(b.y_banner - y0).abs())
                            });
                        match matched {
                            None => failures.push(format!(
                                "{file}[{tag}]: missed card task={obfs_task_id} col={col} y={y0:.1}"
                            )),
                            Some(dc) => {
                                let gs = resolve_completed_stage(&dc.state, total_stage);
                                if gs != exp_stage {
                                    failures.push(format!(
                                        "{file}[{tag}]: stage mismatch task={obfs_task_id} exp={exp_stage} got={gs}"
                                    ));
                                }
                            }
                        }
                    }
                }
            }
        }

        assert!(checked_badges >= 80, "checked_badges={checked_badges}");
        assert!(checked_cards >= 100, "checked_cards={checked_cards}");
        assert!(
            failures.is_empty(),
            "dataset failures ({}/{} badges, {} cards):\n{}",
            failures.len(),
            checked_badges,
            checked_cards,
            failures.join("\n"),
        );
    }

    #[test]
    fn high_fill_cumulative_cards_and_fading_slot_guard_match_expected() {
        let cat_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("data/catalog.bin");
        if !cat_path.is_file() {
            return;
        }
        let catalog = load_from_path(&cat_path).expect("load data/catalog.bin");

        // A mid-fade-in slot-4 badge on books 4+ (blank/translucent background, `icon_score < 0.45`)
        // must stay `Uncertain` rather than prematurely skipping an unlocked theme as `Locked`.
        let ui_blank = UiTransform::new(1920, 7680);
        let blank = crate::vision::BgrImage::from_raw(1920, 7680, vec![196u8; 1920 * 7680 * 3]);
        for ach_id in [4u8, 5u8] {
            let book = catalog
                .course_books
                .iter()
                .find(|b| b.ach_id == ach_id)
                .unwrap();
            let (lock_state, icon_score) =
                classify_theme_badge_lock(&blank, &ui_blank, &catalog, book, &book.themes[4]);
            assert!(icon_score < 0.45);
            assert_eq!(lock_state, BadgeLockState::Uncertain, "ach={ach_id}");
        }

        let Some(diag_os) = std::env::var_os("COURSE_EVAL_DIAG_DIR") else {
            return;
        };
        let _apartment = Apartment::init_mta().expect("WinRT MTA init");
        let diag_dir = PathBuf::from(diag_os);

        // Full 16-card page with two high-fill (`12/17` and `9/12`) 3-stage photo cards at bottom
        // must resolve all 16 cards (14 completed + 2 at stage 2) and hit exact 90%.
        let p_b5 = diag_dir.join("sample_book5_high_fill.png");
        if p_b5.is_file() {
            let bgr = image::load_memory(&std::fs::read(&p_b5).unwrap(), "b5").unwrap();
            let ui = UiTransform::new(bgr.width() as i32, bgr.height() as i32);
            let book5 = catalog.course_books.iter().find(|b| b.ach_id == 5).unwrap();
            let theme_b5 = &book5.themes[3];
            let c1 = detect_column_cards(&bgr, &ui, &catalog, 1, book5.digit_family);
            let c2 = detect_column_cards(&bgr, &ui, &catalog, 2, book5.digit_family);
            assert_eq!(c1.len() + c2.len(), 16);
            let last_left = c1.last().unwrap();
            let last_right = c2.last().unwrap();
            assert_eq!(resolve_completed_stage(&last_left.state, 3), 2);
            assert_eq!(resolve_completed_stage(&last_right.state, 3), 2);

            let mut entries = Vec::new();
            for story in &theme_b5.stories[..3] {
                for task in &story.tasks {
                    entries.push(percent::ScannedCourseTask {
                        obfs_task_id: task.obfs_task_id,
                        completed_stage: 1,
                        claimed_stage: 1,
                    });
                }
            }
            for task in &theme_b5.stories[3].tasks {
                entries.push(percent::ScannedCourseTask {
                    obfs_task_id: task.obfs_task_id,
                    completed_stage: 2,
                    claimed_stage: 2,
                });
            }
            assert_eq!(compute_theme_percent(theme_b5, &entries), 90);
        }

        // Faint 0%-fill coral card on book 1 (`0/10`, active dot 1 -> stage 0) and high-fill
        // cumulative coral card on book 4 (`47` progress, active dot 3 -> stage 2).
        for (fname, ach_id, col, min_y, max_y, total_stage, exp_stage) in [
            (
                "sample_book1_zero_fill.png",
                1u8,
                1u8,
                1950.0f64,
                2150.0f64,
                3u8,
                0u8,
            ),
            (
                "sample_book4_high_fill.png",
                4u8,
                1u8,
                4450.0f64,
                4750.0f64,
                3u8,
                2u8,
            ),
        ] {
            let p = diag_dir.join(fname);
            if !p.is_file() {
                continue;
            }
            let bgr = image::load_memory(&std::fs::read(&p).unwrap(), fname).unwrap();
            let ui = UiTransform::new(bgr.width() as i32, bgr.height() as i32);
            let book = catalog
                .course_books
                .iter()
                .find(|b| b.ach_id == ach_id)
                .unwrap();
            let cards = detect_column_cards(&bgr, &ui, &catalog, col, book.digit_family);
            let hit = cards
                .iter()
                .find(|c| c.y_banner >= min_y && c.y_banner <= max_y)
                .unwrap_or_else(|| {
                    panic!(
                        "{fname}: card not found in {min_y}..{max_y}, got ys={:?}",
                        cards.iter().map(|c| c.y_banner).collect::<Vec<_>>()
                    )
                });
            assert_eq!(
                resolve_completed_stage(&hit.state, total_stage),
                exp_stage,
                "{fname} y={:.1} state={:?}",
                hit.y_banner,
                hit.state,
            );
        }
    }
}
