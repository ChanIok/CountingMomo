use std::collections::{BTreeSet, HashSet};
use std::thread;
use std::time::Duration;

use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;

use crate::core::Error;
use crate::features::catalog::{CatalogItem, ScanCatalog, SuitEntry};
use crate::features::scan::capture::{self, Frame};
use crate::features::scan::context::ScanContext;
use crate::features::scan::modes::sketches::vision::{
    BACK_BTN_X, BACK_BTN_Y, COMP_LIST_RIGHT_MARGIN, COMP_LIST_X0, COMP_MATCH_THRESHOLD,
    COMP_SCROLL_X, COMP_SCROLL_Y, COMP_SLOT_STEP, MAKE_Q_TAIL_THRESHOLD, MAKE_Q_THRESHOLD, PARK_X,
    PARK_Y, RIGHT_SUIT_BTN_X, RIGHT_SUIT_BTN_Y, SKETCH_ICON_BOUNDS, SUIT_LIST_CLASSES,
    is_suit_detail_panel, match_suit_portrait_filtered, score_make_question, suit_tab_key,
};
use crate::features::scan::shared::UiTransform;
use crate::features::scan::shared::matcher::{resolve_unique_matches, score_all_items};
use crate::features::scan::shared::visual::region_diff_fraction;
use crate::features::scan::types::Stage;
use crate::features::window;
use crate::vision::BgrImage;
use crate::vision::ops::downsample_bgr_to_rgb;

struct MakeSlotsRead {
    first_q: Option<usize>,
    icons: Vec<Vec<u8>>,
    tail_violation: Option<(usize, f64)>,
}

fn read_make_slots(
    bgr: &BgrImage,
    ui: &UiTransform,
    catalog: &ScanCatalog,
    base_x0: f64,
    start_slot: usize,
    end_slot: usize,
    list_y: f64,
) -> MakeSlotsRead {
    let mut first_q: Option<usize> = None;
    let mut icons: Vec<Vec<u8>> = Vec::new();
    let mut tail_violation: Option<(usize, f64)> = None;

    for slot in start_slot..end_slot {
        let sx = base_x0 + slot as f64 * COMP_SLOT_STEP;
        let q = score_make_question(
            bgr,
            ui.px(sx + 14.0 + 52.0),
            ui.py(list_y + 60.0 + 40.0),
            ui.px(64.0),
            ui.py(88.0),
            catalog,
        );
        if first_q.is_some() {
            // The detail strip sorts locked ('?') components to the tail after owned pieces.
            if q < MAKE_Q_TAIL_THRESHOLD && tail_violation.is_none() {
                tail_violation = Some((slot, q));
            }
            continue;
        }
        if q >= MAKE_Q_THRESHOLD {
            first_q = Some(slot);
            continue;
        }
        icons.push(downsample_bgr_to_rgb(
            bgr,
            ui.px(sx + 14.0),
            ui.py(list_y + 60.0),
            ui.px(168.0),
            ui.py(168.0),
            catalog.icon_sz,
            catalog.icon_sz,
        ));
    }
    MakeSlotsRead {
        first_q,
        icons,
        tail_violation,
    }
}

fn resolve_suit_component_ids(
    observed_icons: &[Vec<u8>],
    suit: &SuitEntry,
    catalog: &ScanCatalog,
) -> Vec<u32> {
    let comp_items: Vec<CatalogItem> = suit
        .comps
        .iter()
        .map(|c| CatalogItem {
            obfs_id: c.obfs_id,
            quality: suit.quality,
            prop: suit.prop,
            icon_idx: c.icon_idx,
        })
        .collect();
    let score_vecs: Vec<Vec<f64>> = observed_icons
        .iter()
        .map(|ic| score_all_items(ic, &comp_items, catalog, SKETCH_ICON_BOUNDS, 0.0))
        .collect();
    resolve_unique_matches(&score_vecs, &comp_items, COMP_MATCH_THRESHOLD)
        .into_iter()
        .flatten()
        .map(|(id, _)| id)
        .collect()
}

/// Inspect the component sketches of the currently displayed outfit on the crafting detail view
/// (first viewport plus an optional horizontal wheel scroll when more pieces exist than fit on screen).
#[allow(clippy::too_many_arguments)]
fn inspect_suit_components(
    ctx: &mut ScanContext,
    ui: &UiTransform,
    catalog: &ScanCatalog,
    frame: &Frame,
    suit: &SuitEntry,
    vis_slots: usize,
    tail_x0: f64,
    park_pt: POINT,
) -> Result<(Vec<u32>, Option<usize>), Error> {
    let target = ctx.target;
    let comp_count = suit.comps.len();
    let frame1_slots = vis_slots.min(comp_count);

    // The horizontal component strip stays top-anchored regardless of window height.
    const COMP_LIST_Y: f64 = 218.0;

    let mut f1 = read_make_slots(
        &frame.bgr,
        ui,
        catalog,
        COMP_LIST_X0,
        0,
        frame1_slots,
        COMP_LIST_Y,
    );
    if f1.tail_violation.is_some()
        && let Some(fresh) = ctx.capture_fresh_frame(150)?
    {
        let retry = read_make_slots(
            &fresh.bgr,
            ui,
            catalog,
            COMP_LIST_X0,
            0,
            frame1_slots,
            COMP_LIST_Y,
        );
        if retry.tail_violation.is_none() {
            f1 = retry;
        } else if let (Some(qs), Some((bad_slot, bad_q))) = (retry.first_q, retry.tail_violation) {
            ctx.trace.issue(
                format!(
                    "suit_make suit={}: suit_make_q_order f1 first_q={qs} non_q_after=slot{bad_slot}(q={bad_q:.3})",
                    suit.obfs_id
                ),
                Some(&fresh.bgr),
                Some(&format!("anomaly_suit_make_q_order_{}", suit.obfs_id)),
            );
            f1 = retry;
            f1.tail_violation = None;
        }
    }
    if let (Some(qs), Some((bad_slot, bad_q))) = (f1.first_q, f1.tail_violation) {
        ctx.trace.issue(
            format!(
                "suit_make suit={}: suit_make_q_order f1 first_q={qs} non_q_after=slot{bad_slot}(q={bad_q:.3})",
                suit.obfs_id
            ),
            Some(&frame.bgr),
            Some(&format!("anomaly_suit_make_q_order_{}", suit.obfs_id)),
        );
    }
    let frame1_first_q = f1.first_q;
    let frame1_icons = f1.icons;

    let suit_owned = if frame1_first_q.is_none() && comp_count <= vis_slots {
        suit.comps.iter().map(|c| c.obfs_id).collect()
    } else if frame1_first_q.is_none() && comp_count > vis_slots {
        let scroll_pt = ui.point(COMP_SCROLL_X, COMP_SCROLL_Y);
        let strip_rect = [
            COMP_LIST_X0,
            COMP_LIST_Y + 40.0,
            (ui.design_w - COMP_LIST_RIGHT_MARGIN - COMP_LIST_X0).max(200.0),
            200.0,
        ];
        let initial_notches = (((comp_count - vis_slots) as i32) * 20 + 24).clamp(32, 160);
        window::scroll_with_hover(&*ctx.control, &target, scroll_pt, initial_notches, park_pt)?;
        thread::sleep(Duration::from_millis(280));
        let mut frame2 = ctx.settled_frame_after(
            capture::source_time(),
            1.2,
            false,
            true,
            "sketches sample_timeout",
        )?;
        let mut strip_diff = region_diff_fraction(&frame.bgr, &frame2.bgr, ui, strip_rect, 18);
        if strip_diff < 0.01 {
            thread::sleep(Duration::from_millis(260));
            window::scroll_with_hover(&*ctx.control, &target, scroll_pt, initial_notches, park_pt)?;
            thread::sleep(Duration::from_millis(280));
            frame2 = ctx.settled_frame_after(
                capture::source_time(),
                1.2,
                false,
                true,
                "sketches sample_timeout",
            )?;
            strip_diff = region_diff_fraction(&frame.bgr, &frame2.bgr, ui, strip_rect, 18);
        }

        if strip_diff < 0.01 {
            ctx.trace.issue(
                format!(
                    "suit_make suit={}: suit_make_comp_scroll_stalled (diff={strip_diff:.4})",
                    suit.obfs_id
                ),
                Some(&frame2.bgr),
                Some(&format!("anomaly_suit_make_comp_scroll_{}", suit.obfs_id)),
            );
            return Ok((
                resolve_suit_component_ids(&frame1_icons, suit, catalog),
                frame1_first_q,
            ));
        }

        // Confirm the strip has reached the right boundary before inspecting tail slots at `tail_x0`.
        let mut extra_scrolls = 0usize;
        for _ in 0..6 {
            window::scroll_with_hover(&*ctx.control, &target, scroll_pt, 40, park_pt)?;
            thread::sleep(Duration::from_millis(220));
            let next = ctx.settled_frame_after(
                capture::source_time(),
                1.0,
                false,
                true,
                "sketches sample_timeout",
            )?;
            let more_diff = region_diff_fraction(&frame2.bgr, &next.bgr, ui, strip_rect, 18);
            frame2 = next;
            if more_diff < 0.01 {
                break;
            }
            extra_scrolls += 1;
        }
        if extra_scrolls > 0 {
            ctx.trace.log(format!(
                "  suit_make suit={} comps={comp_count} comp_scroll extra_steps={extra_scrolls}",
                suit.obfs_id
            ));
        }

        let last_slot = vis_slots - 1;
        let last_sx = tail_x0 + last_slot as f64 * COMP_SLOT_STEP;
        let last_q = score_make_question(
            &frame2.bgr,
            ui.px(last_sx + 14.0 + 52.0),
            ui.py(COMP_LIST_Y + 60.0 + 40.0),
            ui.px(64.0),
            ui.py(88.0),
            catalog,
        );
        if last_q < MAKE_Q_THRESHOLD {
            suit.comps.iter().map(|c| c.obfs_id).collect()
        } else {
            let tail_extra = comp_count - vis_slots;
            let overlap_start = vis_slots.saturating_sub(tail_extra);
            let mut f2 = read_make_slots(
                &frame2.bgr,
                ui,
                catalog,
                tail_x0,
                overlap_start,
                vis_slots,
                COMP_LIST_Y,
            );
            if f2.tail_violation.is_some()
                && let Some(fresh2) = ctx.capture_fresh_frame(150)?
            {
                let retry2 = read_make_slots(
                    &fresh2.bgr,
                    ui,
                    catalog,
                    tail_x0,
                    overlap_start,
                    vis_slots,
                    COMP_LIST_Y,
                );
                if retry2.tail_violation.is_none() {
                    f2 = retry2;
                } else if let (Some(qs), Some((bad_slot, bad_q))) =
                    (retry2.first_q, retry2.tail_violation)
                {
                    ctx.trace.issue(
                        format!(
                            "suit_make suit={}: suit_make_q_order f2 first_q={qs} non_q_after=slot{bad_slot}(q={bad_q:.3})",
                            suit.obfs_id
                        ),
                        Some(&fresh2.bgr),
                        Some(&format!("anomaly_suit_make_q_order_f2_{}", suit.obfs_id)),
                    );
                    f2 = retry2;
                    f2.tail_violation = None;
                }
            }
            if let (Some(qs), Some((bad_slot, bad_q))) = (f2.first_q, f2.tail_violation) {
                ctx.trace.issue(
                    format!(
                        "suit_make suit={}: suit_make_q_order f2 first_q={qs} non_q_after=slot{bad_slot}(q={bad_q:.3})",
                        suit.obfs_id
                    ),
                    Some(&frame2.bgr),
                    Some(&format!("anomaly_suit_make_q_order_f2_{}", suit.obfs_id)),
                );
            }

            let mut observed_icons = frame1_icons;
            observed_icons.extend(f2.icons);
            resolve_suit_component_ids(&observed_icons, suit, catalog)
        }
    } else {
        resolve_suit_component_ids(&frame1_icons, suit, catalog)
    };

    Ok((suit_owned, frame1_first_q))
}

pub(super) fn open_suit_detail_panel(
    ctx: &mut ScanContext,
    ui: &UiTransform,
    catalog: &ScanCatalog,
    click_dx: f64,
    click_dy: f64,
) -> Result<Option<Frame>, Error> {
    let target = ctx.target;
    let park_pt = ui.point(PARK_X, PARK_Y);
    for jitter_y in [0.0, -10.0, 10.0] {
        let pt = ui.point(click_dx, click_dy + jitter_y);
        let after_click = capture::source_time();
        window::click_and_park(&*ctx.control, &target, pt, park_pt)?;
        // Component strip ignores pointer and wheel input for `visible_slots * 50ms + 400ms` (~0.70s) after opening.
        thread::sleep(Duration::from_millis(720));
        let make_frame =
            ctx.settled_frame_after(after_click, 2.5, true, true, "sketches sample_timeout")?;
        if is_suit_detail_panel(&make_frame.bgr, ui, catalog) {
            return Ok(Some(make_frame));
        }
        ctx.trace.log(format!(
            "suit_make open retry: click=({:.1},{:.1}) did not enter detail view",
            click_dx,
            click_dy + jitter_y
        ));
    }
    Ok(None)
}

fn exit_suit_detail_panel(
    ctx: &mut ScanContext,
    ui: &UiTransform,
    catalog: &ScanCatalog,
) -> Result<Option<Frame>, Error> {
    let target = ctx.target;
    let park_pt = ui.point(PARK_X, PARK_Y);
    for attempt in 0..3 {
        let after_exit = capture::source_time();
        if attempt == 0 {
            window::press_key(&*ctx.control, &target, VK_ESCAPE.0)?;
        } else {
            window::click_and_park(
                &*ctx.control,
                &target,
                ui.point(BACK_BTN_X, BACK_BTN_Y),
                park_pt,
            )?;
        }
        thread::sleep(Duration::from_millis(380));
        let back =
            ctx.settled_frame_after(after_exit, 2.5, true, true, "sketches sample_timeout")?;
        if !is_suit_detail_panel(&back.bgr, ui, catalog) {
            return Ok(Some(back));
        }
    }
    Ok(None)
}

/// Scan incomplete outfits in the active tab via the crafting detail view.
/// Skips component inspection for outfits already confirmed complete in `done_ids`, inspects all
/// pending outfits plus any unresolved grid cards, and exits as soon as all targets are verified.
/// Returns `(refreshed_list_frame, inspected_count)`.
#[allow(clippy::too_many_arguments)]
pub(super) fn scan_suit_detail_panel(
    ctx: &mut ScanContext,
    ui: &UiTransform,
    catalog: &ScanCatalog,
    initial_frame: Frame,
    owned_sketches: &mut BTreeSet<u32>,
    done_ids: &HashSet<u32>,
    pending_ids: &HashSet<u32>,
    unresolved_cards: usize,
    expected_suits: usize,
) -> Result<(Option<Frame>, usize), Error> {
    let target = ctx.target;
    let vis_slots = ((ui.design_w - COMP_LIST_X0 - COMP_LIST_RIGHT_MARGIN) / COMP_SLOT_STEP)
        .floor()
        .max(5.0) as usize;
    let list_right = ui.design_w - COMP_LIST_RIGHT_MARGIN;
    let tail_x0 = list_right - vis_slots as f64 * COMP_SLOT_STEP;
    let park_pt = ui.point(PARK_X, PARK_Y);

    let mut remaining: HashSet<u32> = pending_ids.clone();
    let mut extra_inspected = 0usize;
    let mut visited_suits: HashSet<u32> = HashSet::new();
    let mut inspected_count = 0usize;
    let mut frame = initial_frame;
    let max_suits = catalog.suits.len() + 2;

    for _ in 0..max_suits {
        ctx.check_window()?;
        let Some(sm) = match_suit_portrait_filtered(
            &frame.bgr,
            ui.px(116.0),
            ui.py(115.0 + ui.center_dy),
            ui.px(448.0),
            ui.py(658.0),
            catalog,
            19,
            Some(&SUIT_LIST_CLASSES),
        ) else {
            break;
        };
        if sm.score < 0.30 {
            ctx.trace.log(format!(
                "suit_make stop: portrait score={:.3} < 0.30",
                sm.score
            ));
            break;
        }
        let suit = &catalog.suits[sm.suit_index];
        if !visited_suits.insert(suit.obfs_id) {
            break;
        }

        ctx.progress.category = suit_tab_key(suit.classification).to_string();
        ctx.set_stage(Stage::Collecting);

        if !done_ids.contains(&suit.obfs_id) {
            if !remaining.remove(&suit.obfs_id) {
                extra_inspected += 1;
            }
            let (suit_owned, frame1_first_q) = inspect_suit_components(
                ctx, ui, catalog, &frame, suit, vis_slots, tail_x0, park_pt,
            )?;
            let owned_count = suit_owned.len();
            inspected_count += 1;
            ctx.trace.log(format!(
                "suit_make suit={} cls={} score={:.3} margin={:.3} comps={} f1_q={frame1_first_q:?} owned={owned_count}",
                suit.obfs_id,
                suit.classification,
                sm.score,
                sm.margin,
                suit.comps.len(),
            ));
            for id in suit_owned {
                owned_sketches.insert(id);
            }
            ctx.progress.accepted_count = owned_sketches.len() as i32;
            ctx.publish_progress();
        } else {
            ctx.trace.log(format!(
                "suit_make skip_done suit={} cls={} score={:.3}",
                suit.obfs_id, suit.classification, sm.score
            ));
        }

        if remaining.is_empty() && extra_inspected >= unresolved_cards {
            break;
        }

        let max_attempts = if expected_suits <= 1 && visited_suits.len() == 1 {
            1
        } else {
            3
        };
        let mut advanced: Option<Frame> = None;
        for attempt in 0..max_attempts {
            let y_jitter = [0.0, -8.0, 8.0][attempt];
            let right_pt = ui.point(RIGHT_SUIT_BTN_X, RIGHT_SUIT_BTN_Y + ui.center_dy + y_jitter);
            window::click_and_park(&*ctx.control, &target, right_pt, park_pt)?;
            thread::sleep(Duration::from_millis(720));
            let mut next = ctx.settled_frame_after(
                capture::source_time(),
                1.2,
                false,
                true,
                "sketches sample_timeout",
            )?;
            let mut next_id = match_suit_portrait_filtered(
                &next.bgr,
                ui.px(116.0),
                ui.py(115.0 + ui.center_dy),
                ui.px(448.0),
                ui.py(658.0),
                catalog,
                19,
                Some(&SUIT_LIST_CLASSES),
            )
            .filter(|m| m.score >= 0.30)
            .map(|m| catalog.suits[m.suit_index].obfs_id);
            if next_id.is_none()
                && let Some(fresh) = ctx.capture_fresh_frame(280)?
            {
                next = fresh;
                next_id = match_suit_portrait_filtered(
                    &next.bgr,
                    ui.px(116.0),
                    ui.py(115.0 + ui.center_dy),
                    ui.px(448.0),
                    ui.py(658.0),
                    catalog,
                    19,
                    Some(&SUIT_LIST_CLASSES),
                )
                .filter(|m| m.score >= 0.30)
                .map(|m| catalog.suits[m.suit_index].obfs_id);
            }
            if next_id.is_some() && next_id != Some(suit.obfs_id) {
                advanced = Some(next);
                break;
            }
            ctx.trace.log(format!(
                "suit_make right_btn attempt={attempt} unchanged on suit={} (next_id={next_id:?})",
                suit.obfs_id
            ));
        }

        match advanced {
            Some(next) => frame = next,
            None => {
                if max_attempts > 1 {
                    ctx.trace.issue(
                        format!(
                            "suit_make: right_btn_stalled after suit={} (visited={}, expected={expected_suits}, rem={}, extra={extra_inspected}/{unresolved_cards})",
                            suit.obfs_id,
                            visited_suits.len(),
                            remaining.len(),
                        ),
                        Some(&frame.bgr),
                        Some("anomaly_suit_make_stalled"),
                    );
                }
                break;
            }
        }
    }

    if !remaining.is_empty() || extra_inspected < unresolved_cards {
        ctx.trace.issue(
            format!(
                "suit_make: suit_make_missing_pending remaining={} extra={extra_inspected}/{unresolved_cards} visited={}",
                remaining.len(),
                visited_suits.len(),
            ),
            Some(&frame.bgr),
            Some("anomaly_suit_make_missing_pending"),
        );
    }

    let returned = exit_suit_detail_panel(ctx, ui, catalog)?;
    Ok((returned, inspected_count))
}
