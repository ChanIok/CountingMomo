use crate::features::catalog::{CatalogItem, ScanCatalog};
use crate::features::scan::shared::UiTransform;
use crate::features::scan::shared::matcher::{
    IconBounds, VerticalBg, estimate_border_bg, match_items, median_rgb,
};
use crate::features::scan::shared::visual::{
    RegionTextureStats, detect_prop_pill, refine_phase_offset, region_luma_stats,
    region_texture_stats, sample_luma_design,
};
use crate::vision::BgrImage;
use crate::vision::ops::{downsample_bgr_to_rgb, zncc_u8};

pub(super) const CHANNEL_TOLERANCE: u8 = 20;
pub(super) const MAX_DIFF_FRACTION: f64 = 0.03;

pub(super) const TAB_CLICK_X: f64 = 130.0;
pub(super) const TAB_FIRST_Y: f64 = 199.0;
pub(super) const TAB_STEP_Y: f64 = 123.0;
pub(super) const MAX_TABS: usize = 7;
const TAB_MIN_STD: f64 = 14.0;
const TAB_MIN_HGRAD: f64 = 3.5;

pub(super) const BACK_BTN_X: f64 = 72.0;
pub(super) const BACK_BTN_Y: f64 = 52.0;
pub(super) const PARK_X: f64 = 600.0;
pub(super) const PARK_Y: f64 = 40.0;

pub(super) const SUIT_CARD_X0: f64 = 344.0;
pub(super) const SUIT_CARD_Y0: f64 = 85.0;
pub(super) const SUIT_PORTRAIT_DX: f64 = 44.0;
pub(super) const SUIT_PORTRAIT_DY: f64 = 13.0;
const SUIT_LIST_X0: f64 = SUIT_CARD_X0 + SUIT_PORTRAIT_DX;
pub(super) const SUIT_LIST_COL_STEP: f64 = 299.2;
pub(super) const SUIT_LIST_ROW_STEP: f64 = 456.6624;
pub(super) const SUIT_LIST_COLS: usize = 5;
const SUIT_LIST_Y: f64 = SUIT_CARD_Y0 + SUIT_PORTRAIT_DY;
pub(super) const SUIT_LIST_W: f64 = 224.0;
pub(super) const SUIT_LIST_H: f64 = 329.0;
pub(super) const SUIT_LIST_VIEW_TOP: f64 = 65.0;
pub(super) const SUIT_LIST_VIEW_BOTTOM_MARGIN: f64 = 76.0;
pub(super) const SUIT_SB_X: f64 = 1871.0;
pub(super) const MAX_SUIT_SCROLLS: usize = 60;
pub(super) const SUIT_LIST_CLASSES: [u8; 2] = [2, 3];

pub(super) const RIGHT_SUIT_BTN_X: f64 = 644.0;
pub(super) const RIGHT_SUIT_BTN_Y: f64 = 530.0;
pub(super) const COMP_LIST_X0: f64 = 736.3;
pub(super) const COMP_LIST_RIGHT_MARGIN: f64 = 57.8;
pub(super) const COMP_SLOT_STEP: f64 = 206.0;
pub(super) const COMP_SCROLL_X: f64 = 1150.0;
pub(super) const COMP_SCROLL_Y: f64 = 350.0;

pub(super) const DRESS_X0: f64 = 303.0;
pub(super) const DRESS_LIST_TOP_Y: f64 = 87.0;
pub(super) const DRESS_TOP_Y: f64 = 97.0;
pub(super) const DRESS_COL_STEP: f64 = 254.0;
pub(super) const DRESS_ROW_STEP: f64 = 400.0;
pub(super) const DRESS_COLS: usize = 6;
pub(super) const DRESS_ICON_DX: f64 = 62.0;
pub(super) const DRESS_ICON_DY: f64 = 51.0;
pub(super) const DRESS_ICON_SZ: f64 = 196.0;
// Exclude outer card frame borders (col 0/23) and corner badges/embellishments from 24x24 icon ZNCC.
pub(super) const SKETCH_ICON_BOUNDS: IconBounds = IconBounds::new(2, 22, 1, 22);
pub(super) const DRESS_STRIP_DY: f64 = 130.0;
pub(super) const DRESS_STRIP_H: f64 = 170.0;
// List edge fade dims roughly the top/bottom 7.5% of the visible grid height.
pub(super) const MASK_UV_FRACTION: f64 = 0.075;
// Card existence is verified by `has_dress_card`, so thin accessories with lower full-box ZNCC resolve cleanly.
pub(super) const DRESS_MATCH_THRESHOLD: f64 = 0.15;
pub(super) const DRESS_PROP_MISMATCH_PENALTY: f64 = 0.25;
pub(super) const DRESS_QUALITY_MISMATCH_PENALTY: f64 = 0.10;
pub(super) const DRESS_LOW_CONF_SCORE: f64 = 0.28;
pub(super) const DRESS_LOW_CONF_MARGIN: f64 = 0.02;
pub(super) const COMP_MATCH_THRESHOLD: f64 = 0.15;
pub(super) const MAKE_Q_THRESHOLD: f64 = 0.72;
pub(super) const MAKE_Q_TAIL_THRESHOLD: f64 = 0.65;

pub(super) const MAX_DRESS_SCROLLS: usize = 300;

#[derive(Debug, Clone, Copy)]
pub(super) struct SuitMatch {
    pub suit_index: usize,
    #[allow(dead_code)]
    pub obfs_id: u32,
    pub score: f64,
    pub margin: f64,
}

#[derive(Clone, Copy)]
pub(super) enum DressPoolKind {
    Rare,
    Aroma,
    Cloak,
}

impl DressPoolKind {
    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Rare => "sketches_rare",
            Self::Aroma => "sketches_aroma",
            Self::Cloak => "sketches_cloak",
        }
    }

    pub(super) fn items(self, catalog: &ScanCatalog) -> &[CatalogItem] {
        match self {
            Self::Rare => &catalog.rare_pieces,
            Self::Aroma => &catalog.aromas,
            Self::Cloak => &catalog.momo_cloaks,
        }
    }
}

pub(super) fn suit_tab_key(classification: u8) -> &'static str {
    match classification {
        1 => "sketches_miracle",
        7 => "sketches_legendary",
        2 => "sketches_ability",
        _ => "sketches_stylish",
    }
}

/// Sample luma mean, stddev, and horizontal stroke gradient across a sidebar tab slot
/// on a 2-design-unit grid (scale-invariant across 720p..4K and tall aspect ratios).
pub(super) fn tab_slot_stats(bgr: &BgrImage, ui: &UiTransform, cy: f64) -> (f64, f64, f64) {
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

pub(super) fn count_visible_tabs(bgr: &BgrImage, ui: &UiTransform) -> usize {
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

pub(super) fn selected_tab(bgr: &BgrImage, ui: &UiTransform, tab_count: usize) -> Option<usize> {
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

/// Detect whether a Sketches item grid cell contains a card via its
/// star/attribute/name band (`y+240..360`). Covers bright uncrafted cards (std>=18, range>=119,
/// hgrad>=4.2) vs empty parchment (std<=5.3, range<=73, hgrad<=2.3).
pub(super) fn has_dress_card(
    bgr: &BgrImage,
    ui: &UiTransform,
    card_dx: f64,
    card_dy: f64,
) -> (bool, RegionTextureStats) {
    let stats = region_texture_stats(bgr, ui, card_dx + 35.0, card_dy + 240.0, 220.0, 120.0);
    let present = stats.std >= 10.0 && stats.range >= 85.0 && stats.hgrad >= 3.1;
    (present, stats)
}

/// Detect whether a Sketches outfit grid cell contains a suit card via its
/// star/attribute/progress band (`y+315..410`). Real cards (completed, in-progress, and locked)
/// have std>=25, range>=148, hgrad>=4.6 vs empty parchment std<=4, range<=75, hgrad<=1.8.
pub(super) fn has_suit_card(
    bgr: &BgrImage,
    ui: &UiTransform,
    card_dx: f64,
    card_dy: f64,
) -> (bool, RegionTextureStats) {
    let stats = region_texture_stats(bgr, ui, card_dx + 30.0, card_dy + 315.0, 240.0, 95.0);
    let present = stats.std >= 11.0 && stats.range >= 90.0 && stats.hgrad >= 2.8;
    (present, stats)
}

/// Classify a Sketches single-piece (`sketches_rare`) card's style tag (`0..=4`)
/// from its colored badge (`card_dx + 168..240, card_dy + 247..267`).
pub(super) fn detect_dress_prop(
    bgr: &BgrImage,
    ui: &UiTransform,
    card_dx: f64,
    card_dy: f64,
) -> Option<u8> {
    detect_prop_pill(bgr, ui, card_dx + 168.0, card_dy + 247.0, 72.0, 20.0)
}

/// Classify a Sketches single-piece (`sketches_rare`) card's rarity tier (`2..=5`) from its
/// bottom colored rarity ribbon (`card_dy + 279..288`), returning `None` when clipped or ambiguous.
pub(super) fn detect_dress_quality(
    bgr: &BgrImage,
    ui: &UiTransform,
    card_dx: f64,
    card_dy: f64,
) -> Option<u8> {
    if card_dy + 298.0 > ui.design_h || bgr.width() == 0 || bgr.height() == 0 {
        return None;
    }
    let sw = bgr.width() as i32;
    let sh = bgr.height() as i32;
    let data = bgr.as_bytes();
    let stride = bgr.width();

    let sample_row_rgb = |dy: f64| -> [f64; 3] {
        let iy = (ui.py(card_dy + dy).round() as i32).clamp(0, sh - 1) as usize;
        let row = iy * stride;
        let mut r = 0.0;
        let mut g = 0.0;
        let mut b = 0.0;
        let mut n = 0usize;
        let mut dx = 70.0;
        while dx <= 230.0 {
            let ix = (ui.px(card_dx + dx).round() as i32).clamp(0, sw - 1) as usize;
            let o = (row + ix) * 3;
            b += data[o] as f64;
            g += data[o + 1] as f64;
            r += data[o + 2] as f64;
            n += 1;
            dx += 4.0;
        }
        if n == 0 {
            return [0.0; 3];
        }
        let nf = n as f64;
        [r / nf, g / nf, b / nf]
    };

    let bg = sample_row_rgb(294.0);
    let mut rows: [([f64; 3], f64); 10] = [([0.0; 3], 0.0); 10];
    for (i, off) in (279..=288).enumerate() {
        let rgb = sample_row_rgb(off as f64);
        let dist =
            ((rgb[0] - bg[0]).powi(2) + (rgb[1] - bg[1]).powi(2) + (rgb[2] - bg[2]).powi(2)).sqrt();
        rows[i] = (rgb, dist);
    }
    rows.sort_by(|a, b| b.1.total_cmp(&a.1));
    if rows[0].1 < 14.0 {
        return None;
    }

    let r = (rows[0].0[0] + rows[1].0[0] + rows[2].0[0]) / 3.0;
    let g = (rows[0].0[1] + rows[1].0[1] + rows[2].0[1]) / 3.0;
    let b = (rows[0].0[2] + rows[1].0[2] + rows[2].0[2]) / 3.0;
    let mx = r.max(g).max(b);
    let mn = r.min(g).min(b);
    let delta = mx - mn;
    if delta < 14.0 {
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

    // Calibrated ribbon hue centers: 2 (amber 30°), 3 (blue 205°), 4 (purple 282°), 5 (pink 353°).
    const CENTERS: [(u8, f64); 4] = [(2, 30.0), (3, 205.0), (4, 282.0), (5, 353.0)];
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
    if best_dist > 22.0 {
        return None;
    }
    // Parchment sits near ~30°, so require strong saturation before classifying a card as 2-star.
    if best_q == 2 && delta < 42.0 {
        return None;
    }
    Some(best_q)
}

fn suit_portrait_interior(w: usize, h: usize, max_y: usize) -> (usize, usize, usize, usize) {
    let y1 = h.min(max_y);
    // Exclude the curved outer arch (`y < 2`) and white vertical card borders (`x == 0`, `x == w - 1`)
    // so low-contrast pastel outfits are not swamped by card-frame edges.
    if w >= 6 && y1 >= 6 {
        (1, w - 1, 2, y1)
    } else {
        (0, w, 0, y1)
    }
}

fn estimate_suit_interior_bg(cap_rgb: &[u8], w: usize, h: usize, max_y: usize) -> VerticalBg {
    let (x0, x1, y0, y1) = suit_portrait_interior(w, h, max_y);
    let mid_y = (y0 + y1) / 2;
    let mut r_top = Vec::new();
    let mut g_top = Vec::new();
    let mut b_top = Vec::new();
    let mut r_bot = Vec::new();
    let mut g_bot = Vec::new();
    let mut b_bot = Vec::new();

    for y in y0..y1 {
        for x in x0..x1 {
            if (x < 4 && y >= 13) || (x >= 12 && y < 4) {
                continue;
            }
            if x == x0 || x + 1 == x1 || y == y0 {
                let o = (y * w + x) * 3;
                if y < mid_y {
                    r_top.push(cap_rgb[o]);
                    g_top.push(cap_rgb[o + 1]);
                    b_top.push(cap_rgb[o + 2]);
                } else {
                    r_bot.push(cap_rgb[o]);
                    g_bot.push(cap_rgb[o + 1]);
                    b_bot.push(cap_rgb[o + 2]);
                }
            }
        }
    }

    if r_top.len() >= 3 && r_bot.len() >= 3 {
        VerticalBg {
            top: median_rgb(&mut r_top, &mut g_top, &mut b_top),
            bot: median_rgb(&mut r_bot, &mut g_bot, &mut b_bot),
        }
    } else {
        r_top.extend_from_slice(&r_bot);
        g_top.extend_from_slice(&g_bot);
        b_top.extend_from_slice(&b_bot);
        if r_top.is_empty() {
            VerticalBg::flat(estimate_border_bg(cap_rgb, w, h))
        } else {
            VerticalBg::flat(median_rgb(&mut r_top, &mut g_top, &mut b_top))
        }
    }
}

pub(super) fn score_suit_portrait(
    cap_rgb: &[u8],
    bg_grad: VerticalBg,
    tpl_rgba: &[u8],
    w: usize,
    h: usize,
    max_y: usize,
) -> f64 {
    let (x0, x1, y0, y1) = suit_portrait_interior(w, h, max_y);
    let y_span = (y1.saturating_sub(1).saturating_sub(y0)).max(1) as f64;
    let mut sum_c = [0.0f64; 3];
    let mut sum_t = [0.0f64; 3];
    let mut sq_c = [0.0f64; 3];
    let mut sq_t = [0.0f64; 3];
    let mut dot = [0.0f64; 3];
    let mut count = 0.0f64;

    for y in y0..y1 {
        let bg = bg_grad.at((y - y0) as f64 / y_span);
        for x in x0..x1 {
            if (x < 4 && y >= 13) || (x >= 12 && y < 4) {
                continue;
            }
            let idx = y * w + x;
            let co = idx * 3;
            let to = idx * 4;
            let alpha = tpl_rgba[to + 3] as f64 / 255.0;
            let inv = 1.0 - alpha;
            let t = [
                tpl_rgba[to] as f64 * alpha + bg[0] * inv,
                tpl_rgba[to + 1] as f64 * alpha + bg[1] * inv,
                tpl_rgba[to + 2] as f64 * alpha + bg[2] * inv,
            ];
            for ch in 0..3 {
                let c = cap_rgb[co + ch] as f64;
                sum_c[ch] += c;
                sum_t[ch] += t[ch];
                sq_c[ch] += c * c;
                sq_t[ch] += t[ch] * t[ch];
                dot[ch] += c * t[ch];
            }
            count += 1.0;
        }
    }
    if count <= 1.0 {
        return 0.0;
    }

    let mut zncc = 0.0;
    for ch in 0..3 {
        let num = dot[ch] - (sum_c[ch] * sum_t[ch]) / count;
        let var_c = (sq_c[ch] - (sum_c[ch] * sum_c[ch]) / count).max(0.0);
        let var_t = (sq_t[ch] - (sum_t[ch] * sum_t[ch]) / count).max(0.0);
        let den = (var_c * var_t).sqrt();
        if den > 1e-6 {
            zncc += num / den;
        }
    }
    zncc / 3.0
}

pub(super) fn match_suit_portrait(
    bgr: &BgrImage,
    rx: f64,
    ry: f64,
    rw: f64,
    rh: f64,
    catalog: &ScanCatalog,
    max_y: usize,
) -> Option<SuitMatch> {
    match_suit_portrait_filtered(bgr, rx, ry, rw, rh, catalog, max_y, None)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn match_suit_portrait_filtered(
    bgr: &BgrImage,
    rx: f64,
    ry: f64,
    rw: f64,
    rh: f64,
    catalog: &ScanCatalog,
    max_y: usize,
    allowed_classes: Option<&[u8]>,
) -> Option<SuitMatch> {
    if catalog.suits.is_empty() {
        return None;
    }
    let cap_rgb = downsample_bgr_to_rgb(bgr, rx, ry, rw, rh, catalog.suit_w, catalog.suit_h);
    let bg = estimate_suit_interior_bg(&cap_rgb, catalog.suit_w, catalog.suit_h, max_y);
    let mut best_idx: Option<usize> = None;
    let mut best_score = f64::NEG_INFINITY;
    let mut second_score = f64::NEG_INFINITY;

    for (idx, suit) in catalog.suits.iter().enumerate() {
        if let Some(classes) = allowed_classes
            && !classes.contains(&suit.classification)
        {
            continue;
        }
        let s = score_suit_portrait(
            &cap_rgb,
            bg,
            &suit.portrait,
            catalog.suit_w,
            catalog.suit_h,
            max_y,
        );
        if s > best_score {
            second_score = best_score;
            best_score = s;
            best_idx = Some(idx);
        } else if s > second_score {
            second_score = s;
        }
    }

    let best_idx = best_idx?;
    let margin = if second_score.is_finite() {
        best_score - second_score
    } else {
        best_score
    };
    Some(SuitMatch {
        suit_index: best_idx,
        obfs_id: catalog.suits[best_idx].obfs_id,
        score: best_score,
        margin,
    })
}

/// Detect the central '?' placeholder inside a suit crafting component icon box.
pub(super) fn score_make_question(
    bgr: &BgrImage,
    rx: f64,
    ry: f64,
    rw: f64,
    rh: f64,
    catalog: &ScanCatalog,
) -> f64 {
    let rgb = downsample_bgr_to_rgb(bgr, rx, ry, rw, rh, catalog.q_w, catalog.q_h);
    let mut gray = Vec::with_capacity(catalog.q_w * catalog.q_h);
    for px in rgb.as_chunks::<3>().0 {
        let l = (0.299 * px[0] as f64 + 0.587 * px[1] as f64 + 0.114 * px[2] as f64)
            .round()
            .clamp(0.0, 255.0) as u8;
        gray.push(l);
    }
    zncc_u8(&gray, &catalog.make_question)
}

pub(super) fn is_suit_detail_panel(
    bgr: &BgrImage,
    ui: &UiTransform,
    catalog: &ScanCatalog,
) -> bool {
    // On the main Sketches screen, the left sidebar shows 4..=7 category tabs (above `y ~= 970`)
    // and `x = 112..324` at `center_dy` is empty sidebar backdrop, whereas row 7/8 column-0 suit
    // cards (`x = 344..568`) overlap the right half of `[116..564, 115 + center_dy..773 + center_dy]`.
    if ui.center_dy >= 400.0 && count_visible_tabs(bgr, ui) >= 4 {
        return false;
    }
    let left_half = region_texture_stats(bgr, ui, 112.0, 130.0 + ui.center_dy, 212.0, 625.0);
    if left_half.std < 10.0 || left_half.hgrad < 1.6 {
        return false;
    }
    if ui.center_dy >= 400.0 && find_suit_list_slot(bgr, ui, catalog).0.is_some() {
        return false;
    }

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

/// Probe up to the first 6 cards on row 0 so a tiny/thin item in col 0 never misclassifies the tab.
pub(super) fn detect_dress_pool(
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
pub(super) fn find_suit_list_slot(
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
pub(super) fn is_suit_card_done(
    bgr: &BgrImage,
    ui: &UiTransform,
    card_x: f64,
    card_y: f64,
) -> bool {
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

/// Lock vertical row phase to the outfit banner top drop (`dy = 353.8`) + card bottom rise (`dy = 391.8`).
pub(super) fn refine_suit_list_phase(
    bgr: &BgrImage,
    ui: &UiTransform,
    x0: f64,
    row_ys: &[f64],
) -> f64 {
    if row_ys.is_empty() || bgr.width() == 0 || bgr.height() == 0 {
        return 0.0;
    }
    refine_phase_offset(6, 12.0, |delta| {
        let mut sum = 0.0;
        let mut n = 0usize;
        for &ry in row_ys {
            for col in 0..SUIT_LIST_COLS {
                let cx = x0 + col as f64 * SUIT_LIST_COL_STEP;
                let y1 = ry + delta + 353.8;
                let y2 = ry + delta + 391.8;
                if y1 - 3.0 < 0.0 || y2 + 3.0 >= ui.design_h {
                    continue;
                }
                let mut dx = 60.0;
                while dx <= 240.0 {
                    sum += (sample_luma_design(bgr, ui, cx + dx, y1 - 2.5)
                        - sample_luma_design(bgr, ui, cx + dx, y1 + 2.5))
                        + (sample_luma_design(bgr, ui, cx + dx, y2 + 2.5)
                            - sample_luma_design(bgr, ui, cx + dx, y2 - 2.5));
                    n += 1;
                    dx += 24.0;
                }
            }
        }
        if n > 0 { sum / n as f64 } else { 0.0 }
    })
}

/// Lock vertical row phase to the single-item card bottom drop-shadow edge (`dy = 296.0`).
pub(super) fn refine_dress_phase(bgr: &BgrImage, ui: &UiTransform, x0: f64, row_ys: &[f64]) -> f64 {
    if row_ys.is_empty() || bgr.width() == 0 || bgr.height() == 0 {
        return 0.0;
    }
    refine_phase_offset(6, 12.0, |delta| {
        let mut sum = 0.0;
        let mut n = 0usize;
        for &ry in row_ys {
            for col in 0..DRESS_COLS {
                let cx = x0 + col as f64 * DRESS_COL_STEP;
                let y = ry + delta + 296.0;
                if y - 3.0 < 0.0 || y + 3.0 >= ui.design_h {
                    continue;
                }
                let mut dx = 80.0;
                while dx <= 220.0 {
                    sum += sample_luma_design(bgr, ui, cx + dx, y - 2.5)
                        - sample_luma_design(bgr, ui, cx + dx, y + 2.5);
                    n += 1;
                    dx += 20.0;
                }
            }
        }
        if n > 0 { sum / n as f64 } else { 0.0 }
    })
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

    #[test]
    fn detect_dress_quality_classifies_rarity_ribbons_and_rejects_parchment() {
        let ui = UiTransform::new(960, 2000);
        let w = ui.width as usize;
        let h = ui.height as usize;

        let make_card = |ribbon_rgb: [u8; 3]| -> BgrImage {
            let mut raw = vec![0u8; w * h * 3];
            for y in 0..h {
                let dy = y as f64 / ui.scale;
                let rgb = if (379.0..=388.0).contains(&dy) {
                    ribbon_rgb
                } else {
                    [220, 205, 185]
                };
                for x in 0..w {
                    let o = (y * w + x) * 3;
                    raw[o] = rgb[2];
                    raw[o + 1] = rgb[1];
                    raw[o + 2] = rgb[0];
                }
            }
            BgrImage::from_raw(w, h, raw)
        };

        assert_eq!(
            detect_dress_quality(&make_card([244, 166, 176]), &ui, 303.0, 100.0),
            Some(5)
        );
        assert_eq!(
            detect_dress_quality(&make_card([194, 171, 205]), &ui, 303.0, 100.0),
            Some(4)
        );
        assert_eq!(
            detect_dress_quality(&make_card([180, 196, 212]), &ui, 303.0, 100.0),
            Some(3)
        );
        assert_eq!(
            detect_dress_quality(&make_card([206, 168, 132]), &ui, 303.0, 100.0),
            Some(2)
        );
        assert_eq!(
            detect_dress_quality(&make_card([220, 205, 185]), &ui, 303.0, 100.0),
            None
        );
    }

    #[test]
    fn suit_portrait_interior_ignores_arch_and_frame_borders() {
        let (pw, ph) = (16usize, 24usize);
        let mut pcap = vec![205u8; pw * ph * 3];
        for y in 0..ph {
            for x in 0..pw {
                let o = (y * pw + x) * 3;
                if y < 2 {
                    pcap[o] = 140;
                    pcap[o + 1] = 130;
                    pcap[o + 2] = 120;
                } else if x == 0 || x == pw - 1 {
                    pcap[o] = 235;
                    pcap[o + 1] = 232;
                    pcap[o + 2] = 225;
                }
            }
        }
        let mut ptpl = vec![0u8; pw * ph * 4];
        for y in 4..17 {
            for x in 5..11 {
                let co = (y * pw + x) * 3;
                pcap[co] = 222;
                pcap[co + 1] = 216;
                pcap[co + 2] = 214;
                let to = (y * pw + x) * 4;
                ptpl[to] = 222;
                ptpl[to + 1] = 216;
                ptpl[to + 2] = 214;
                ptpl[to + 3] = 255;
            }
        }
        let pbg = estimate_suit_interior_bg(&pcap, pw, ph, 17);
        let ps = score_suit_portrait(&pcap, pbg, &ptpl, pw, ph, 17);
        assert!(
            ps > 0.99,
            "pastel portrait with arch/borders should score > 0.99, got {ps:.3}"
        );
    }

    #[test]
    fn nine_row_suit_grid_overlapping_center_dy_is_not_detail_panel() {
        let Ok(catalog) = crate::features::catalog::load() else {
            return;
        };
        let Some(suit) = catalog.suits.iter().find(|s| s.classification == 3) else {
            return;
        };

        let ui = UiTransform::new(960, 3840);
        let (w, h) = (ui.width as usize, ui.height as usize);
        let mut grid_buf = vec![130u8; w * h * 3];
        for k in 0..7 {
            paint_tab_label(&mut grid_buf, w, &ui, k, k == 3);
        }

        // Paint suit portrait into row 7 col 0 (`x = 388..612, y = 3295..3624`) and row 8 col 0
        // (`y = 3751..4080`), which overlap `[116..564, 3415..4073]` on the 9-row Stylish grid.
        let paint_portrait = |buf: &mut [u8], dx: f64, dy: f64, dw: f64, dh: f64| {
            let px0 = ui.px(dx).round() as usize;
            let py0 = ui.py(dy).round() as usize;
            let pw = (ui.px(dw).round() as usize).max(1);
            let ph = (ui.py(dh).round() as usize).max(1);
            for py in 0..ph {
                let ty = (py * catalog.suit_h / ph).min(catalog.suit_h - 1);
                for px in 0..pw {
                    let tx = (px * catalog.suit_w / pw).min(catalog.suit_w - 1);
                    let ti = (ty * catalog.suit_w + tx) * 4;
                    let a = suit.portrait[ti + 3] as u32;
                    let bg = 225u32;
                    let r = ((suit.portrait[ti] as u32 * a + bg * (255 - a)) / 255) as u8;
                    let g = ((suit.portrait[ti + 1] as u32 * a + bg * (255 - a)) / 255) as u8;
                    let b = ((suit.portrait[ti + 2] as u32 * a + bg * (255 - a)) / 255) as u8;
                    let iy = py0 + py;
                    let ix = px0 + px;
                    if iy < h && ix < w {
                        let o = (iy * w + ix) * 3;
                        buf[o..o + 3].copy_from_slice(&[b, g, r]);
                    }
                }
            }
        };

        for row in [0usize, 7, 8] {
            let ry = SUIT_CARD_Y0 + row as f64 * SUIT_LIST_ROW_STEP + SUIT_PORTRAIT_DY;
            paint_portrait(&mut grid_buf, SUIT_LIST_X0, ry, SUIT_LIST_W, SUIT_LIST_H);
        }
        let grid_img = BgrImage::from_raw(w, h, grid_buf);
        assert!(
            !is_suit_detail_panel(&grid_img, &ui, &catalog),
            "9-row suit grid must never be misclassified as suit detail panel"
        );

        // True detail panel: no sidebar tabs, no row-0 suit grid, full 448x658 centered portrait.
        let mut detail_buf = vec![96u8; w * h * 3];
        paint_portrait(&mut detail_buf, 116.0, 115.0 + ui.center_dy, 448.0, 658.0);
        let detail_img = BgrImage::from_raw(w, h, detail_buf);
        assert!(
            is_suit_detail_panel(&detail_img, &ui, &catalog),
            "real centered suit detail portrait must be recognized"
        );
    }
}
