use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::POINT;

use crate::core::Error;
use crate::features::scan::capture::{self, Frame};
use crate::features::scan::context::ScanContext;
use crate::features::scan::diagnostics::DiagnosticTrace;
use crate::features::scan::shared::UiTransform;
use crate::features::scan::shared::visual::{
    ScrollbarState, detect_scrollbar, measure_vertical_shift, region_diff_fraction,
};
use crate::features::window::{self, Target};
use crate::vision::BgrImage;

/// Compute the first row Y coordinate >= `min_top` congruent to `phase (mod row_step)`.
pub fn first_row_y(phase: f64, min_top: f64, row_step: f64) -> f64 {
    let mut y = phase;
    while y < min_top {
        y += row_step;
    }
    while y - row_step >= min_top {
        y -= row_step;
    }
    y
}

/// Enumerate all visible row top Y coordinates whose `y + card_height <= readable_bottom`.
pub fn visible_row_ys(
    phase: f64,
    min_top: f64,
    row_step: f64,
    card_height: f64,
    readable_bottom: f64,
) -> Vec<f64> {
    let mut ys = Vec::new();
    let mut y = first_row_y(phase, min_top, row_step);
    while y + card_height <= readable_bottom {
        ys.push(y);
        y += row_step;
    }
    ys
}

/// Snap integer `current_start_row` on a newly scrolled page against previously accepted rows
/// by matching top-1 IDs across overlapping rows, preventing periodic `±k * row_step` mismatches.
pub fn align_start_row<R>(
    page_rows: &[R],
    accepted_rows_ids: &[Vec<Option<u32>>],
    estimated_start: usize,
    min_matches: usize,
    row_ids: impl Fn(&R) -> &[Option<u32>],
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
                .zip(row_ids(row).iter())
                .filter(|(a, b)| a.is_some() && a == b)
                .count();
        }
        let closer = cand.abs_diff(estimated_start) < best_start.abs_diff(estimated_start);
        if matches > best_matches || (matches == best_matches && matches > 0 && closer) {
            best_matches = matches;
            best_start = cand;
        }
    }

    if best_matches >= min_matches {
        (best_start, best_matches)
    } else {
        (estimated_start, best_matches)
    }
}

/// Pick an unobstructed scroll point over a visible card, falling back to a region probe.
pub fn pick_scroll_point(
    target: &Target,
    ui: &UiTransform,
    card_pts: &[(f64, f64)],
    fallback_bounds: &[i32; 4],
    attempt: usize,
) -> Result<POINT, Error> {
    if !card_pts.is_empty() {
        for offset in 0..card_pts.len() {
            let (dx, dy) = card_pts[(attempt + offset) % card_pts.len()];
            let pt = ui.point(dx, dy);
            if window::is_point_accessible(target, pt) {
                return Ok(pt);
            }
        }
    }
    window::scroll_point(target, fallback_bounds)
}

#[derive(Debug, Clone, Copy)]
pub struct ShiftStrip {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub min_y: i32,
    pub fb_y: i32,
    pub fb_h: i32,
    pub row_step_px: i32,
}

pub struct ScrollMove {
    pub frame: Frame,
    pub disp_px: f64,
    pub score: f64,
    pub margin: f64,
    pub notches: i32,
}

/// Perform up to 3 scroll attempts and measure vertical pixel displacement via primary + fallback strips.
#[allow(clippy::too_many_arguments)]
pub fn scroll_and_measure_shift(
    ctx: &mut ScanContext,
    ui: &UiTransform,
    prev_bgr: &BgrImage,
    key: &str,
    scroll_idx: usize,
    card_hover_pts: &[(f64, f64)],
    fallback_bounds: &[i32; 4],
    park_pt: POINT,
    notches: i32,
    strip: ShiftStrip,
) -> Result<Option<ScrollMove>, Error> {
    let target = ctx.target;
    for attempt in 0..3 {
        if attempt > 0 {
            thread::sleep(Duration::from_millis(240));
        }
        let scroll_pt = pick_scroll_point(&target, ui, card_hover_pts, fallback_bounds, attempt)?;
        window::scroll_with_hover(&*ctx.control, &target, scroll_pt, notches, park_pt)?;
        let after_wheel = capture::source_time();
        thread::sleep(Duration::from_millis(140));
        let Some(mut cand) = ctx.wait_frame(after_wheel, 1.2, false)? else {
            ctx.trace.log(format!(
                "  {key} p={scroll_idx} scroll attempt={attempt} pt=({},{}) notches={notches}: wait_frame timeout",
                scroll_pt.x, scroll_pt.y
            ));
            continue;
        };

        let measure_pair = |cand_bgr: &BgrImage| {
            let mut shift = measure_vertical_shift(
                prev_bgr,
                cand_bgr,
                strip.x,
                strip.y,
                strip.w,
                strip.h,
                strip.min_y,
                strip.row_step_px,
            );
            if shift.disp_px <= 3.0 || shift.score < 0.58 || shift.margin < 0.04 {
                let fb = measure_vertical_shift(
                    prev_bgr,
                    cand_bgr,
                    strip.x,
                    strip.fb_y,
                    strip.w,
                    strip.fb_h,
                    0,
                    strip.row_step_px,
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
            && let Some(later) = ctx.wait_frame(capture::source_time(), 0.45, false)?
        {
            let later_shift = measure_pair(&later.bgr);
            if later_shift.disp_px > shift.disp_px {
                cand = later;
                shift = later_shift;
            }
        }

        if shift.disp_px > 3.0 && shift.score >= 0.55 {
            return Ok(Some(ScrollMove {
                frame: cand,
                disp_px: shift.disp_px,
                score: shift.score,
                margin: shift.margin,
                notches,
            }));
        }
        ctx.trace.log(format!(
            "  {key} p={scroll_idx} scroll attempt={attempt} pt=({},{}) notches={notches}: weak shift disp={:.2}px score={:.3} margin={:.3}",
            scroll_pt.x, scroll_pt.y, shift.disp_px, shift.score, shift.margin
        ));
        if shift.disp_px > 3.0 {
            break;
        }
    }
    Ok(None)
}

/// Update EMA estimate of pixels scrolled per wheel notch from high-confidence mid-list scrolls.
pub fn update_pixels_per_notch(
    pixels_per_notch: &mut f64,
    next_sb: &ScrollbarState,
    disp_px: f64,
    used_notches: i32,
    shift_score: f64,
) {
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
}

pub enum StallCheck {
    RescanBottom(Option<Frame>),
    ConfirmedAtBottom,
    Stalled,
}

/// Inspect the latest frame when scrolling produced no displacement to distinguish true bottom
/// (including a final unmasked bottom rescan) from an unexpected mid-list stall.
#[allow(clippy::too_many_arguments)]
pub fn probe_bottom_or_stalled(
    ctx: &mut ScanContext,
    ui: &UiTransform,
    prev_bgr: &BgrImage,
    key: &str,
    scroll_idx: usize,
    sb_x: f64,
    sb_top: f64,
    sb_bot: f64,
    grid_rect: [f64; 4],
    diff_tol: u8,
    diff_max: f64,
    can_rescan_bottom: bool,
) -> Result<StallCheck, Error> {
    let target = ctx.target;
    let latest = match ctx.wait_frame(capture::source_time(), 0.6, false)? {
        Some(f) => Some(f),
        None => {
            let deadline = Instant::now() + Duration::from_secs(1);
            let ctrl = ctx.control.clone();
            capture::read_reference(&ctx.capture, deadline, &|| {
                window::check(&*ctrl, &target, true)
            })?
        }
    };
    let check_bgr = latest.as_ref().map(|f| &f.bgr).unwrap_or(prev_bgr);
    let check_sb = detect_scrollbar(check_bgr, ui, sb_x, sb_top, sb_bot);
    let grid_diff = region_diff_fraction(prev_bgr, check_bgr, ui, grid_rect, diff_tol);
    if !check_sb.present
        || check_sb.at_bottom
        || (check_sb.track_below_thumb <= 1 && grid_diff < diff_max)
    {
        if can_rescan_bottom {
            Ok(StallCheck::RescanBottom(latest))
        } else {
            Ok(StallCheck::ConfirmedAtBottom)
        }
    } else {
        ctx.trace.issue(
            format!(
                "{key} p={scroll_idx}: scrollbar_not_at_bottom_stalled (track={}, below_thumb={}, last_thumb={:.0}, sb_bot={sb_bot:.0})",
                check_sb.track_samples, check_sb.track_below_thumb, check_sb.last_thumb_y
            ),
            Some(check_bgr),
            Some(&format!("anomaly_{key}_stalled")),
        );
        Ok(StallCheck::Stalled)
    }
}

/// Log unresolved and low-confidence card resolution anomalies into the diagnostic trace.
pub fn report_resolution_issues(
    trace: &mut DiagnosticTrace,
    key: &str,
    observed_len: usize,
    unresolved: &[String],
    low_conf: &[String],
    frame: &BgrImage,
) {
    if !unresolved.is_empty() {
        let sample = unresolved
            .iter()
            .take(5)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        trace.issue(
            format!(
                "{key}: unresolved_cards={}/{observed_len} [{sample}]",
                unresolved.len()
            ),
            Some(frame),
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
        trace.issue(
            format!(
                "{key}: low_confidence_cards={}/{observed_len} [{sample}]",
                low_conf.len()
            ),
            Some(frame),
            Some(&format!("anomaly_{key}_lowconf")),
        );
    }
}
