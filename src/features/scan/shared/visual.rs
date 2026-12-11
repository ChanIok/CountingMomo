use crate::features::scan::shared::UiTransform;
use crate::vision::BgrImage;
use crate::vision::ops::zncc_u8;

/// Design-space texture statistics (resolution-independent horizontal gradient).
#[derive(Debug, Clone, Copy, Default)]
pub struct RegionTextureStats {
    pub std: f64,
    pub range: f64,
    pub hgrad: f64,
}

#[inline]
pub fn sample_luma_design(bgr: &BgrImage, ui: &UiTransform, dx: f64, dy: f64) -> f64 {
    let sw = bgr.width() as i32;
    let sh = bgr.height() as i32;
    if sw <= 0 || sh <= 0 {
        return 0.0;
    }
    let ix = (ui.px(dx).round() as i32).clamp(0, sw - 1) as usize;
    let iy = (ui.py(dy).round() as i32).clamp(0, sh - 1) as usize;
    let data = bgr.as_bytes();
    let o = (iy * bgr.width() + ix) * 3;
    0.299 * data[o + 2] as f64 + 0.587 * data[o + 1] as f64 + 0.114 * data[o] as f64
}

/// Resolution-independent luma mean, stddev, range, and horizontal gradient (2 design-px step).
pub fn region_texture_stats(
    bgr: &BgrImage,
    ui: &UiTransform,
    dx: f64,
    dy: f64,
    dw: f64,
    dh: f64,
) -> RegionTextureStats {
    if bgr.width() == 0 || bgr.height() == 0 || dw <= 2.0 || dh <= 0.0 {
        return RegionTextureStats::default();
    }
    let mut sum = 0.0;
    let mut sq = 0.0;
    let mut mn = 255.0f64;
    let mut mx = 0.0f64;
    let mut grad = 0.0;
    let mut count = 0usize;
    let mut grad_count = 0usize;

    let mut y = dy;
    let y_end = dy + dh;
    let x_end = dx + dw;
    while y < y_end {
        let mut x = dx;
        let mut prev_l: Option<f64> = None;
        while x < x_end {
            let l = sample_luma_design(bgr, ui, x, y);
            sum += l;
            sq += l * l;
            if l < mn {
                mn = l;
            }
            if l > mx {
                mx = l;
            }
            if let Some(pl) = prev_l {
                grad += (l - pl).abs();
                grad_count += 1;
            }
            prev_l = Some(l);
            count += 1;
            x += 2.0;
        }
        y += 2.0;
    }

    if count == 0 {
        return RegionTextureStats::default();
    }
    let n = count as f64;
    let mean = sum / n;
    let std = (sq / n - mean * mean).max(0.0).sqrt();
    let hgrad = if grad_count > 0 {
        grad / grad_count as f64
    } else {
        0.0
    };
    RegionTextureStats {
        std,
        range: (mx - mn).max(0.0),
        hgrad,
    }
}

/// Visual scrollbar state for vertically scrollable card grids.
#[derive(Debug, Clone, Copy, Default)]
pub struct ScrollbarState {
    pub present: bool,
    pub at_top: bool,
    pub at_bottom: bool,
    pub track_samples: usize,
    pub thumb_samples: usize,
    pub track_below_thumb: usize,
    pub first_thumb_y: f64,
    pub last_thumb_y: f64,
}

/// Detect presence and thumb position of a vertical list scrollbar around `center_x`.
/// Dark translucent track (`sb <= 0.78 * bg && bg - sb >= 18`) and bright thumb (`sb >= 175 && sb - bg >= 10`).
/// Accepts a strong dark track (`>= 15` samples), a track + thumb pair (`>= 5` track and `>= 12` thumb
/// samples), or a long contiguous thumb (`>= 25` samples spanning `>= 45%` of the viewport height)
/// when a barely scrollable list pushes the short remaining dark track into the bottom fade mask.
/// `bottom_y` should be the widget's real viewport bottom (never a faded `p=0` track end), so a thumb
/// dimmed prematurely by the bottom fade mask cannot falsely report `at_bottom`.
pub fn detect_scrollbar(
    bgr: &BgrImage,
    ui: &UiTransform,
    center_x: f64,
    top_y: f64,
    bottom_y: f64,
) -> ScrollbarState {
    if bgr.width() == 0 || bgr.height() == 0 || bottom_y <= top_y + 40.0 {
        return ScrollbarState::default();
    }

    let avg_sb = |x: f64, y: f64| -> f64 {
        (sample_luma_design(bgr, ui, x - 1.0, y)
            + sample_luma_design(bgr, ui, x, y)
            + sample_luma_design(bgr, ui, x + 1.0, y))
            / 3.0
    };
    let bg_at = |x: f64, y: f64| -> f64 {
        // A local glint on one side must not hide a continuous thumb.
        let mut samples =
            [-16.0, -12.0, -8.0, 8.0, 12.0, 16.0].map(|dx| sample_luma_design(bgr, ui, x + dx, y));
        samples.sort_unstable_by(f64::total_cmp);
        (samples[2] + samples[3]) * 0.5
    };

    let mut best_x = center_x;
    let mut best_contrast = -1.0f64;
    for dx in -6..=6 {
        let x = center_x + dx as f64;
        let mut c = 0.0;
        let mut y = top_y + 16.0;
        while y <= bottom_y - 16.0 {
            c += (avg_sb(x, y) - bg_at(x, y)).abs();
            y += 8.0;
        }
        if c > best_contrast {
            best_contrast = c;
            best_x = x;
        }
    }

    let mut track_ys: Vec<f64> = Vec::new();
    let mut raw_thumb_ys: Vec<f64> = Vec::new();
    let mut y = top_y + 10.0;
    while y <= bottom_y - 10.0 {
        let sb = avg_sb(best_x, y);
        let bg = bg_at(best_x, y);
        if sb <= bg * 0.78 && (bg - sb) >= 18.0 {
            track_ys.push(y);
        } else if (sb >= 175.0 && (sb - bg) >= 10.0) || (sb >= 210.0 && (sb - bg) >= 6.0) {
            raw_thumb_ys.push(y);
        }
        y += 4.0;
    }

    // Keep the longest contiguous thumb cluster (tolerating short bright-bg dips) to ignore stray sparkles.
    let mut best_run: &[f64] = &[];
    let mut run_start = 0usize;
    for i in 1..=raw_thumb_ys.len() {
        let split = i == raw_thumb_ys.len() || raw_thumb_ys[i] - raw_thumb_ys[i - 1] > 16.5;
        if split {
            let slice = &raw_thumb_ys[run_start..i];
            if slice.len() > best_run.len() {
                best_run = slice;
            }
            run_start = i;
        }
    }

    let thumb_span = if best_run.len() >= 2 {
        best_run[best_run.len() - 1] - best_run[0]
    } else {
        0.0
    };
    let present = track_ys.len() >= 15
        || (track_ys.len() >= 5 && best_run.len() >= 12)
        || (best_run.len() >= 25 && thumb_span >= (bottom_y - top_y) * 0.45);
    let first_track_y = track_ys.first().copied().unwrap_or(-1.0);
    let last_track_y = track_ys.last().copied().unwrap_or(-1.0);
    let first_thumb_y = best_run.first().copied().unwrap_or(-1.0);
    let last_thumb_y = best_run.last().copied().unwrap_or(-1.0);

    let (track_above_thumb, track_below_thumb) = if best_run.len() >= 2 {
        (
            track_ys.iter().filter(|&&ty| ty < first_thumb_y).count(),
            track_ys.iter().filter(|&&ty| ty > last_thumb_y).count(),
        )
    } else {
        (0, 0)
    };

    // Keep `at_bottom` tight (24d) so even on 1080p a penultimate thumb dimmed by the bottom 7.5%
    // fade never falsely exits early; any missed true-bottom falls through cleanly to the zero-disp probe.
    let at_bottom = present
        && track_below_thumb <= 1
        && if best_run.len() >= 2 {
            last_thumb_y >= bottom_y - 24.0
        } else {
            last_track_y < bottom_y - 24.0
        };
    let at_top = present
        && track_above_thumb <= 1
        && if best_run.len() >= 2 {
            first_thumb_y <= top_y + 44.0
        } else {
            first_track_y > top_y + 44.0
        };

    ScrollbarState {
        present,
        at_top,
        at_bottom,
        track_samples: track_ys.len(),
        thumb_samples: best_run.len(),
        track_below_thumb,
        first_thumb_y,
        last_thumb_y,
    }
}

/// Fraction of sampled pixels in a design-space box `[x, y, w, h]` differing by more than `channel_tol`.
pub fn region_diff_fraction(
    a: &BgrImage,
    b: &BgrImage,
    ui: &UiTransform,
    rect: [f64; 4],
    channel_tol: u8,
) -> f64 {
    let [dx, dy, dw, dh] = rect;
    if a.width() != b.width() || a.height() != b.height() || a.width() == 0 || a.height() == 0 {
        return 1.0;
    }
    let sw = a.width() as i32;
    let sh = a.height() as i32;
    let x0 = (ui.px(dx).floor() as i32).clamp(0, sw);
    let y0 = (ui.py(dy).floor() as i32).clamp(0, sh);
    let x1 = (ui.px(dx + dw).ceil() as i32).clamp(0, sw);
    let y1 = (ui.py(dy + dh).ceil() as i32).clamp(0, sh);
    if x1 <= x0 || y1 <= y0 {
        return 0.0;
    }
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let stride = a.width();
    let tol = channel_tol as i32;
    let mut diff = 0usize;
    let mut total = 0usize;
    let mut y = y0;
    while y < y1 {
        let row = y as usize * stride;
        let mut x = x0;
        while x < x1 {
            let o = (row + x as usize) * 3;
            let db = (ab[o] as i32 - bb[o] as i32).abs();
            let dg = (ab[o + 1] as i32 - bb[o + 1] as i32).abs();
            let dr = (ab[o + 2] as i32 - bb[o + 2] as i32).abs();
            if db.max(dg).max(dr) > tol {
                diff += 1;
            }
            total += 1;
            x += 4;
        }
        y += 4;
    }
    if total == 0 {
        0.0
    } else {
        diff as f64 / total as f64
    }
}

/// Luma mean, stddev, and max inside a design-space box.
pub fn region_luma_stats(
    bgr: &BgrImage,
    ui: &UiTransform,
    dx: f64,
    dy: f64,
    dw: f64,
    dh: f64,
) -> (f64, f64, f64) {
    let sw = bgr.width() as i32;
    let sh = bgr.height() as i32;
    let x0 = (ui.px(dx).floor() as i32).clamp(0, sw);
    let y0 = (ui.py(dy).floor() as i32).clamp(0, sh);
    let x1 = (ui.px(dx + dw).ceil() as i32).clamp(0, sw);
    let y1 = (ui.py(dy + dh).ceil() as i32).clamp(0, sh);
    if x1 <= x0 || y1 <= y0 {
        return (0.0, 0.0, 0.0);
    }
    let data = bgr.as_bytes();
    let stride = bgr.width();
    let mut sum = 0.0;
    let mut sq = 0.0;
    let mut peak = 0.0f64;
    let mut count = 0usize;
    for y in y0..y1 {
        let row = y as usize * stride;
        for x in x0..x1 {
            let o = (row + x as usize) * 3;
            let l =
                0.299 * data[o + 2] as f64 + 0.587 * data[o + 1] as f64 + 0.114 * data[o] as f64;
            sum += l;
            sq += l * l;
            if l > peak {
                peak = l;
            }
            count += 1;
        }
    }
    let n = count as f64;
    let mean = sum / n;
    let std = (sq / n - mean * mean).max(0.0).sqrt();
    (mean, std, peak)
}

/// Classify a colored style-attribute pill (`0=Elegant, 1=Fresh, 2=Sweet, 3=Sexy, 4=Cool`)
/// inside a design-space rectangle, returning `None` if clipped or low-saturation.
pub fn detect_prop_pill(
    bgr: &BgrImage,
    ui: &UiTransform,
    dx0: f64,
    dy0: f64,
    dw: f64,
    dh: f64,
) -> Option<u8> {
    if dy0 + dh + 4.0 > ui.design_h || bgr.width() == 0 || bgr.height() == 0 {
        return None;
    }
    let sw = bgr.width() as i32;
    let sh = bgr.height() as i32;
    let data = bgr.as_bytes();
    let stride = bgr.width();

    let mut r_sum = 0.0;
    let mut g_sum = 0.0;
    let mut b_sum = 0.0;
    let mut count = 0usize;

    let mut y = dy0;
    while y < dy0 + dh {
        let iy = (ui.py(y).round() as i32).clamp(0, sh - 1) as usize;
        let row = iy * stride;
        let mut x = dx0;
        while x < dx0 + dw {
            let ix = (ui.px(x).round() as i32).clamp(0, sw - 1) as usize;
            let o = (row + ix) * 3;
            let b = data[o] as f64;
            let g = data[o + 1] as f64;
            let r = data[o + 2] as f64;
            let mx = r.max(g).max(b);
            let mn = r.min(g).min(b);
            // Ignore bright neutral white label strokes inside the pill.
            if mx - mn >= 18.0 && !(mn >= 200.0 && mx - mn < 24.0) {
                r_sum += r;
                g_sum += g;
                b_sum += b;
                count += 1;
            }
            x += 2.0;
        }
        y += 2.0;
    }
    if count < 12 {
        return None;
    }

    let n = count as f64;
    let r = r_sum / n;
    let g = g_sum / n;
    let b = b_sum / n;
    let mx = r.max(g).max(b);
    let mn = r.min(g).min(b);
    let delta = mx - mn;
    if delta < 16.0 {
        return None;
    }

    let mut hue = if (mx - r).abs() < 1e-6 {
        60.0 * (((g - b) / delta) % 6.0)
    } else if (mx - g).abs() < 1e-6 {
        60.0 * ((b - r) / delta + 2.0)
    } else {
        60.0 * ((r - g) / delta + 4.0)
    };
    if hue < 0.0 {
        hue += 360.0;
    }

    // Calibrated pill hue centers: 0=Elegant(Gold), 1=Fresh(Green), 2=Sweet(Pink), 3=Sexy(Purple), 4=Cool(Blue).
    const CENTERS: [(u8, f64); 5] = [(0, 34.0), (1, 106.0), (2, 352.0), (3, 282.0), (4, 212.0)];
    let mut best_prop = 0u8;
    let mut best_dist = 360.0f64;
    for (prop, center) in CENTERS {
        let mut d = (hue - center).abs();
        if d > 180.0 {
            d = 360.0 - d;
        }
        if d < best_dist {
            best_dist = d;
            best_prop = prop;
        }
    }
    (best_dist <= 30.0).then_some(best_prop)
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ShiftMeasurement {
    pub disp_px: f64,
    pub score: f64,
    /// Peak ZNCC minus strongest runner-up outside `±row_step_px / 2` (guards against periodic row aliasing).
    pub margin: f64,
}

/// Measure vertical displacement (in native pixels, sub-pixel accurate via parabolic fit) of a
/// horizontal reference strip from `prev` inside `curr` by searching upwards from `strip_y`.
#[allow(clippy::too_many_arguments)]
pub fn measure_vertical_shift(
    prev: &BgrImage,
    curr: &BgrImage,
    strip_x: i32,
    strip_y: i32,
    strip_w: i32,
    strip_h: i32,
    min_y: i32,
    row_step_px: i32,
) -> ShiftMeasurement {
    let sw = prev.width() as i32;
    let sh = prev.height() as i32;
    if curr.width() as i32 != sw || curr.height() as i32 != sh || strip_w <= 8 || strip_h <= 8 {
        return ShiftMeasurement::default();
    }
    let x0 = strip_x.clamp(0, sw - 1);
    let x1 = (strip_x + strip_w).clamp(x0 + 1, sw);
    let y0 = strip_y.clamp(0, sh - strip_h);
    let min_search_y = min_y.clamp(0, y0);
    let max_search_y = (y0 + 4).min(sh - strip_h);

    let prev_bytes = prev.as_bytes();
    let curr_bytes = curr.as_bytes();
    let stride = prev.width();

    let sample_strip = |bytes: &[u8], top_y: i32, step_x: i32, step_y: i32, out: &mut Vec<u8>| {
        out.clear();
        let mut sy = top_y;
        while sy < top_y + strip_h {
            let mut sx = x0;
            while sx < x1 {
                let o = (sy as usize * stride + sx as usize) * 3;
                let l = (0.299 * bytes[o + 2] as f64
                    + 0.587 * bytes[o + 1] as f64
                    + 0.114 * bytes[o] as f64) as u8;
                out.push(l);
                sx += step_x;
            }
            sy += step_y;
        }
    };

    // Coarse search every 2px on a 4x4 grid, recording all candidates to compute anti-aliasing margin.
    let mut tpl = Vec::new();
    sample_strip(prev_bytes, y0, 4, 4, &mut tpl);
    let mut sample = Vec::with_capacity(tpl.len());
    let mut coarse: Vec<(i32, f64)> =
        Vec::with_capacity(((max_search_y - min_search_y) / 2 + 2).max(0) as usize);
    let mut best_y = y0;
    let mut best_score = f64::NEG_INFINITY;

    let mut cand_y = max_search_y;
    while cand_y >= min_search_y {
        sample_strip(curr_bytes, cand_y, 4, 4, &mut sample);
        let s = zncc_u8(&sample, &tpl);
        coarse.push((cand_y, s));
        if s > best_score {
            best_score = s;
            best_y = cand_y;
        }
        cand_y -= 2;
    }

    let excl_radius = (row_step_px / 2).max(16);
    let mut runner_up = f64::NEG_INFINITY;
    for &(cy, s) in &coarse {
        if (cy - best_y).abs() > excl_radius && s > runner_up {
            runner_up = s;
        }
    }

    // Fine 1px search on a 4x2 grid around best_y, keeping neighbors for parabolic sub-pixel fit.
    sample_strip(prev_bytes, y0, 4, 2, &mut tpl);
    let refine_lo = (best_y - 3).max(min_search_y);
    let refine_hi = (best_y + 3).min(max_search_y);
    let mut fine_scores: Vec<(i32, f64)> = Vec::with_capacity((refine_hi - refine_lo + 1) as usize);
    best_score = f64::NEG_INFINITY;
    let mut best_idx = 0usize;
    for cand_y in refine_lo..=refine_hi {
        sample_strip(curr_bytes, cand_y, 4, 2, &mut sample);
        let s = zncc_u8(&sample, &tpl);
        if s > best_score {
            best_score = s;
            best_y = cand_y;
            best_idx = fine_scores.len();
        }
        fine_scores.push((cand_y, s));
    }

    let mut refined_y = best_y as f64;
    if best_idx > 0 && best_idx + 1 < fine_scores.len() {
        let s_prev = fine_scores[best_idx - 1].1;
        let s_mid = fine_scores[best_idx].1;
        let s_next = fine_scores[best_idx + 1].1;
        let denom = s_prev - 2.0 * s_mid + s_next;
        if denom < -1e-6 {
            let delta = (0.5 * (s_prev - s_next) / denom).clamp(-0.5, 0.5);
            refined_y += delta;
        }
    }

    let margin = if runner_up.is_finite() {
        best_score - runner_up
    } else {
        best_score.max(0.0)
    };
    ShiftMeasurement {
        disp_px: y0 as f64 - refined_y,
        score: best_score,
        margin,
    }
}

/// Find the sub-pixel vertical offset in `-range..=range` maximizing a caller-supplied edge response.
pub fn refine_phase_offset<F>(range: i32, min_contrast: f64, score_fn: F) -> f64
where
    F: Fn(f64) -> f64,
{
    let count = (2 * range + 1) as usize;
    let mut vals = Vec::with_capacity(count);
    let mut best_idx = 0usize;
    let mut best_val = f64::NEG_INFINITY;
    let mut min_val = f64::INFINITY;
    for (idx, d) in (-range..=range).enumerate() {
        let v = score_fn(d as f64);
        vals.push(v);
        if v > best_val {
            best_val = v;
            best_idx = idx;
        }
        if v < min_val {
            min_val = v;
        }
    }
    if best_val - min_val < min_contrast {
        return 0.0;
    }
    let mut delta = (best_idx as i32 - range) as f64;
    if best_idx > 0 && best_idx + 1 < vals.len() {
        let s0 = vals[best_idx - 1];
        let s1 = vals[best_idx];
        let s2 = vals[best_idx + 1];
        let denom = s0 - 2.0 * s1 + s2;
        if denom < -1e-6 {
            delta += (0.5 * (s0 - s2) / denom).clamp(-0.5, 0.5);
        }
    }
    delta
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrollbar_thumb_stays_continuous_beside_a_glint_in_a_tall_viewport() {
        let ui = UiTransform::new(960, 3840);
        let (w, h) = (ui.width as usize, ui.height as usize);
        let bottom_y = ui.design_h - 67.0;

        for (thumb_end, at_bottom) in [(7214, false), (7594, true)] {
            let mut raw = vec![190; w * h * 3];
            for y in 63..=thumb_end / 2 {
                let value = if y < 2399 { 145 } else { 214 };
                for x in 939..=941 {
                    let start = (y * w + x) * 3;
                    raw[start..start + 3].fill(value);
                }
            }
            for y in 3700..=3711 {
                let start = (y * w + 933) * 3;
                raw[start..start + 9].fill(234);
            }

            let image = BgrImage::from_raw(w, h, raw);
            let sb = detect_scrollbar(&image, &ui, 1879.0, 100.0, bottom_y);
            assert!(sb.present);
            assert_eq!(sb.last_thumb_y, thumb_end as f64);
            assert_eq!(sb.at_bottom, at_bottom);
        }
    }

    #[test]
    fn scrollbar_handles_faded_bottom_track_and_long_thumb() {
        let ui = UiTransform::new(960, 2000);
        let w = ui.width as usize;
        let h = ui.height as usize;

        let paint_sb = |thumb_y0: f64, thumb_y1: f64, track_end: f64| -> BgrImage {
            let mut raw = vec![110u8; w * h * 3];
            let x_mid = ui.px(1881.0).round() as usize;
            for y in 0..h {
                let dy = y as f64 / ui.scale;
                if !(136.0..=track_end).contains(&dy) {
                    continue;
                }
                let val = if dy >= thumb_y0 && dy <= thumb_y1 {
                    215u8
                } else {
                    60u8
                };
                for x in (x_mid.saturating_sub(2))..=(x_mid + 2).min(w - 1) {
                    let o = (y * w + x) * 3;
                    raw[o] = val;
                    raw[o + 1] = val;
                    raw[o + 2] = val;
                }
            }
            BgrImage::from_raw(w, h, raw)
        };

        let barely_scrollable = paint_sb(146.0, 3720.0, 3720.0);
        let sb_bare = detect_scrollbar(&barely_scrollable, &ui, 1881.0, 136.0, ui.design_h - 4.0);
        assert!(sb_bare.present && sb_bare.at_top && !sb_bare.at_bottom);

        let mut stray_glow_raw = vec![110u8; w * h * 3];
        let x_mid = ui.px(1881.0).round() as usize;
        for y in 0..h {
            let dy = y as f64 / ui.scale;
            if (3800.0..=3920.0).contains(&dy) {
                for x in (x_mid.saturating_sub(2))..=(x_mid + 2).min(w - 1) {
                    let o = (y * w + x) * 3;
                    stray_glow_raw[o] = 215;
                    stray_glow_raw[o + 1] = 215;
                    stray_glow_raw[o + 2] = 215;
                }
            }
        }
        let sb_glow = detect_scrollbar(
            &BgrImage::from_raw(w, h, stray_glow_raw),
            &ui,
            1881.0,
            136.0,
            ui.design_h - 4.0,
        );
        assert!(!sb_glow.present);

        let mut bubble_raw = vec![110u8; w * h * 3];
        for y in 0..h {
            let dy = y as f64 / ui.scale;
            let val = if (3400.0..=3420.0).contains(&dy) {
                Some(60u8)
            } else if (3424.0..=3444.0).contains(&dy) {
                Some(215u8)
            } else {
                None
            };
            if let Some(v) = val {
                for x in (x_mid.saturating_sub(2))..=(x_mid + 2).min(w - 1) {
                    let o = (y * w + x) * 3;
                    bubble_raw[o] = v;
                    bubble_raw[o + 1] = v;
                    bubble_raw[o + 2] = v;
                }
            }
        }
        let sb_bubble = detect_scrollbar(
            &BgrImage::from_raw(w, h, bubble_raw),
            &ui,
            1881.0,
            136.0,
            ui.design_h - 4.0,
        );
        assert!(!sb_bubble.present);

        let penult = paint_sb(2600.0, 3720.0, 3720.0);
        let sb_penult = detect_scrollbar(&penult, &ui, 1881.0, 136.0, ui.design_h - 4.0);
        assert!(sb_penult.present && !sb_penult.at_bottom);

        let at_bot = paint_sb(2860.0, 3986.0, 3986.0);
        let sb_bot = detect_scrollbar(&at_bot, &ui, 1881.0, 136.0, ui.design_h - 4.0);
        assert!(sb_bot.present && sb_bot.at_bottom && sb_bot.track_below_thumb == 0);

        let ui_1080 = UiTransform::new(1920, 1080);
        let paint_1080 = |thumb_y0: f64, thumb_y1: f64| -> BgrImage {
            let mut raw = vec![110u8; 1920 * 1080 * 3];
            for y in 136..=(thumb_y1 as usize).min(1079) {
                let val = if (y as f64) >= thumb_y0 { 215u8 } else { 60u8 };
                for x in 1879..=1883 {
                    let o = (y * 1920 + x) * 3;
                    raw[o] = val;
                    raw[o + 1] = val;
                    raw[o + 2] = val;
                }
            }
            BgrImage::from_raw(1920, 1080, raw)
        };
        let sb_1080_penult =
            detect_scrollbar(&paint_1080(800.0, 1037.0), &ui_1080, 1881.0, 136.0, 1076.0);
        assert!(sb_1080_penult.present && !sb_1080_penult.at_bottom);
        let sb_1080_bot =
            detect_scrollbar(&paint_1080(830.0, 1066.0), &ui_1080, 1881.0, 136.0, 1076.0);
        assert!(sb_1080_bot.present && sb_1080_bot.at_bottom);
    }

    #[test]
    fn measure_vertical_shift_reports_margin_against_periodic_rows() {
        let (w, h) = (320usize, 600usize);
        let row_step = 100i32;

        let mut prev_unique = vec![128u8; w * h * 3];
        let mut curr_unique = vec![128u8; w * h * 3];
        let shift = 140usize;
        for y in 0..h {
            for x in 0..w {
                let v = (((x * 13 + y * 29 + (y / 40) * 97 + (x * y) / 17) % 200) + 20) as u8;
                let o = (y * w + x) * 3;
                prev_unique[o] = v;
                prev_unique[o + 1] = v;
                prev_unique[o + 2] = v;
                if y >= shift {
                    let dst = ((y - shift) * w + x) * 3;
                    curr_unique[dst] = v;
                    curr_unique[dst + 1] = v;
                    curr_unique[dst + 2] = v;
                }
            }
        }
        let m_unique = measure_vertical_shift(
            &BgrImage::from_raw(w, h, prev_unique),
            &BgrImage::from_raw(w, h, curr_unique),
            20,
            300,
            280,
            120,
            40,
            row_step,
        );
        assert!(
            (m_unique.disp_px - shift as f64).abs() <= 1.0
                && m_unique.score > 0.98
                && m_unique.margin > 0.40,
            "unexpected unique shift: {m_unique:?}"
        );

        let mut periodic = vec![0u8; w * h * 3];
        for y in 0..h {
            let py = y % (row_step as usize);
            for x in 0..w {
                let v = (((x * 17 + py * 31) % 200) + 20) as u8;
                let o = (y * w + x) * 3;
                periodic[o] = v;
                periodic[o + 1] = v;
                periodic[o + 2] = v;
            }
        }
        let img_p = BgrImage::from_raw(w, h, periodic);
        let m_periodic = measure_vertical_shift(&img_p, &img_p, 20, 300, 280, 120, 40, row_step);
        assert!(
            m_periodic.score > 0.98 && m_periodic.margin < 0.02,
            "periodic pattern should report near-zero margin: {m_periodic:?}"
        );
    }
}
