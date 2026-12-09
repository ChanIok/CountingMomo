use std::collections::{BTreeSet, HashMap, HashSet};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;

use crate::core::{Error, error};
use crate::features::result::ExportData;
use crate::features::scan::capture::{self, Frame};
use crate::features::scan::catalog::{
    self, CatalogItem, GridPhaseKind, IconBounds, ScanCatalog, SuitEntry, UiTransform,
    detect_dress_prop, detect_dress_quality, detect_scrollbar, downsample_bgr_to_rgb,
    has_dress_card, has_suit_card, match_items, match_suit_portrait, match_suit_portrait_filtered,
    measure_vertical_shift, refine_grid_phase, region_diff_fraction, region_luma_stats,
    resolve_unique_matches, resolve_unique_matches_with_margins, score_all_items,
    score_make_question,
};
use crate::features::scan::progress::publish_progress;
use crate::features::scan::runtime::{self, ScanInterrupt};
use crate::features::scan::state::WorkerContext;
use crate::features::scan::types::{CategorySummary, Stage};
use crate::features::window;
use crate::vision::BgrImage;

const STABLE_SECONDS: f64 = 0.25;
const CHANNEL_TOLERANCE: u8 = 20;
const MAX_DIFF_FRACTION: f64 = 0.03;

const TAB_CLICK_X: f64 = 130.0;
const TAB_FIRST_Y: f64 = 199.0;
const TAB_STEP_Y: f64 = 123.0;
const MAX_TABS: usize = 7;
const TAB_MIN_STD: f64 = 14.0;
const TAB_MIN_HGRAD: f64 = 3.5;

const BACK_BTN_X: f64 = 72.0;
const BACK_BTN_Y: f64 = 52.0;
const PARK_X: f64 = 600.0;
const PARK_Y: f64 = 40.0;

const SUIT_CARD_X0: f64 = 344.0;
const SUIT_CARD_Y0: f64 = 85.0;
const SUIT_PORTRAIT_DX: f64 = 44.0;
const SUIT_PORTRAIT_DY: f64 = 13.0;
const SUIT_LIST_X0: f64 = SUIT_CARD_X0 + SUIT_PORTRAIT_DX;
const SUIT_LIST_COL_STEP: f64 = 299.2;
const SUIT_LIST_ROW_STEP: f64 = 456.6624;
const SUIT_LIST_COLS: usize = 5;
const SUIT_LIST_Y: f64 = SUIT_CARD_Y0 + SUIT_PORTRAIT_DY;
const SUIT_LIST_W: f64 = 224.0;
const SUIT_LIST_H: f64 = 329.0;
const SUIT_LIST_VIEW_TOP: f64 = 65.0;
const SUIT_LIST_VIEW_BOTTOM_MARGIN: f64 = 76.0;
const SUIT_SB_X: f64 = 1871.0;
const MAX_SUIT_SCROLLS: usize = 60;
const SUIT_LIST_CLASSES: [u8; 2] = [2, 3];

const RIGHT_SUIT_BTN_X: f64 = 644.0;
const RIGHT_SUIT_BTN_Y: f64 = 530.0;
const COMP_LIST_X0: f64 = 736.3;
const COMP_LIST_RIGHT_MARGIN: f64 = 57.8;
const COMP_SLOT_STEP: f64 = 206.0;
const COMP_SCROLL_X: f64 = 1150.0;
const COMP_SCROLL_Y: f64 = 350.0;

const DRESS_X0: f64 = 303.0;
const DRESS_LIST_TOP_Y: f64 = 87.0;
const DRESS_TOP_Y: f64 = 97.0;
const DRESS_COL_STEP: f64 = 254.0;
const DRESS_ROW_STEP: f64 = 400.0;
const DRESS_COLS: usize = 6;
const DRESS_ICON_DX: f64 = 62.0;
const DRESS_ICON_DY: f64 = 51.0;
const DRESS_ICON_SZ: f64 = 196.0;
// Exclude outer card frame borders (col 0/23) and corner badges/embellishments from 24x24 icon ZNCC.
const SKETCH_ICON_BOUNDS: IconBounds = IconBounds::new(2, 22, 1, 22);
const DRESS_STRIP_DY: f64 = 130.0;
const DRESS_STRIP_H: f64 = 170.0;
// List edge fade dims roughly the top/bottom 7.5% of the visible grid height.
const MASK_UV_FRACTION: f64 = 0.075;
// Card existence is verified by `has_dress_card`, so thin accessories with lower full-box ZNCC resolve cleanly.
const DRESS_MATCH_THRESHOLD: f64 = 0.15;
const DRESS_PROP_MISMATCH_PENALTY: f64 = 0.25;
const DRESS_QUALITY_MISMATCH_PENALTY: f64 = 0.10;
const DRESS_LOW_CONF_SCORE: f64 = 0.28;
const DRESS_LOW_CONF_MARGIN: f64 = 0.02;
const COMP_MATCH_THRESHOLD: f64 = 0.15;
const MAKE_Q_THRESHOLD: f64 = 0.72;
const MAKE_Q_TAIL_THRESHOLD: f64 = 0.65;

const MAX_DRESS_SCROLLS: usize = 300;

fn suit_tab_key(classification: u8) -> &'static str {
    match classification {
        1 => "sketches_miracle",
        7 => "sketches_legendary",
        2 => "sketches_ability",
        _ => "sketches_stylish",
    }
}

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
    if require_change && let Some(frame) = wait_frame(ctx, capture::source_time(), 0.8, false)? {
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
        "sketches sample_timeout",
    ))
}

fn capture_fresh_frame(ctx: &mut WorkerContext, delay_ms: u64) -> Result<Option<Frame>, Error> {
    if delay_ms > 0 {
        thread::sleep(Duration::from_millis(delay_ms));
    }
    wait_frame(ctx, capture::source_time(), 1.2, false)
}

fn park_pointer(ctx: &WorkerContext, ui: &UiTransform) {
    let target = ctx.session.resources.target;
    let _ = window::position_pointer(&ctx.control, &target, ui.point(PARK_X, PARK_Y));
}

/// Sample luma mean, stddev, and horizontal stroke gradient across a sidebar tab slot
/// on a 2-design-unit grid (scale-invariant across 720p..4K and tall aspect ratios).
fn tab_slot_stats(bgr: &BgrImage, ui: &UiTransform, cy: f64) -> (f64, f64, f64) {
    let sw = bgr.width() as i32;
    let sh = bgr.height() as i32;
    if sw <= 0 || sh <= 0 {
        return (0.0, 0.0, 0.0);
    }

    let data = bgr.as_bytes();
    let stride = bgr.width();
    let mut sum = 0.0;
    let mut sq = 0.0;
    let mut hgrad = 0.0;
    let mut count = 0usize;
    let mut hcount = 0usize;

    for iy in 0..25 {
        let py = (ui.py(cy - 25.0 + iy as f64 * 2.0).round() as i32).clamp(0, sh - 1) as usize;
        let row = py * stride;
        let mut prev_l: Option<f64> = None;

        for ix in 0..100 {
            let px = (ui.px(40.0 + ix as f64 * 2.0).round() as i32).clamp(0, sw - 1) as usize;
            let o = (row + px) * 3;
            let l =
                0.299 * data[o + 2] as f64 + 0.587 * data[o + 1] as f64 + 0.114 * data[o] as f64;
            sum += l;
            sq += l * l;
            count += 1;

            if let Some(prev) = prev_l {
                hgrad += (l - prev).abs();
                hcount += 1;
            }
            prev_l = Some(l);
        }
    }

    if count == 0 || hcount == 0 {
        return (0.0, 0.0, 0.0);
    }

    let n = count as f64;
    let mean = sum / n;
    let std = (sq / n - mean * mean).max(0.0).sqrt();
    (mean, std, hgrad / hcount as f64)
}

fn is_tab_present(std: f64, hgrad: f64) -> bool {
    std > TAB_MIN_STD && hgrad > TAB_MIN_HGRAD
}

fn count_visible_tabs(bgr: &BgrImage, ui: &UiTransform) -> usize {
    let mut count = 0;
    for k in 0..MAX_TABS {
        let cy = TAB_FIRST_Y + k as f64 * TAB_STEP_Y;
        if cy + 30.0 > ui.design_h {
            break;
        }
        let (_, std, hgrad) = tab_slot_stats(bgr, ui, cy);
        if is_tab_present(std, hgrad) {
            count += 1;
        } else {
            break;
        }
    }
    count
}

fn selected_tab(bgr: &BgrImage, ui: &UiTransform, tab_count: usize) -> Option<usize> {
    if tab_count < 2 {
        return None;
    }
    let mut means = Vec::with_capacity(tab_count);
    for k in 0..tab_count {
        let cy = TAB_FIRST_Y + k as f64 * TAB_STEP_Y;
        let (mean, std, hgrad) = tab_slot_stats(bgr, ui, cy);
        means.push(if is_tab_present(std, hgrad) {
            mean
        } else {
            0.0
        });
    }
    let (best_idx, &best_mean) = means.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1))?;
    let mut others: Vec<f64> = means
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != best_idx)
        .map(|(_, &m)| m)
        .collect();
    others.sort_by(f64::total_cmp);
    let median = others[others.len() / 2];
    (best_mean - median >= 18.0).then_some(best_idx)
}

fn is_suit_detail_panel(bgr: &BgrImage, ui: &UiTransform, catalog: &ScanCatalog) -> bool {
    let Some(m) = match_suit_portrait(
        bgr,
        ui.px(116.0),
        ui.py(115.0 + ui.center_dy),
        ui.px(448.0),
        ui.py(658.0),
        catalog,
        19,
    ) else {
        return false;
    };
    m.score >= 0.40 && m.margin >= 0.06
}

#[derive(Clone, Copy)]
enum DressPoolKind {
    Rare,
    Aroma,
    Cloak,
}

impl DressPoolKind {
    fn key(self) -> &'static str {
        match self {
            Self::Rare => "sketches_rare",
            Self::Aroma => "sketches_aroma",
            Self::Cloak => "sketches_cloak",
        }
    }

    fn items(self, catalog: &ScanCatalog) -> &[CatalogItem] {
        match self {
            Self::Rare => &catalog.rare_pieces,
            Self::Aroma => &catalog.aromas,
            Self::Cloak => &catalog.momo_cloaks,
        }
    }
}

/// Probe up to the first 6 cards on row 0 so a tiny/thin item in col 0 never misclassifies the tab.
fn detect_dress_pool(
    bgr: &BgrImage,
    ui: &UiTransform,
    catalog: &ScanCatalog,
) -> (Option<DressPoolKind>, f64) {
    let x0 = DRESS_X0 + ui.center_dx;
    let sz = ui.px(DRESS_ICON_SZ);
    let ry = ui.py(DRESS_TOP_Y + DRESS_ICON_DY);

    let mut kind_best = [0.0f64; 3];
    let mut kind_sum = [0.0f64; 3];
    let mut card_count = 0usize;
    let kinds = [
        DressPoolKind::Rare,
        DressPoolKind::Aroma,
        DressPoolKind::Cloak,
    ];

    for col in 0..DRESS_COLS {
        let cx = x0 + col as f64 * DRESS_COL_STEP;
        if cx + DRESS_COL_STEP > ui.design_w + 10.0 {
            break;
        }
        let (has_card, _) = has_dress_card(bgr, ui, cx, DRESS_TOP_Y);
        if !has_card {
            if col == 0 {
                return (None, 0.0);
            }
            break;
        }
        card_count += 1;
        let rx = ui.px(cx + DRESS_ICON_DX);
        let cap = downsample_bgr_to_rgb(bgr, rx, ry, sz, sz, catalog.icon_sz, catalog.icon_sz);
        for (idx, kind) in kinds.iter().enumerate() {
            if let Some(m) =
                match_items(&cap, kind.items(catalog), catalog, SKETCH_ICON_BOUNDS, 0.0)
                && m.margin >= 0.05
            {
                kind_best[idx] = kind_best[idx].max(m.score);
                kind_sum[idx] += m.score.max(0.0);
            }
        }
    }

    if card_count == 0 {
        return (None, 0.0);
    }

    let mut best_idx = 0usize;
    for i in 1..3 {
        if kind_sum[i] > kind_sum[best_idx] {
            best_idx = i;
        }
    }
    let best_score = kind_best[best_idx];
    if best_score >= 0.62 {
        (Some(kinds[best_idx]), best_score)
    } else {
        (None, best_score)
    }
}

/// Check all 5 outfit cards in row 0 (covers both unlocked and locked card styles).
/// Only Ability (`classification == 2`) and Stylish (`classification == 3`) outfits appear in the suit grid.
fn find_suit_list_slot(
    bgr: &BgrImage,
    ui: &UiTransform,
    catalog: &ScanCatalog,
) -> (Option<usize>, f64) {
    let mut best_col: Option<usize> = None;
    let mut best_score = 0.0f64;
    for col in 0..SUIT_LIST_COLS {
        let dx = SUIT_LIST_X0 + col as f64 * SUIT_LIST_COL_STEP + ui.center_dx;
        if dx + SUIT_LIST_W > ui.design_w + 10.0 {
            break;
        }
        if let Some(m) = match_suit_portrait(
            bgr,
            ui.px(dx),
            ui.py(SUIT_LIST_Y),
            ui.px(SUIT_LIST_W),
            ui.py(SUIT_LIST_H),
            catalog,
            17,
        ) {
            let cls = catalog.suits[m.suit_index].classification;
            if (cls == 2 || cls == 3) && m.margin >= 0.06 && m.score > best_score {
                best_score = m.score;
                best_col = Some(col);
            }
        }
    }
    if best_score >= 0.58 {
        (best_col, best_score)
    } else {
        (None, best_score)
    }
}

/// Verify whether an outfit grid card is already fully completed.
/// Requires both the dark-brown completion banner and the top-right gold checkmark stamp,
/// preventing false positives on locked or partially unlocked outfits.
fn is_suit_card_done(bgr: &BgrImage, ui: &UiTransform, card_x: f64, card_y: f64) -> bool {
    let (bar_l, _, _) = region_luma_stats(bgr, ui, card_x + 35.0, card_y + 360.0, 65.0, 22.0);
    let (bar_r, _, _) = region_luma_stats(bgr, ui, card_x + 200.0, card_y + 360.0, 65.0, 22.0);
    if bar_l > 185.0 || bar_r > 175.0 {
        return false;
    }

    let sw = bgr.width() as i32;
    let sh = bgr.height() as i32;
    let x0 = (ui.px(card_x + 222.0).floor() as i32).clamp(0, sw);
    let y0 = (ui.py(card_y + 28.0).floor() as i32).clamp(0, sh);
    let x1 = (ui.px(card_x + 278.0).ceil() as i32).clamp(0, sw);
    let y1 = (ui.py(card_y + 84.0).ceil() as i32).clamp(0, sh);
    if x1 <= x0 || y1 <= y0 {
        return false;
    }

    let data = bgr.as_bytes();
    let stride = bgr.width();
    let mut sum = 0.0;
    let mut sq = 0.0;
    let mut min_l = 255.0f64;
    let mut gold = 0usize;
    let mut count = 0usize;
    for y in y0..y1 {
        let row = y as usize * stride;
        for x in x0..x1 {
            let o = (row + x as usize) * 3;
            let b = data[o] as i32;
            let g = data[o + 1] as i32;
            let r = data[o + 2] as i32;
            let l = 0.299 * r as f64 + 0.587 * g as f64 + 0.114 * b as f64;
            sum += l;
            sq += l * l;
            if l < min_l {
                min_l = l;
            }
            if r - b >= 35 && l < 175.0 {
                gold += 1;
            }
            count += 1;
        }
    }
    if count == 0 {
        return false;
    }
    let n = count as f64;
    let mean = sum / n;
    let std = (sq / n - mean * mean).max(0.0).sqrt();
    let gold_frac = gold as f64 / n;
    mean <= 190.0 && min_l <= 135.0 && std >= 22.0 && gold_frac >= 0.42
}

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

/// Inspect the component sketches of the currently displayed outfit on the crafting detail view
/// (first viewport plus an optional horizontal wheel scroll when more pieces exist than fit on screen).
#[allow(clippy::too_many_arguments)]
fn inspect_suit_components(
    ctx: &mut WorkerContext,
    ui: &UiTransform,
    catalog: &ScanCatalog,
    frame: &Frame,
    suit: &SuitEntry,
    vis_slots: usize,
    tail_x0: f64,
    park_pt: POINT,
) -> Result<(Vec<u32>, Option<usize>), Error> {
    let target = ctx.session.resources.target;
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
        && let Some(fresh) = capture_fresh_frame(ctx, 150)?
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
            ctx.session.trace.issue(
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
        ctx.session.trace.issue(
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

    let mut suit_owned: Vec<u32> = Vec::new();
    if frame1_first_q.is_none() && comp_count <= vis_slots {
        suit_owned.extend(suit.comps.iter().map(|c| c.obfs_id));
    } else if frame1_first_q.is_none() && comp_count > vis_slots {
        // Scroll the horizontal component strip to its right boundary so the last `vis_slots`
        // items align flush to `list_right`, scaling notches by extra items and nudging until
        // the strip stops moving.
        let scroll_pt = ui.point(COMP_SCROLL_X, COMP_SCROLL_Y);
        let strip_rect = [
            COMP_LIST_X0,
            COMP_LIST_Y + 40.0,
            (ui.design_w - COMP_LIST_RIGHT_MARGIN - COMP_LIST_X0).max(200.0),
            200.0,
        ];
        let initial_notches = (((comp_count - vis_slots) as i32) * 20 + 24).clamp(32, 160);
        window::scroll_with_hover(
            &ctx.control,
            &target,
            scroll_pt,
            initial_notches,
            Some(park_pt),
        )?;
        thread::sleep(Duration::from_millis(280));
        let mut frame2 = settled_frame_after(ctx, capture::source_time(), 1.2, false)?;
        let mut strip_diff = region_diff_fraction(&frame.bgr, &frame2.bgr, ui, strip_rect, 18);
        if strip_diff < 0.01 {
            thread::sleep(Duration::from_millis(260));
            window::scroll_with_hover(
                &ctx.control,
                &target,
                scroll_pt,
                initial_notches,
                Some(park_pt),
            )?;
            thread::sleep(Duration::from_millis(280));
            frame2 = settled_frame_after(ctx, capture::source_time(), 1.2, false)?;
            strip_diff = region_diff_fraction(&frame.bgr, &frame2.bgr, ui, strip_rect, 18);
        }

        if strip_diff < 0.01 {
            ctx.session.trace.issue(
                format!(
                    "suit_make suit={}: suit_make_comp_scroll_stalled (diff={strip_diff:.4})",
                    suit.obfs_id
                ),
                Some(&frame2.bgr),
                Some(&format!("anomaly_suit_make_comp_scroll_{}", suit.obfs_id)),
            );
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
            let score_vecs: Vec<Vec<f64>> = frame1_icons
                .iter()
                .map(|ic| score_all_items(ic, &comp_items, catalog, SKETCH_ICON_BOUNDS, 0.0))
                .collect();
            for (id, _) in resolve_unique_matches(&score_vecs, &comp_items, COMP_MATCH_THRESHOLD)
                .into_iter()
                .flatten()
            {
                suit_owned.push(id);
            }
            return Ok((suit_owned, frame1_first_q));
        }

        // Confirm the strip has reached the right boundary before inspecting tail slots at `tail_x0`.
        let mut extra_scrolls = 0usize;
        for _ in 0..6 {
            window::scroll_with_hover(&ctx.control, &target, scroll_pt, 40, Some(park_pt))?;
            thread::sleep(Duration::from_millis(220));
            let next = settled_frame_after(ctx, capture::source_time(), 1.0, false)?;
            let more_diff = region_diff_fraction(&frame2.bgr, &next.bgr, ui, strip_rect, 18);
            frame2 = next;
            if more_diff < 0.01 {
                break;
            }
            extra_scrolls += 1;
        }
        if extra_scrolls > 0 {
            ctx.session.trace.log(format!(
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
            // Locked components always sort to the tail, so a non-locked last slot means all parts are owned.
            suit_owned.extend(suit.comps.iter().map(|c| c.obfs_id));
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
                && let Some(fresh2) = capture_fresh_frame(ctx, 150)?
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
                    ctx.session.trace.issue(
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
                ctx.session.trace.issue(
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
            for (id, _) in resolve_unique_matches(&score_vecs, &comp_items, COMP_MATCH_THRESHOLD)
                .into_iter()
                .flatten()
            {
                suit_owned.push(id);
            }
        }
    } else {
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
        let score_vecs: Vec<Vec<f64>> = frame1_icons
            .iter()
            .map(|ic| score_all_items(ic, &comp_items, catalog, SKETCH_ICON_BOUNDS, 0.0))
            .collect();
        for (id, _) in resolve_unique_matches(&score_vecs, &comp_items, COMP_MATCH_THRESHOLD)
            .into_iter()
            .flatten()
        {
            suit_owned.push(id);
        }
    }

    Ok((suit_owned, frame1_first_q))
}

fn open_suit_detail_panel(
    ctx: &mut WorkerContext,
    ui: &UiTransform,
    catalog: &ScanCatalog,
    click_dx: f64,
    click_dy: f64,
) -> Result<Option<Frame>, Error> {
    let target = ctx.session.resources.target;
    let park_pt = ui.point(PARK_X, PARK_Y);
    for jitter_y in [0.0, -10.0, 10.0] {
        let pt = ui.point(click_dx, click_dy + jitter_y);
        if !window::is_point_accessible(&target, pt) {
            continue;
        }
        let after_click = capture::source_time();
        window::click_and_park(&ctx.control, &target, pt, Some(park_pt))?;
        // Component strip ignores pointer and wheel input for `visible_slots * 50ms + 400ms` (~0.70s) after opening.
        thread::sleep(Duration::from_millis(720));
        let make_frame = settled_frame_after(ctx, after_click, 2.5, true)?;
        if is_suit_detail_panel(&make_frame.bgr, ui, catalog) {
            return Ok(Some(make_frame));
        }
        ctx.session.trace.log(format!(
            "suit_make open retry: click=({:.1},{:.1}) did not enter detail view",
            click_dx,
            click_dy + jitter_y
        ));
    }
    Ok(None)
}

fn exit_suit_detail_panel(
    ctx: &mut WorkerContext,
    ui: &UiTransform,
    catalog: &ScanCatalog,
) -> Result<Option<Frame>, Error> {
    let target = ctx.session.resources.target;
    let park_pt = ui.point(PARK_X, PARK_Y);
    for attempt in 0..3 {
        let after_exit = capture::source_time();
        if attempt == 0 {
            window::press_key(&ctx.control, &target, VK_ESCAPE.0)?;
        } else {
            window::click_and_park(
                &ctx.control,
                &target,
                ui.point(BACK_BTN_X, BACK_BTN_Y),
                Some(park_pt),
            )?;
        }
        thread::sleep(Duration::from_millis(380));
        let back = settled_frame_after(ctx, after_exit, 2.5, true)?;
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
fn scan_suit_detail_panel(
    ctx: &mut WorkerContext,
    ui: &UiTransform,
    catalog: &ScanCatalog,
    initial_frame: Frame,
    owned_sketches: &mut BTreeSet<u32>,
    done_ids: &HashSet<u32>,
    pending_ids: &HashSet<u32>,
    unresolved_cards: usize,
    expected_suits: usize,
) -> Result<(Option<Frame>, usize), Error> {
    let target = ctx.session.resources.target;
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

    // Park the cursor out of the way so opening the detail view does not trigger hover tooltips.
    park_pointer(ctx, ui);

    for _ in 0..max_suits {
        window::check(&ctx.control, &target, true)?;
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
            ctx.session.trace.log(format!(
                "suit_make stop: portrait score={:.3} < 0.30",
                sm.score
            ));
            break;
        }
        let suit = &catalog.suits[sm.suit_index];
        if !visited_suits.insert(suit.obfs_id) {
            break;
        }

        ctx.session.progress.category = suit_tab_key(suit.classification).to_string();
        ctx.session.progress.stage = Stage::Collecting;
        publish_progress(ctx);

        if !done_ids.contains(&suit.obfs_id) {
            if !remaining.remove(&suit.obfs_id) {
                extra_inspected += 1;
            }
            let (suit_owned, frame1_first_q) = inspect_suit_components(
                ctx, ui, catalog, &frame, suit, vis_slots, tail_x0, park_pt,
            )?;
            let owned_count = suit_owned.len();
            inspected_count += 1;
            ctx.session.trace.log(format!(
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
            ctx.session.progress.accepted_count = owned_sketches.len() as i32;
            publish_progress(ctx);
        } else {
            ctx.session.trace.log(format!(
                "suit_make skip_done suit={} cls={} score={:.3}",
                suit.obfs_id, suit.classification, sm.score
            ));
        }

        if remaining.is_empty() && extra_inspected >= unresolved_cards {
            break;
        }

        // The next-outfit arrow wraps around the list and is hidden only when a tab has <= 1 outfit.
        let max_attempts = if expected_suits <= 1 && visited_suits.len() == 1 {
            1
        } else {
            3
        };
        let mut advanced: Option<Frame> = None;
        for attempt in 0..max_attempts {
            let y_jitter = [0.0, -8.0, 8.0][attempt];
            let right_pt = ui.point(RIGHT_SUIT_BTN_X, RIGHT_SUIT_BTN_Y + ui.center_dy + y_jitter);
            if !window::is_point_accessible(&target, right_pt) {
                ctx.session.trace.issue(
                    format!(
                        "suit_make: right_btn_obscured pt=({},{}) target={}x{}",
                        right_pt.x, right_pt.y, target.width, target.height
                    ),
                    Some(&frame.bgr),
                    Some("anomaly_suit_make_right_obscured"),
                );
                break;
            }
            window::click_and_park(&ctx.control, &target, right_pt, Some(park_pt))?;
            // Component icons fade in and ignore input for ~0.70s after switching outfits.
            // On tall vertical frames, outfit transitions (especially done->done) alter < 3% of the
            // full window, so read a fresh settled frame directly and check the portrait ID instead
            // of waiting on the full-frame GPU change threshold.
            thread::sleep(Duration::from_millis(720));
            let mut next = settled_frame_after(ctx, capture::source_time(), 1.2, false)?;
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
                && let Some(fresh) = capture_fresh_frame(ctx, 280)?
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
            ctx.session.trace.log(format!(
                "suit_make right_btn attempt={attempt} unchanged on suit={} (next_id={next_id:?})",
                suit.obfs_id
            ));
        }

        match advanced {
            Some(next) => frame = next,
            None => {
                if max_attempts > 1 {
                    ctx.session.trace.issue(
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
        ctx.session.trace.issue(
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
    first_accessible_card: Option<(f64, f64)>,
    tab_cls: Option<u8>,
    has_grid_hole: bool,
    has_non_final_partial: bool,
    unresolved_cards: usize,
}

#[allow(clippy::too_many_arguments)]
fn inspect_suit_list_page(
    bgr: &BgrImage,
    ui: &UiTransform,
    catalog: &ScanCatalog,
    target: &window::Target,
    x0: f64,
    row_ys: &[f64],
    top_unmasked: f64,
    readable_bottom: f64,
) -> SuitPageInspection {
    let mut rows = Vec::with_capacity(row_ys.len());
    let mut hover_pts = Vec::new();
    let mut first_accessible_card: Option<(f64, f64)> = None;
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
            if first_accessible_card.is_none()
                && window::is_point_accessible(target, ui.point(click_dx, click_dy))
            {
                first_accessible_card = Some((click_dx, click_dy));
            }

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
        first_accessible_card,
        tab_cls,
        has_grid_hole,
        has_non_final_partial,
        unresolved_cards,
    }
}

fn align_suit_start_row(
    page_rows: &[ScannedSuitRow],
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

    if best_matches >= 3 {
        (best_start, best_matches)
    } else {
        (estimated_start, best_matches)
    }
}

fn pick_suit_scroll_point(
    ctx: &WorkerContext,
    ui: &UiTransform,
    view_bottom: f64,
    card_pts: &[(f64, f64)],
    attempt: usize,
) -> Result<POINT, Error> {
    let target = ctx.session.resources.target;
    if !card_pts.is_empty() {
        for offset in 0..card_pts.len() {
            let (dx, dy) = card_pts[(attempt + offset) % card_pts.len()];
            let pt = ui.point(dx, dy);
            if window::is_point_accessible(&target, pt) {
                return Ok(pt);
            }
        }
    }
    let x0 = SUIT_CARD_X0 + ui.center_dx;
    let fallback_bounds = [
        ui.px(x0 + 40.0).round() as i32,
        ui.py(150.0).round() as i32,
        ui.px(x0 + 3.5 * SUIT_LIST_COL_STEP)
            .round()
            .min((target.width - 4) as f64) as i32,
        ui.py(view_bottom - 40.0)
            .round()
            .min((target.height - 4) as f64) as i32,
    ];
    window::scroll_point(&target, &fallback_bounds)
}

/// Hybrid scanner for outfit grid tabs (Ability & Stylish):
/// 1. Scrolls the outfit grid to record every visible outfit card.
/// 2. Marks clearly completed cards (dark completion banner + gold checkmark) as fully owned immediately.
/// 3. Opens the detail view only for pending or unresolved outfits, exiting as soon as all are verified.
fn scan_suit_list_tab(
    ctx: &mut WorkerContext,
    ui: &UiTransform,
    catalog: &ScanCatalog,
    initial_frame: Frame,
    owned_sketches: &mut BTreeSet<u32>,
) -> Result<Frame, Error> {
    let target = ctx.session.resources.target;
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
    let mut page_first_accessible_card: Option<(f64, f64)> = None;
    let mut page_hover_pts: Vec<(f64, f64)> = Vec::new();
    let mut unresolved_cards = 0usize;
    let mut exit_reason = "scroll_limit";

    for scroll_idx in 0..=MAX_SUIT_SCROLLS {
        window::check(&ctx.control, &target, true)?;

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

        let mut row_ys = Vec::new();
        let mut y = phase;
        while y < 40.0 {
            y += SUIT_LIST_ROW_STEP;
        }
        while y - SUIT_LIST_ROW_STEP >= 40.0 {
            y -= SUIT_LIST_ROW_STEP;
        }
        while y + 390.0 <= readable_bottom {
            row_ys.push(y);
            y += SUIT_LIST_ROW_STEP;
        }
        if row_ys.is_empty() {
            exit_reason = "no_readable_rows";
            break;
        }

        let mut suit_page = inspect_suit_list_page(
            &prev_frame.bgr,
            ui,
            catalog,
            &target,
            x0,
            &row_ys,
            top_unmasked,
            readable_bottom,
        );
        if suit_page.has_grid_hole
            || suit_page.has_non_final_partial
            || suit_page.unresolved_cards > 0
        {
            // Retry up to 2 frames on grid shape anomalies, or 1 frame on unresolved cards (mid-fade).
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
                let Some(extra_frame) = capture_fresh_frame(ctx, delay_ms)? else {
                    break;
                };
                let extra = inspect_suit_list_page(
                    &extra_frame.bgr,
                    ui,
                    catalog,
                    &target,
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
                ctx.session.trace.log(format!(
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
        page_first_accessible_card = suit_page.first_accessible_card;
        let page_rows = suit_page.rows;

        let tab_key = suit_tab_key(tab_cls.unwrap_or(3));
        ctx.session.progress.category = tab_key.to_string();
        ctx.session.progress.stage = Stage::Collecting;

        let estimated_start = if scroll_idx == 0 { 0 } else { prev_start_row };
        let current_start_row = if scroll_idx == 0 {
            0
        } else {
            let (snapped, matches) =
                align_suit_start_row(&page_rows, &row_top1_ids, estimated_start);
            if snapped != estimated_start {
                ctx.session.trace.log(format!(
                    "  {tab_key} p={scroll_idx} overlap_snap: est_start={estimated_start} -> snapped={snapped} (matches={matches})"
                ));
            }
            snapped
        };
        if current_start_row > accepted_rows {
            ctx.session.trace.issue(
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
                ctx.session.trace.issue(
                    format!(
                        "{tab_key} p={scroll_idx} row={global_row}(y={ry:.1}): grid_hole empty_at={:?} present_after={:?}",
                        row.first_empty, row.hole_cols
                    ),
                    Some(&prev_frame.bgr),
                    Some(&format!("anomaly_{tab_key}_hole_p{scroll_idx}")),
                );
            }
            if saw_partial_or_empty && row.present_count > 0 {
                ctx.session.trace.issue(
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
                        ctx.session.trace.log(format!(
                            "  {tab_key} r{global_row}c{col} suit={obfs_id} score={score:.3} margin={margin:.3} done={done}"
                        ));
                    } else {
                        unresolved_cards += 1;
                        pending_clicks.push((scroll_idx, cx + 150.0, ry + 185.0));
                        ctx.session.trace.log(format!(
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

        ctx.session.progress.category_count = seen_suits.len() as i32;
        ctx.session.progress.accepted_count = owned_sketches.len() as i32;
        publish_progress(ctx);

        ctx.session.trace.log(format!(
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
        let (strip_y_design, strip_h_design) = if full_row_ys.len() >= 3 {
            let prev_row_y = full_row_ys[full_row_ys.len() - 2];
            let last_row_y = full_row_ys[full_row_ys.len() - 1];
            (
                prev_row_y + 60.0,
                (last_row_y + 340.0 - (prev_row_y + 60.0)).max(220.0),
            )
        } else {
            let anchor_y = full_row_ys
                .last()
                .copied()
                .unwrap_or_else(|| *row_ys.last().unwrap());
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

        let strip_x = ui.px(x0 + 30.0).round() as i32;
        let strip_y = ui.py(strip_y_design).round() as i32;
        let strip_w = ui
            .px(SUIT_LIST_COLS as f64 * SUIT_LIST_COL_STEP - 60.0)
            .round() as i32;
        let strip_h = ui.py(strip_h_design).round() as i32;
        let min_y = ui.py(SUIT_CARD_Y0).round() as i32;

        let mut moved: Option<(Frame, f64, f64, f64, i32)> = None;
        for attempt in 0..3 {
            if attempt > 0 {
                thread::sleep(Duration::from_millis(240));
            }
            let scroll_pt = pick_suit_scroll_point(ctx, ui, view_bottom, &page_hover_pts, attempt)?;
            window::scroll_with_hover(&ctx.control, &target, scroll_pt, notches, Some(park_pt))?;
            let after_wheel = capture::source_time();
            thread::sleep(Duration::from_millis(140));
            let Some(mut cand) = wait_frame(ctx, after_wheel, 1.2, false)? else {
                ctx.session.trace.log(format!(
                    "  {tab_key} p={scroll_idx} scroll attempt={attempt} pt=({},{}) notches={notches}: wait_frame timeout",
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
                    suit_row_step_px,
                );
                if shift.disp_px <= 3.0 || shift.score < 0.58 || shift.margin < 0.04 {
                    let anchor_y = full_row_ys
                        .last()
                        .copied()
                        .unwrap_or_else(|| *row_ys.last().unwrap());
                    let fb_y = ui.py(anchor_y + 60.0).round() as i32;
                    let fb_h = ui.py(260.0).round() as i32;
                    let fb = measure_vertical_shift(
                        &prev_frame.bgr,
                        cand_bgr,
                        strip_x,
                        fb_y,
                        strip_w,
                        fb_h,
                        0,
                        suit_row_step_px,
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
                "  {tab_key} p={scroll_idx} scroll attempt={attempt} pt=({},{}) notches={notches}: weak shift disp={:.2}px score={:.3} margin={:.3}",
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
            let grid_diff =
                region_diff_fraction(&prev_frame.bgr, check_bgr, ui, suit_grid_rect, 20);
            if !check_sb.present
                || check_sb.at_bottom
                || (check_sb.track_below_thumb <= 1 && grid_diff < 0.008)
            {
                if readable_bottom < view_bottom && !bottom_rescanned {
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
                        "{tab_key} p={scroll_idx}: scrollbar_not_at_bottom_stalled (track={}, below_thumb={}, last_thumb={:.0}, sb_bot={sb_bot:.0})",
                        check_sb.track_samples, check_sb.track_below_thumb, check_sb.last_thumb_y
                    ),
                    Some(check_bgr),
                    Some(&format!("anomaly_{tab_key}_stalled")),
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
            if pixels_per_notch <= 0.0 {
                pixels_per_notch = sample_ppn;
            } else {
                pixels_per_notch = pixels_per_notch * 0.7 + sample_ppn * 0.3;
            }
        }

        let disp_design = disp_px / ui.scale;
        let mut next_phase = phase - disp_design;
        let mut lock_rows = Vec::new();
        let mut ly = next_phase;
        while ly < top_mask_end {
            ly += SUIT_LIST_ROW_STEP;
        }
        let lock_bot = if next_sb.present && !next_sb.at_bottom {
            bot_mask_start
        } else {
            view_bottom
        };
        while ly + 395.0 <= lock_bot {
            lock_rows.push(ly);
            ly += SUIT_LIST_ROW_STEP;
        }
        let phase_corr = refine_grid_phase(
            &next_frame.bgr,
            ui,
            GridPhaseKind::SuitList,
            x0,
            SUIT_LIST_COLS,
            SUIT_LIST_COL_STEP,
            &lock_rows,
        );
        next_phase += phase_corr;

        let mut next_first_y = next_phase;
        while next_first_y < 40.0 {
            next_first_y += SUIT_LIST_ROW_STEP;
        }
        while next_first_y - SUIT_LIST_ROW_STEP >= 40.0 {
            next_first_y -= SUIT_LIST_ROW_STEP;
        }
        let advance = ((next_first_y - prev_first_y + disp_design) / SUIT_LIST_ROW_STEP)
            .round()
            .max(0.0) as usize;

        ctx.session.trace.log(format!(
            "  {tab_key} p={scroll_idx} scrolled notches={used_notches} disp={disp_px:.2}px({disp_design:.1}d) score={shift_score:.3} m={shift_margin:.3} corr={phase_corr:+.2}d adv={advance} ppn={pixels_per_notch:.2}"
        ));

        scrolled_pages += 1;
        prev_first_y = next_first_y;
        prev_start_row = current_start_row + advance;
        phase = next_phase;
        prev_frame = next_frame;
    }

    let tab_key = suit_tab_key(tab_cls.unwrap_or(3));
    let mut make_inspected = 0usize;

    if !pending_ids.is_empty() || unresolved_cards > 0 {
        // Pick an on-monitor outfit card to open the detail view. Incomplete outfits appear at the top
        // of the list, so scroll back until `at_top` (up to 3 attempts) if page 0 holds a pending outfit;
        // falling back to any on-monitor card is also safe because the detail view wraps around.
        let mut entry_click: Option<(f64, f64)> = pending_clicks
            .iter()
            .find(|(pg, dx, dy)| {
                *pg == scrolled_pages && window::is_point_accessible(&target, ui.point(*dx, *dy))
            })
            .map(|(_, dx, dy)| (*dx, *dy));

        if entry_click.is_none()
            && scrolled_pages > 0
            && let Some(&(0, dx, dy)) = pending_clicks.first()
            && window::is_point_accessible(&target, ui.point(dx, dy))
            && let Ok(scroll_pt) = pick_suit_scroll_point(ctx, ui, view_bottom, &page_hover_pts, 0)
        {
            for _ in 0..3 {
                if window::position_pointer(&ctx.control, &target, scroll_pt).is_err() {
                    break;
                }
                thread::sleep(Duration::from_millis(60));
                let _ = window::wheel(&ctx.control, &target, -45);
                thread::sleep(Duration::from_millis(50));
                let _ = window::position_pointer(&ctx.control, &target, park_pt);
                let after_up = capture::source_time();
                thread::sleep(Duration::from_millis(180));
                if let Ok(Some(top_frame)) = wait_frame(ctx, after_up, 1.2, false) {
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
            .or(page_first_accessible_card)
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
            ctx.session.trace.issue(
                format!(
                    "{tab_key}: suit_list click ({click_dx:.0},{click_dy:.0}) did not open detail view (pending={})",
                    pending_ids.len()
                ),
                Some(&prev_frame.bgr),
                Some(&format!("anomaly_{tab_key}_make_open")),
            );
        }
    }

    ctx.session.trace.log(format!(
        "{tab_key} DONE exit={exit_reason} pages={} suits_seen={} done_fast={} pending={} make_inspected={make_inspected} unresolved={unresolved_cards}",
        scrolled_pages + 1,
        seen_suits.len(),
        done_ids.len(),
        pending_ids.len(),
    ));
    Ok(prev_frame)
}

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

fn summarize_dress_scores(scores: &[f64], pool: &[CatalogItem]) -> (f64, f64, u32) {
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
    let top1_id = pool.get(best_idx).map(|it| it.obfs_id).unwrap_or(0);
    (best_score, margin, top1_id)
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
            let (best_score, margin, top1_id) = summarize_dress_scores(&scores, pool);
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
                let (best_score, margin, top1_id) = summarize_dress_scores(&b_card.scores, pool);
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

fn align_dress_start_row(
    page_rows: &[ScannedDressRow],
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

fn pick_dress_scroll_point(
    ctx: &WorkerContext,
    ui: &UiTransform,
    x0: f64,
    tile_bottom: f64,
    card_pts: &[(f64, f64)],
    attempt: usize,
) -> Result<POINT, Error> {
    let target = ctx.session.resources.target;
    if !card_pts.is_empty() {
        for offset in 0..card_pts.len() {
            let (dx, dy) = card_pts[(attempt + offset) % card_pts.len()];
            let pt = ui.point(dx, dy);
            if window::is_point_accessible(&target, pt) {
                return Ok(pt);
            }
        }
    }
    let fallback_bounds = [
        ui.px(x0 + 40.0).round() as i32,
        ui.py(150.0).round() as i32,
        ui.px(x0 + 3.5 * DRESS_COL_STEP)
            .round()
            .min((target.width - 4) as f64) as i32,
        ui.py(tile_bottom - 40.0)
            .round()
            .min((target.height - 4) as f64) as i32,
    ];
    window::scroll_point(&target, &fallback_bounds)
}

/// Scroll and read all owned single-item sketches (Rare Pieces, Whim Fragrance, Momo's Cloaks).
fn scan_item_grid(
    ctx: &mut WorkerContext,
    ui: &UiTransform,
    catalog: &ScanCatalog,
    initial_frame: Frame,
    pool_kind: DressPoolKind,
    owned_sketches: &mut BTreeSet<u32>,
) -> Result<Frame, Error> {
    let target = ctx.session.resources.target;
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
    let dress_row_step_px = ui.py(DRESS_ROW_STEP).round().max(32.0) as i32;

    ctx.session.progress.category = key.to_string();
    ctx.session.progress.stage = Stage::Collecting;
    ctx.session.progress.category_count = 0;
    publish_progress(ctx);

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
        window::check(&ctx.control, &target, true)?;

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

        let mut row_ys = Vec::new();
        let mut y = phase;
        while y < 85.0 {
            y += DRESS_ROW_STEP;
        }
        while y - DRESS_ROW_STEP >= 85.0 {
            y -= DRESS_ROW_STEP;
        }
        while y + 360.0 <= readable_bottom {
            row_ys.push(y);
            y += DRESS_ROW_STEP;
        }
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
                let Some(extra_frame) = capture_fresh_frame(ctx, delay_ms)? else {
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
                ctx.session.trace.log(format!(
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
                align_dress_start_row(&page_rows, &row_top1_ids, estimated_start);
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
                            summarize_dress_scores(&existing.scores, pool);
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
                        ctx.session.trace.log(format!(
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
                "r{global_row}@{ry:.0}:{}/{DRESS_COLS}{}",
                row.present_count,
                if weak_count > 0 {
                    format!("(weak={weak_count})")
                } else {
                    String::new()
                }
            ));
        }

        ctx.session.progress.category_count = observed.len() as i32;
        ctx.session.progress.accepted_count = (owned_sketches.len() + observed.len()) as i32;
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

        let safe_strip_top_y = (top_mask_end + 12.0).max(170.0);
        let (strip_y_design, strip_h_design) = if full_row_ys.len() >= 3 {
            let prev_row_y = full_row_ys[full_row_ys.len() - 2];
            let last_row_y = full_row_ys[full_row_ys.len() - 1];
            (
                prev_row_y + DRESS_ICON_DY,
                (last_row_y + 250.0 - (prev_row_y + DRESS_ICON_DY)).max(DRESS_STRIP_H),
            )
        } else {
            let anchor_y = full_row_ys
                .last()
                .copied()
                .unwrap_or_else(|| *row_ys.last().unwrap());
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

        let strip_x = ui.px(x0 + 40.0).round() as i32;
        let strip_y = ui.py(strip_y_design).round() as i32;
        let strip_w = ui.px(DRESS_COLS as f64 * DRESS_COL_STEP - 80.0).round() as i32;
        let strip_h = ui.py(strip_h_design).round() as i32;
        let min_y = ui.py(DRESS_TOP_Y).round() as i32;

        let mut moved: Option<(Frame, f64, f64, f64, i32)> = None;
        for attempt in 0..3 {
            if attempt > 0 {
                thread::sleep(Duration::from_millis(240));
            }
            let scroll_pt =
                pick_dress_scroll_point(ctx, ui, x0, tile_bottom, &card_hover_pts, attempt)?;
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
                    dress_row_step_px,
                );
                if shift.disp_px <= 3.0 || shift.score < 0.58 || shift.margin < 0.04 {
                    let anchor_y = full_row_ys
                        .last()
                        .copied()
                        .unwrap_or_else(|| *row_ys.last().unwrap());
                    let fb_y = ui.py(anchor_y + DRESS_ICON_DY).round() as i32;
                    let fb_h = ui.py(220.0).round() as i32;
                    let fb = measure_vertical_shift(
                        &prev_frame.bgr,
                        cand_bgr,
                        strip_x,
                        fb_y,
                        strip_w,
                        fb_h,
                        0,
                        dress_row_step_px,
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
            let grid_diff =
                region_diff_fraction(&prev_frame.bgr, check_bgr, ui, dress_grid_rect, 20);
            if !check_sb.present
                || check_sb.at_bottom
                || (check_sb.track_below_thumb <= 1 && grid_diff < 0.008)
            {
                if readable_bottom < tile_bottom && !bottom_rescanned {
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
            if pixels_per_notch <= 0.0 {
                pixels_per_notch = sample_ppn;
            } else {
                pixels_per_notch = pixels_per_notch * 0.7 + sample_ppn * 0.3;
            }
        }

        let disp_design = disp_px / ui.scale;
        let mut next_phase = phase - disp_design;
        let mut lock_rows = Vec::new();
        let mut ly = next_phase;
        while ly < top_mask_end {
            ly += DRESS_ROW_STEP;
        }
        let lock_bot = if next_sb.present && !next_sb.at_bottom {
            bot_mask_start
        } else {
            tile_bottom
        };
        while ly + 310.0 <= lock_bot {
            lock_rows.push(ly);
            ly += DRESS_ROW_STEP;
        }
        let phase_corr = refine_grid_phase(
            &next_frame.bgr,
            ui,
            GridPhaseKind::Dress,
            x0,
            DRESS_COLS,
            DRESS_COL_STEP,
            &lock_rows,
        );
        next_phase += phase_corr;

        let mut next_first_y = next_phase;
        while next_first_y < 85.0 {
            next_first_y += DRESS_ROW_STEP;
        }
        while next_first_y - DRESS_ROW_STEP >= 85.0 {
            next_first_y -= DRESS_ROW_STEP;
        }
        let advance = ((next_first_y - prev_first_y + disp_design) / DRESS_ROW_STEP)
            .round()
            .max(0.0) as usize;

        ctx.session.trace.log(format!(
            "  {key} p={scroll_idx} scrolled notches={used_notches} disp={disp_px:.2}px({disp_design:.1}d) score={shift_score:.3} m={shift_margin:.3} corr={phase_corr:+.2}d adv={advance} ppn={pixels_per_notch:.2}"
        ));

        prev_first_y = next_first_y;
        prev_start_row = current_start_row + advance;
        phase = next_phase;
        prev_frame = next_frame;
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
        "{key} DONE exit={exit_reason} rows={accepted_rows} detected={} resolved={resolved_count} unresolved={} low_conf={} dup_rows={duplicate_rows}",
        observed.len(),
        unresolved.len(),
        low_conf.len(),
    ));

    ctx.session.progress.accepted_count = owned_sketches.len() as i32;
    publish_progress(ctx);
    Ok(prev_frame)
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

    ctx.session.trace.log(format!(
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
    publish_progress(ctx);

    let first = wait_frame(ctx, 0, 8.0, false);
    let initial = runtime::must(&ctrl, first)?.ok_or_else(|| {
        runtime::fail(
            &ctrl,
            crate::core::with_detail(error("error.scan.interrupted"), "sketches initial timeout"),
        )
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
    ctx.session.trace.log(format!(
        "sketches visible tabs={tab_count} initial_sel={:?} slots=[{slot_summary}]",
        selected_tab(&initial.bgr, &ui, tab_count)
    ));
    if tab_count < 4 {
        return Err(runtime::fail(
            &ctrl,
            crate::core::error_with(
                "error.page.not_found",
                vec![crate::core::text_key("mode.sketches")],
            ),
        ));
    }

    // Tab 0 is always Miracle Outfits (skipped along with Legendary Outfits).
    let planned_tabs = tab_count.saturating_sub(1);
    ctx.session.progress.planned_categories = planned_tabs as i32;
    publish_progress(ctx);

    let mut owned_sketches: BTreeSet<u32> = BTreeSet::new();
    let mut current_frame = initial;
    let mut scanned_tabs = 0usize;

    let dress_vis_rows = ((ui.design_h - DRESS_TOP_Y) / DRESS_ROW_STEP)
        .ceil()
        .clamp(2.0, 22.0) as u64;
    let tab_anim_ms = (DRESS_COLS as u64 + dress_vis_rows - 1) * 50 + 260;

    for (step, tab_idx) in (1..tab_count).enumerate() {
        runtime::must(&ctrl, window::check(&ctrl, &target, true))?;
        ctx.session.progress.stage = Stage::SwitchingCategory;
        ctx.session.progress.category_count = 0;
        publish_progress(ctx);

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
                runtime::must(
                    &ctrl,
                    window::click_and_park(&ctrl, &target, tab_pt, Some(park_pt)),
                )?;
                // Item grids stagger entry fade-ins by (cols + vis_rows - 1) * 50ms.
                thread::sleep(Duration::from_millis(tab_anim_ms));
                let settled = settled_frame_after(ctx, after_tab, 2.5, true);
                current_frame = runtime::must(&ctrl, settled)?;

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
                ctx.session.trace.log(format!(
                    "tab {tab_idx} click attempt={attempt} unchanged (sel={sel_after:?} diff={panel_diff:.4})"
                ));
                if attempt == 2 {
                    ctx.session.trace.issue(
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
            ctx.session.progress.completed_categories = (step + 1) as i32;
            publish_progress(ctx);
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
            ctx.session.trace.log(format!(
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
            current_frame = runtime::must(&ctrl, res)?;
        } else if let Some(slot_col) = suit_slot {
            scanned_tabs += 1;
            ctx.session.trace.log(format!(
                "=== tab {tab_idx}/{tab_count}: suit_list slot={slot_col} (sel={sel_now:?} score={suit_score:.3}) ==="
            ));
            let res = scan_suit_list_tab(
                ctx,
                &ui,
                &catalog,
                current_frame.clone(),
                &mut owned_sketches,
            );
            current_frame = runtime::must(&ctrl, res)?;
        } else {
            ctx.session.trace.log(format!(
                "=== tab {tab_idx}/{tab_count}: skipped (legendary/locked, sel={sel_now:?} dress={dress_score:.3} suit={suit_score:.3}) ==="
            ));
        }

        ctx.session.progress.completed_categories = (step + 1) as i32;
        publish_progress(ctx);
    }

    if scanned_tabs == 0 || owned_sketches.is_empty() {
        ctx.session.trace.issue(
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

    ctx.session.trace.log(format!(
        "sketches finished: tabs={tab_count} scanned_tabs={scanned_tabs} owned={} sanity_issues={}",
        owned_sketches.len(),
        ctx.session.trace.sanity_issues.len()
    ));

    ctx.session.summaries = summaries;
    ctx.session.export = ExportData::Sketches(owned_sketches.into_iter().collect());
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

    /// Draw synthetic text strokes in a tab slot (`x = 76..196` in design coords).
    fn paint_tab_label(buf: &mut [u8], width: usize, ui: &UiTransform, k: usize, selected: bool) {
        let cy = TAB_FIRST_Y + k as f64 * TAB_STEP_Y;
        let bg = if selected {
            [175, 195, 205]
        } else {
            [128, 132, 138]
        };
        let fg = if selected {
            [52, 58, 64]
        } else {
            [244, 246, 248]
        };

        let rx0 = ui.px(40.0).round() as usize;
        let rx1 = ui.px(240.0).round() as usize;
        let ry0 = ui.py(cy - 25.0).round() as usize;
        let ry1 = ui.py(cy + 25.0).round() as usize;
        paint_rect(buf, width, rx0, ry0, rx1, ry1, bg);

        for glyph in 0..4 {
            let gx = 78.0 + glyph as f64 * 28.0;
            for bar in [0.0, 8.0, 16.0] {
                let sx0 = ui.px(gx + bar).round() as usize;
                let sx1 = ui.px(gx + bar + 4.0).round().max((sx0 + 1) as f64) as usize;
                let sy0 = ui.py(cy - 14.0).round() as usize;
                let sy1 = ui.py(cy + 14.0).round() as usize;
                paint_rect(buf, width, sx0, sy0, sx1, sy1, fg);
            }
        }
    }

    #[test]
    fn count_visible_tabs_ignores_smooth_backdrop_below_five_tabs() {
        let (w, h) = (960usize, 2720usize);
        let ui = UiTransform::new(w as i32, h as i32);
        let mut buf = vec![130u8; w * h * 3];

        // Smooth translucent gradient below tab 4 with high variance but low horizontal stroke gradient.
        let empty_cy = TAB_FIRST_Y + 5.0 * TAB_STEP_Y;
        let y0 = ui.py(empty_cy - 30.0).round() as usize;
        let y1 = ui.py(empty_cy + 30.0).round() as usize;
        for y in y0..y1 {
            let t = (y - y0) as f64 / (y1 - y0).max(1) as f64;
            let v = (105.0 + 48.0 * t).round() as u8;
            for x in 0..ui.px(260.0).round() as usize {
                let o = (y * w + x) * 3;
                buf[o..o + 3].copy_from_slice(&[v, v, v]);
            }
        }

        for k in 0..5 {
            paint_tab_label(&mut buf, w, &ui, k, k == 0);
        }

        let bgr = BgrImage::from_raw(w, h, buf);
        let (_, empty_std, empty_hgrad) = tab_slot_stats(&bgr, &ui, empty_cy);
        assert!(empty_std > 10.0, "expected noisy backdrop std={empty_std}");
        assert!(
            empty_hgrad < 1.0,
            "expected smooth backdrop hgrad={empty_hgrad}"
        );
        assert_eq!(count_visible_tabs(&bgr, &ui), 5);
        assert_eq!(selected_tab(&bgr, &ui, 5), Some(0));
    }

    #[test]
    fn count_visible_tabs_detects_full_seven_tabs() {
        let (w, h) = (1920usize, 1080usize);
        let ui = UiTransform::new(w as i32, h as i32);
        let mut buf = vec![130u8; w * h * 3];

        for k in 0..7 {
            paint_tab_label(&mut buf, w, &ui, k, k == 4);
        }

        let bgr = BgrImage::from_raw(w, h, buf);
        assert_eq!(count_visible_tabs(&bgr, &ui), 7);
        assert_eq!(selected_tab(&bgr, &ui, 7), Some(4));
    }
}
