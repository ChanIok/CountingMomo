use crate::features::catalog::ScanCatalog;
use crate::features::scan::shared::UiTransform;
use crate::features::scan::shared::matcher::IconBounds;
use crate::features::scan::shared::visual::{
    RegionTextureStats, detect_prop_pill, refine_phase_offset, region_diff_fraction,
    region_luma_stats, region_texture_stats, sample_luma_design,
};
use crate::vision::BgrImage;
use crate::vision::ops::downsample_bgr_to_rgb;

// Background 3D bubbles drift across card gaps between still frames (~1.7-4.4% at tol 36-48 vs ~30%+ on scroll).
pub(super) const CHANNEL_TOLERANCE: u8 = 42;
pub(super) const MAX_DIFF_FRACTION: f64 = 0.06;

pub(super) const SIDEBAR_CLICK_X: f64 = 130.0;
const SIDEBAR_SLOT_X0: f64 = 78.0;
const SIDEBAR_SLOT_X1: f64 = 182.0;
const SIDEBAR_SLOT_Y0: f64 = 215.0;
const SIDEBAR_SLOT_H: f64 = 105.0;
const SIDEBAR_SLOT_STEP: f64 = 112.0;
const MAX_SIDEBAR_SLOTS: usize = 24;
// Left sidebar is top-anchored (~9 major + 5 expanded accessory sub-slots, y=180..1800) regardless of tall viewport height.
const SIDEBAR_DIFF_MAX_H: f64 = 1620.0;
pub(super) const SWITCH_SB_DIFF_MIN: f64 = 0.012;
pub(super) const SWITCH_GRID_DIFF_MIN: f64 = 0.04;

pub(super) const PARK_X: f64 = 600.0;
pub(super) const PARK_Y: f64 = 40.0;

pub(super) const GRID_X0: f64 = 238.0;
pub(super) const GRID_TOP_Y: f64 = 136.0;
pub(super) const GRID_RIGHT_MARGIN: f64 = 32.0;
pub(super) const COL_STEP: f64 = 264.0;
pub(super) const ROW_STEP: f64 = 368.0;

pub(super) const ICON_DX: f64 = 30.0;
pub(super) const ICON_DY: f64 = 32.0;
pub(super) const ICON_SZ: f64 = 205.0;
// Exclude outer card frame borders and edge bubble bleed from 24x24 icon ZNCC.
pub(super) const REJUV_ICON_BOUNDS: IconBounds = IconBounds::new(2, 22, 1, 21);

// List edge fade dims roughly the top 7.4% and bottom 7.0% of the visible grid height.
pub(super) const MASK_UV_FRACTION: f64 = 0.075;

// Card existence is verified by `has_rejuv_card` before matching, so tiny/thin accessories with
// low full-box ZNCC (down to ~0.18 with huge top1-top2 margin) are safely resolved.
pub(super) const RESOLVE_MIN_SCORE: f64 = 0.15;
pub(super) const PROP_MISMATCH_PENALTY: f64 = 0.20;
pub(super) const QUALITY_MISMATCH_PENALTY: f64 = 0.08;
pub(super) const LOW_CONF_SCORE: f64 = 0.28;
pub(super) const LOW_CONF_MARGIN: f64 = 0.02;

pub(super) const MAX_CATEGORY_SCROLLS: usize = 400;

#[derive(Debug, Clone, Copy)]
pub(super) struct LevelReading {
    pub level: u8,
    pub confidence: f64,
}

pub(super) fn rejuv_category_key(minor: u16) -> &'static str {
    match minor {
        210 => "hair",
        290 => "dresses",
        220 => "outerwear",
        230 => "tops",
        242 => "bottoms",
        250 => "socks",
        260 => "shoes",
        271 => "hair_accessories",
        272 => "headwear",
        273 => "earrings",
        274 => "neckwear",
        275 => "bracelets",
        276 => "chokers",
        277 => "gloves",
        292 => "face_decorations",
        293 => "chest_accessories",
        294 => "pendants",
        295 => "backpieces",
        296 => "rings",
        270 => "arm_decorations",
        278 => "handhelds",
        279 => "body_paint",
        287 => "shapeshifting_accessories",
        _ => "hair",
    }
}

pub(super) fn sidebar_slot_center_y(slot: usize) -> f64 {
    SIDEBAR_SLOT_Y0 + SIDEBAR_SLOT_H * 0.5 + slot as f64 * SIDEBAR_SLOT_STEP
}

/// Detect which visible sidebar slot (`0..MAX_SIDEBAR_SLOTS`) is highlighted in warm gold.
/// Note: on shorter viewports the sidebar scrolls to keep lower categories centered, so slot index
/// is visual position rather than global category.
pub(super) fn detect_selected_sidebar_slot(bgr: &BgrImage, ui: &UiTransform) -> Option<usize> {
    let max_y = ui.design_h - 62.0;
    let x0 = ui.px(SIDEBAR_SLOT_X0).round().max(0.0) as usize;
    let x1 = ui.px(SIDEBAR_SLOT_X1).round().min(bgr.width() as f64) as usize;
    if x1 <= x0 {
        return None;
    }

    let mut stats: Vec<(usize, f64, f64)> = Vec::with_capacity(MAX_SIDEBAR_SLOTS);
    for slot in 0..MAX_SIDEBAR_SLOTS {
        let dy0 = SIDEBAR_SLOT_Y0 + slot as f64 * SIDEBAR_SLOT_STEP;
        let dy1 = dy0 + SIDEBAR_SLOT_H;
        if dy1 > max_y {
            break;
        }
        let y0 = ui.py(dy0).round().max(0.0) as usize;
        let y1 = ui.py(dy1).round().min(bgr.height() as f64) as usize;
        if y1 <= y0 {
            continue;
        }
        let mut r_sum = 0.0f64;
        let mut b_sum = 0.0f64;
        let mut n = 0usize;
        let bytes = bgr.as_bytes();
        let stride = bgr.width() * 3;
        for y in (y0..y1).step_by(2) {
            let row = &bytes[y * stride..y * stride + stride];
            for x in (x0..x1).step_by(2) {
                b_sum += row[x * 3] as f64;
                r_sum += row[x * 3 + 2] as f64;
                n += 1;
            }
        }
        if n > 0 {
            let mean_r = r_sum / n as f64;
            let warmth = (r_sum - b_sum) / n as f64;
            stats.push((slot, mean_r, warmth));
        }
    }
    if stats.len() < 3 {
        return None;
    }

    let &(best_slot, best_r, best_warmth) = stats.iter().max_by(|a, b| a.2.total_cmp(&b.2))?;
    let mut others: Vec<f64> = stats
        .iter()
        .filter(|&&(s, _, _)| s != best_slot)
        .map(|&(_, _, w)| w)
        .collect();
    others.sort_by(f64::total_cmp);
    let median_other = others[others.len() / 2];

    if best_warmth > 5.0 && best_r > 145.0 && (best_warmth - median_other) >= 35.0 {
        Some(best_slot)
    } else {
        None
    }
}

pub(super) fn sidebar_and_grid_diff(a: &BgrImage, b: &BgrImage, ui: &UiTransform) -> (f64, f64) {
    let sb_h = (ui.design_h - 240.0).clamp(1.0, SIDEBAR_DIFF_MAX_H);
    let sb = region_diff_fraction(a, b, ui, [76.0, 180.0, 108.0, sb_h], 36);
    let grid_h = (ui.design_h - GRID_TOP_Y).clamp(1.0, ROW_STEP * 2.0);
    let grid = region_diff_fraction(
        a,
        b,
        ui,
        [
            GRID_X0,
            GRID_TOP_Y,
            ui.design_w - GRID_X0 - GRID_RIGHT_MARGIN,
            grid_h,
        ],
        42,
    );
    (sb, grid)
}

/// Detect whether a Glow Up grid cell contains a card via both its level text band
/// (`y+215..257`) and attribute-pill/star band (`y+278..304`). Requiring both rejects floating 3D
/// background bubbles that happen to cross one band.
pub(super) fn has_rejuv_card(
    bgr: &BgrImage,
    ui: &UiTransform,
    card_dx: f64,
    card_dy: f64,
) -> (bool, RegionTextureStats) {
    let stats = region_texture_stats(bgr, ui, card_dx + 36.0, card_dy + 215.0, 192.0, 42.0);
    let pill = region_texture_stats(bgr, ui, card_dx + 16.0, card_dy + 278.0, 210.0, 26.0);
    let present = stats.std >= 14.0 && stats.hgrad >= 4.0 && pill.std >= 16.0 && pill.hgrad >= 2.5;
    (present, stats)
}

/// Classify a Glow Up card's style tag (`0=Elegant, 1=Fresh, 2=Sweet, 3=Sexy, 4=Cool`)
/// from the badge's hue (`card_dx + 16..96, card_dy + 280..302`), returning `None` if clipped or low-saturation.
pub(super) fn detect_rejuv_prop(
    bgr: &BgrImage,
    ui: &UiTransform,
    card_dx: f64,
    card_dy: f64,
) -> Option<u8> {
    detect_prop_pill(bgr, ui, card_dx + 16.0, card_dy + 280.0, 80.0, 22.0)
}

/// Classify a Glow Up card's rarity tier (`2..5`, `8`) from its colored divider bar (`card_dy + 258..267`).
/// Returns `None` whenever the bar is clipped, low-contrast, or ambiguous so unusual cards take zero penalty.
pub(super) fn detect_rejuv_quality(
    bgr: &BgrImage,
    ui: &UiTransform,
    card_dx: f64,
    card_dy: f64,
) -> Option<u8> {
    if card_dy + 272.0 > ui.design_h || bgr.width() == 0 || bgr.height() == 0 {
        return None;
    }
    let sw = bgr.width() as i32;
    let sh = bgr.height() as i32;
    let data = bgr.as_bytes();
    let stride = bgr.width();

    let sample_row_rgb = |dy: f64, dx0: f64, dx1: f64| -> ([f64; 3], f64) {
        let iy = (ui.py(card_dy + dy).round() as i32).clamp(0, sh - 1) as usize;
        let row = iy * stride;
        let mut r = 0.0;
        let mut g = 0.0;
        let mut b = 0.0;
        let mut n = 0usize;
        let mut dx = dx0;
        while dx <= dx1 {
            let ix = (ui.px(card_dx + dx).round() as i32).clamp(0, sw - 1) as usize;
            let o = (row + ix) * 3;
            b += data[o] as f64;
            g += data[o + 1] as f64;
            r += data[o + 2] as f64;
            n += 1;
            dx += 4.0;
        }
        if n == 0 {
            return ([0.0; 3], 0.0);
        }
        let nf = n as f64;
        let rgb = [r / nf, g / nf, b / nf];
        let luma = 0.299 * rgb[0] + 0.587 * rgb[1] + 0.114 * rgb[2];
        (rgb, luma)
    };

    let mut row_lumas: [(f64, f64); 10] = [(0.0, 0.0); 10];
    for (i, off) in (258..=267).enumerate() {
        let dy = off as f64;
        let (_, luma) = sample_row_rgb(dy, 24.0, 226.0);
        row_lumas[i] = (dy, luma);
    }
    row_lumas.sort_by(|a, b| b.1.total_cmp(&a.1));
    let best_luma = row_lumas[0].1;
    let (_, bg_top) = sample_row_rgb(254.0, 24.0, 226.0);
    let (_, bg_bot) = sample_row_rgb(270.0, 24.0, 226.0);
    if best_luma < bg_top.min(bg_bot) + 35.0 {
        return None;
    }

    let top_dys = [row_lumas[0].0, row_lumas[1].0, row_lumas[2].0];
    let avg_band = |dx0: f64, dx1: f64| -> [f64; 3] {
        let mut acc = [0.0f64; 3];
        for dy in top_dys {
            let (rgb, _) = sample_row_rgb(dy, dx0, dx1);
            for ch in 0..3 {
                acc[ch] += rgb[ch];
            }
        }
        [acc[0] / 3.0, acc[1] / 3.0, acc[2] / 3.0]
    };

    let [r, g, b] = avg_band(20.0, 230.0);
    let [lr, lg, _] = avg_band(20.0, 72.0);
    let mx = r.max(g).max(b);
    let mn = r.min(g).min(b);
    let delta = mx - mn;
    if delta < 18.0 {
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

    // Calibrated divider bar hue centers by rarity tier:
    // 2 (brown 19°), 3 (blue 206°), 4 (purple 279°), 8 (pastel 319°), 5 (pink 349°).
    const CENTERS: [(u8, f64); 5] = [(2, 19.0), (3, 206.0), (4, 279.0), (8, 319.0), (5, 349.0)];
    let mut best_q = 0u8;
    let mut best_dist = 360.0f64;
    for (q, center) in CENTERS {
        let mut d = (hue - center).abs();
        if d > 180.0 {
            d = 360.0 - d;
        }
        if d < best_dist {
            best_dist = d;
            best_q = q;
        }
    }
    if best_dist > 18.0 {
        return None;
    }
    match best_q {
        8 if lg < lr - 20.0 => None,
        5 if lr <= lg + 20.0 => None,
        4 if lr <= lg + 12.0 => None,
        2 if g < b - 2.0 => None,
        _ => Some(best_q),
    }
}

fn white_glyph_intensity(r: u8, g: u8, b: u8) -> f64 {
    let mn = r.min(g).min(b) as f64;
    let mx = r.max(g).max(b) as f64;
    (mn - (mx - mn) * 1.6).clamp(0.0, 255.0)
}

/// Classify a Glow Up card's level (`0..=11`) using gamma-invariant features:
/// - Lv.0..9: sliding-window white-glyph ZNCC across the right half of the level label (checked
///   first so a floating 3D bubble over the top-right corner cannot spoof Lv.10/11 on Lv.0..9 cards).
/// - Lv.10 / Lv.11: top-right star brightness relative to the card header background.
pub(super) fn classify_rejuv_level(
    bgr: &BgrImage,
    ui: &UiTransform,
    card_dx: f64,
    card_dy: f64,
    catalog: &ScanCatalog,
) -> LevelReading {
    const STRIP_W: usize = 56;
    const STRIP_H: usize = 22;
    let strip_dx = card_dx + 132.0;
    let strip_dy = card_dy + 217.0;
    let rgb = downsample_bgr_to_rgb(
        bgr,
        ui.px(strip_dx),
        ui.py(strip_dy),
        ui.px(STRIP_W as f64),
        ui.py(STRIP_H as f64),
        STRIP_W,
        STRIP_H,
    );

    let mut glyph = vec![0.0f64; STRIP_W * STRIP_H];
    for i in 0..STRIP_W * STRIP_H {
        glyph[i] = white_glyph_intensity(rgb[i * 3], rgb[i * 3 + 1], rgb[i * 3 + 2]);
    }

    let dw = catalog.digit_w;
    let dh = catalog.digit_h;
    let n = (dw * dh) as f64;

    let mut best_digit = 0u8;
    let mut best_score = f64::NEG_INFINITY;

    for sy in 0..=(STRIP_H - dh) {
        for sx in 0..=(STRIP_W - dw) {
            let mut sum_c = 0.0;
            let mut sq_c = 0.0;
            let mut max_c = 0.0f64;
            for y in 0..dh {
                let row = (sy + y) * STRIP_W + sx;
                for x in 0..dw {
                    let v = glyph[row + x];
                    sum_c += v;
                    sq_c += v * v;
                    if v > max_c {
                        max_c = v;
                    }
                }
            }
            let var_c = (sq_c - (sum_c * sum_c) / n).max(0.0);
            if max_c < 90.0 || var_c < 400.0 * n {
                continue;
            }
            let std_c = var_c.sqrt();

            for (d, tpl) in catalog.digits.iter().enumerate() {
                let mut sum_t = 0.0;
                let mut sq_t = 0.0;
                let mut dot = 0.0;
                for y in 0..dh {
                    let row_c = (sy + y) * STRIP_W + sx;
                    let row_t = y * dw;
                    for x in 0..dw {
                        let c = glyph[row_c + x];
                        let t = tpl[row_t + x] as f64;
                        sum_t += t;
                        sq_t += t * t;
                        dot += c * t;
                    }
                }
                let var_t = (sq_t - (sum_t * sum_t) / n).max(0.0);
                let den = std_c * var_t.sqrt();
                if den <= 1e-6 {
                    continue;
                }
                let score = (dot - (sum_c * sum_t) / n) / den;
                if score > best_score {
                    best_score = score;
                    best_digit = d as u8;
                }
            }
        }
    }

    if best_score >= 0.72 {
        return LevelReading {
            level: best_digit,
            confidence: best_score,
        };
    }

    let (center_mean, _, star_peak) =
        region_luma_stats(bgr, ui, card_dx + 216.0, card_dy + 28.0, 12.0, 12.0);
    let (ref_mean, _, _) = region_luma_stats(bgr, ui, card_dx + 165.0, card_dy + 22.0, 30.0, 14.0);
    let star_delta = center_mean - ref_mean;
    if star_delta > 35.0 {
        let level = if star_peak > 230.0 { 11 } else { 10 };
        return LevelReading {
            level,
            confidence: star_delta,
        };
    }

    let (r1, _, _) = region_luma_stats(bgr, ui, card_dx + 196.0, card_dy + 14.0, 12.0, 12.0);
    let (r2, _, _) = region_luma_stats(bgr, ui, card_dx + 196.0, card_dy + 44.0, 12.0, 12.0);
    let (r3, _, _) = region_luma_stats(bgr, ui, card_dx + 234.0, card_dy + 44.0, 12.0, 12.0);
    let ring = (r1 + r2 + r3) / 3.0;
    let peak_ring = star_peak - ring;
    if star_delta > 12.0 && peak_ring > 12.0 {
        let level = if star_peak > 230.0 { 11 } else { 10 };
        return LevelReading {
            level,
            confidence: star_delta,
        };
    }

    LevelReading {
        level: best_digit,
        confidence: best_score,
    }
}

/// Lock vertical row phase to the bright horizontal rarity divider bar centered at `dy = 261.5`.
pub(super) fn refine_rejuv_phase(
    bgr: &BgrImage,
    ui: &UiTransform,
    cols: usize,
    row_ys: &[f64],
) -> f64 {
    if row_ys.is_empty() || cols == 0 || bgr.width() == 0 || bgr.height() == 0 {
        return 0.0;
    }
    refine_phase_offset(6, 15.0, |delta| {
        let mut sum = 0.0;
        let mut n = 0usize;
        for &ry in row_ys {
            for col in 0..cols {
                let cx = GRID_X0 + col as f64 * COL_STEP;
                let y = ry + delta + 261.5;
                if y - 7.0 < 0.0 || y + 7.0 >= ui.design_h {
                    continue;
                }
                let mut dx = 40.0;
                while dx <= 210.0 {
                    let inner = (sample_luma_design(bgr, ui, cx + dx, y - 2.0)
                        + sample_luma_design(bgr, ui, cx + dx, y)
                        + sample_luma_design(bgr, ui, cx + dx, y + 2.0))
                        / 3.0;
                    let outer = 0.5
                        * (sample_luma_design(bgr, ui, cx + dx, y - 6.5)
                            + sample_luma_design(bgr, ui, cx + dx, y + 6.5));
                    sum += inner - outer;
                    n += 1;
                    dx += 24.0;
                }
            }
        }
        if n > 0 { sum / n as f64 } else { 0.0 }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::catalog::CatalogMetadata;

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

    #[test]
    fn sidebar_and_grid_diff_detects_empty_subcat_switch_on_tall_viewport() {
        let (w, h) = (960usize, 3840usize);
        let ui = UiTransform::new(w as i32, h as i32);
        let a_buf = vec![110u8; w * h * 3];
        let mut b_buf = a_buf.clone();

        for sub in 0..5 {
            let cy = 1265.0 + sub as f64 * 96.0;
            let x0 = ui.px(108.0).round() as usize;
            let x1 = ui.px(152.0).round() as usize;
            let y0 = ui.py(cy - 22.0).round() as usize;
            let y1 = ui.py(cy + 22.0).round() as usize;
            paint_rect(&mut b_buf, w, x0, y0, x1, y1, [245, 245, 245]);
        }

        let a = BgrImage::from_raw(w, h, a_buf);
        let b = BgrImage::from_raw(w, h, b_buf);

        let (same_sb, same_grid) = sidebar_and_grid_diff(&a, &a, &ui);
        assert_eq!(same_sb, 0.0);
        assert_eq!(same_grid, 0.0);

        let (sb_diff, grid_diff) = sidebar_and_grid_diff(&a, &b, &ui);
        assert!(
            sb_diff >= SWITCH_SB_DIFF_MIN,
            "expected empty subcat switch sb_diff={sb_diff:.4} >= {SWITCH_SB_DIFF_MIN}"
        );
        assert_eq!(grid_diff, 0.0);

        let mut c_buf = a.as_bytes().to_vec();
        paint_rect(
            &mut c_buf,
            w,
            ui.px(GRID_X0).round() as usize,
            ui.py(GRID_TOP_Y).round() as usize,
            ui.px(GRID_X0 + 250.0).round() as usize,
            ui.py(GRID_TOP_Y + 340.0).round() as usize,
            [230, 210, 180],
        );
        let c = BgrImage::from_raw(w, h, c_buf);
        let (_, one_card_grid) = sidebar_and_grid_diff(&a, &c, &ui);
        assert!(
            one_card_grid >= SWITCH_GRID_DIFF_MIN,
            "expected single-card grid_diff={one_card_grid:.4} >= {SWITCH_GRID_DIFF_MIN}"
        );
    }

    #[test]
    fn refine_rejuv_phase_locks_to_divider_bars() {
        let ui = UiTransform::new(960, 2000);
        let w = ui.width as usize;
        let h = ui.height as usize;

        let mut grid_raw = vec![50u8; w * h * 3];
        let true_y = 140.0;
        for row in 0..4 {
            let bar_y = true_y + row as f64 * ROW_STEP + 261.5;
            for y in 0..h {
                let dy = y as f64 / ui.scale;
                if (dy - bar_y).abs() <= 2.5 {
                    for x in 120..900 {
                        let o = (y * w + x) * 3;
                        grid_raw[o] = 220;
                        grid_raw[o + 1] = 220;
                        grid_raw[o + 2] = 220;
                    }
                }
            }
        }
        let grid_img = BgrImage::from_raw(w, h, grid_raw);
        let perturbed_rows: Vec<f64> = (0..4).map(|r| true_y + 4.0 + r as f64 * ROW_STEP).collect();
        let corr = refine_rejuv_phase(&grid_img, &ui, 6, &perturbed_rows);
        assert!(
            (corr + 4.0).abs() <= 0.6,
            "expected phase correction ~-4.0, got {corr:.2}"
        );
    }

    #[test]
    fn classify_rejuv_level_prefers_crisp_digit_over_top_right_bubble() {
        let mut digits = [[0u8; 4]; 10];
        digits[0] = [255, 10, 10, 255];
        for (idx, tpl) in digits.iter_mut().enumerate().skip(1) {
            *tpl = [10, 255, if idx % 2 == 0 { 255 } else { 10 }, 10];
        }
        let catalog = ScanCatalog {
            meta: CatalogMetadata::default(),
            icon_sz: 1,
            suit_w: 1,
            suit_h: 1,
            digit_w: 2,
            digit_h: 2,
            q_w: 1,
            q_h: 1,
            digits: std::array::from_fn(|i| digits[i].to_vec()),
            make_question: vec![0],
            icon_pool: Vec::new(),
            rejuv_categories: Vec::new(),
            suits: Vec::new(),
            rare_pieces: Vec::new(),
            aromas: Vec::new(),
            momo_cloaks: Vec::new(),
        };

        let ui = UiTransform::new(1920, 1080);
        let (w, h) = (1920usize, 1080usize);
        let (card_dx, card_dy) = (238.0, 136.0);
        let mut raw = vec![60u8; w * h * 3];

        for y in (card_dy as usize + 28)..(card_dy as usize + 40) {
            for x in (card_dx as usize + 216)..(card_dx as usize + 228) {
                let o = (y * w + x) * 3;
                raw[o..o + 3].copy_from_slice(&[200, 200, 200]);
            }
        }

        let img_max = BgrImage::from_raw(w, h, raw.clone());
        let r_max = classify_rejuv_level(&img_max, &ui, card_dx, card_dy, &catalog);
        assert_eq!(r_max.level, 10);

        let gx = card_dx as usize + 145;
        let gy = card_dy as usize + 224;
        for dy in 0..2 {
            for dx in 0..2 {
                let v = digits[0][dy * 2 + dx];
                let o = ((gy + dy) * w + (gx + dx)) * 3;
                raw[o..o + 3].copy_from_slice(&[v, v, v]);
            }
        }
        let img_lv0 = BgrImage::from_raw(w, h, raw);
        let r_lv0 = classify_rejuv_level(&img_lv0, &ui, card_dx, card_dy, &catalog);
        assert_eq!(r_lv0.level, 0);
    }
}
