use crate::features::catalog::{CourseBookEntry, CourseThemeEntry, ScanCatalog};
use crate::features::scan::modes::courses::layout::{
    BOOK1_BADGE_BOXES, CARD_TILT_SIN, DIGIT_H_DESIGN, DIGIT_OFF_X, DIGIT_OFF_Y, DIGIT_W_DESIGN,
    INTER_COLUMN_GUTTER_X, SCRAPBOOK_X0, SCRAPBOOK_X1, SPECIAL_CARD_CENTERS,
    STAGE_DOT_PITCH_DESIGN, STORY_NUM_X0, STORY_NUM_X1, TOP_BAR_W, TOP_BAR_X0, TOP_BAR_Y0,
    TOP_BAR_Y1, badge_icon_geometry, column_origin_x, viewport_bottom, viewport_top,
};
use crate::features::scan::modes::courses::percent::{entrance_pill_box, read_theme_badge_percent};
use crate::features::scan::shared::UiTransform;
use crate::features::scan::shared::matcher::{IconBounds, estimate_region_vertical_bg, score_icon};
use crate::features::scan::shared::visual::region_texture_stats;
use crate::vision::BgrImage;
use crate::vision::ops::{downsample_bgr_to_rgb, zncc_u8};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BadgeLockState {
    Unlocked,
    Locked,
    Uncertain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PillKind {
    ClaimableGreen,
    InProgressCoral,
}

#[derive(Debug, Clone)]
pub(super) struct CardVisualState {
    pub has_checkmark: bool,
    pub has_reward_pin: bool,
    pub pill: Option<PillKind>,
    /// Best 1-based active stage dot `k` and confidence indexed by `total_stage` (`2..=6`).
    pub active_dot_by_total: [Option<(u8, f64)>; 7],
}

impl CardVisualState {
    /// A matched completion stamp rules out an unclaimed stage, even under corner decorations.
    #[inline]
    pub(super) fn has_unclaimed_reward(&self) -> bool {
        !self.has_checkmark && self.has_reward_pin && self.pill != Some(PillKind::InProgressCoral)
    }
}

#[derive(Debug, Clone)]
pub(super) struct DetectedCard {
    pub column: u8,
    pub y_banner: f64,
    pub digit_scores: [[f64; 10]; 3],
    pub state: CardVisualState,
}

#[inline]
fn sample_rgb_design(bgr: &BgrImage, ui: &UiTransform, dx: f64, dy: f64) -> [u8; 3] {
    let sw = bgr.width() as i32;
    let sh = bgr.height() as i32;
    if sw <= 0 || sh <= 0 {
        return [0, 0, 0];
    }
    let ix = (ui.px(dx).round() as i32).clamp(0, sw - 1) as usize;
    let iy = (ui.py(dy).round() as i32).clamp(0, sh - 1) as usize;
    let data = bgr.as_bytes();
    let o = (iy * bgr.width() + ix) * 3;
    [data[o + 2], data[o + 1], data[o]]
}

#[inline]
fn luma(rgb: [u8; 3]) -> f64 {
    0.299 * rgb[0] as f64 + 0.587 * rgb[1] as f64 + 0.114 * rgb[2] as f64
}

#[inline]
fn luma_f64(rgb: [f64; 3]) -> f64 {
    0.299 * rgb[0] + 0.587 * rgb[1] + 0.114 * rgb[2]
}

#[inline]
fn is_cream_paper(rgb: [u8; 3]) -> bool {
    let [r, g, b] = rgb;
    let l = luma(rgb);
    let max_c = r.max(g).max(b);
    let min_c = r.min(g).min(b);
    l >= 180.0 && (max_c - min_c) <= 98 && r as i32 >= b as i32 - 16 && g as i32 >= b as i32 - 12
}

#[inline]
fn is_frame_paper(rgb: [u8; 3], frame_paper: [f64; 3]) -> bool {
    let fp_l = luma_f64(frame_paper);
    let scale = (fp_l / 240.0).clamp(0.65, 1.0);
    let l = luma(rgb);
    let dr = (rgb[0] as f64 - frame_paper[0]).abs();
    let dg = (rgb[1] as f64 - frame_paper[1]).abs();
    let db = (rgb[2] as f64 - frame_paper[2]).abs();
    l >= fp_l * 0.82 && dr <= 42.0 * scale && dg <= 44.0 * scale && db <= 64.0 * scale
}

#[inline]
fn matches_card_paper(rgb: [u8; 3], paper: [f64; 3]) -> bool {
    let paper_l = luma_f64(paper);
    let scale = (paper_l / 240.0).clamp(0.65, 1.0);
    let l = luma(rgb);
    let dr = (rgb[0] as f64 - paper[0]).abs();
    let dg = (rgb[1] as f64 - paper[1]).abs();
    let db = (rgb[2] as f64 - paper[2]).abs();
    let rb_diff = ((rgb[0] as f64 - rgb[2] as f64) - (paper[0] - paper[2])).abs();
    (l - paper_l).abs() <= 16.0 * scale
        && dr <= 16.0 * scale
        && dg <= 16.0 * scale
        && db <= 14.0 * scale
        && rb_diff <= 14.0 * scale
}

/// Fraction of bright scrapbook paper pixels inside a design-space band.
fn scrapbook_paper_fraction(bgr: &BgrImage, ui: &UiTransform, y0: f64, y1: f64) -> f64 {
    if bgr.is_empty() || y1 <= y0 {
        return 0.0;
    }
    let mut hits = 0usize;
    let mut total = 0usize;
    let mut y = y0;
    while y < y1 {
        let mut x = SCRAPBOOK_X0 + 60.0;
        while x < SCRAPBOOK_X1 - 60.0 {
            if is_cream_paper(sample_rgb_design(bgr, ui, x, y)) {
                hits += 1;
            }
            total += 1;
            x += 32.0;
        }
        y += 24.0;
    }
    if total == 0 {
        0.0
    } else {
        hits as f64 / total as f64
    }
}

/// Detect whether the frame shows a theme scrapbook detail screen.
/// Unlike the course entrance screen, the scrapbook paper spans the vertical list viewport
/// across top, middle, and bottom bands.
pub(super) fn is_detail_screen(bgr: &BgrImage, ui: &UiTransform) -> bool {
    if bgr.is_empty() {
        return false;
    }
    let top_y0 = viewport_top(ui) + 40.0;
    let bot_y1 = viewport_bottom(ui) - 40.0;
    let top_frac = scrapbook_paper_fraction(bgr, ui, top_y0, (top_y0 + 980.0).min(bot_y1));
    let mid_frac = scrapbook_paper_fraction(bgr, ui, ui.design_h * 0.42, ui.design_h * 0.58);
    let bot_frac = scrapbook_paper_fraction(bgr, ui, (bot_y1 - 1080.0).max(top_y0), bot_y1);
    let bands_ok = [top_frac >= 0.22, mid_frac >= 0.22, bot_frac >= 0.22]
        .into_iter()
        .filter(|&b| b)
        .count();
    let avg = (top_frac + mid_frac + bot_frac) / 3.0;
    bands_ok >= 2 && avg >= 0.28
}

/// Verify the course entrance screen is currently visible.
pub(super) fn is_entrance_screen(bgr: &BgrImage, ui: &UiTransform) -> bool {
    if bgr.is_empty() || is_detail_screen(bgr, ui) {
        return false;
    }
    let top_tabs = region_texture_stats(
        bgr,
        ui,
        TOP_BAR_X0,
        TOP_BAR_Y0,
        TOP_BAR_W,
        TOP_BAR_Y1 - TOP_BAR_Y0,
    );
    let back_btn = region_texture_stats(bgr, ui, 20.0, 4.0, 96.0, 92.0);
    let center_band = region_texture_stats(bgr, ui, 240.0, ui.center_dy + 120.0, 1480.0, 840.0);
    top_tabs.std >= 8.0 && top_tabs.hgrad >= 1.4 && back_btn.std >= 10.0 && center_band.std >= 16.0
}

/// Distinguish the two-card special tab (two centered book cards, no right-arc badges)
/// from the five-badge province tabs (five right-arc theme badges including top-right slot 4).
pub(super) fn is_special_tab(bgr: &BgrImage, ui: &UiTransform) -> bool {
    if bgr.is_empty() {
        return false;
    }
    let [sx0, sy0, sx1, sy1] = BOOK1_BADGE_BOXES[4];
    let slot4 = region_texture_stats(
        bgr,
        ui,
        sx0 + ui.center_dx + 20.0,
        sy0 + ui.center_dy + 20.0,
        (sx1 - sx0) - 40.0,
        (sy1 - sy0) - 40.0,
    );
    let (c0x, c0y) = SPECIAL_CARD_CENTERS[0];
    let (c1x, c1y) = SPECIAL_CARD_CENTERS[1];
    let left_card = region_texture_stats(
        bgr,
        ui,
        c0x + ui.center_dx - 120.0,
        c0y + ui.center_dy - 120.0,
        240.0,
        240.0,
    );
    let right_card = region_texture_stats(
        bgr,
        ui,
        c1x + ui.center_dx - 120.0,
        c1y + ui.center_dy - 120.0,
        240.0,
        240.0,
    );
    let cards_present = left_card.std >= 20.0
        && left_card.hgrad >= 3.0
        && right_card.std >= 20.0
        && right_card.hgrad >= 3.0;
    let slot4_absent = slot4.std < 18.0 || slot4.hgrad < 3.2;
    cards_present && slot4_absent
}

/// Score a theme's entrance badge icon against its catalog RGBA icon with small position tolerance.
pub(super) fn score_theme_badge_icon(
    bgr: &BgrImage,
    ui: &UiTransform,
    catalog: &ScanCatalog,
    book: &CourseBookEntry,
    theme: &CourseThemeEntry,
) -> f64 {
    let sz = catalog.icon_sz;
    if bgr.is_empty() || sz < 8 || theme.icon_idx >= catalog.icon_pool.len() {
        return 0.0;
    }

    let is_special = book.themes.len() == 1;
    let (cx, cy, side) = badge_icon_geometry(
        book.ach_id,
        is_special,
        theme.slot_index,
        book.special_index,
    );
    let tpl = &catalog.icon_pool[theme.icon_idx];
    let bounds = if !is_special && book.ach_id == 1 {
        // Stay strictly inside the circular medallion so outer corners cannot correlate across slots.
        IconBounds::new(4, sz - 4, 4, sz - 4)
    } else {
        IconBounds::new(2, sz - 2, 2, sz - 2)
    };

    let mut best = f64::NEG_INFINITY;
    for dy in [-5.0, 0.0, 5.0] {
        for dx in [-5.0, 0.0, 5.0] {
            let x0 = ui.px(cx + ui.center_dx + dx - side * 0.5);
            let y0 = ui.py(cy + ui.center_dy + dy - side * 0.5);
            let rgb = downsample_bgr_to_rgb(bgr, x0, y0, ui.px(side), ui.py(side), sz, sz);
            let bg = estimate_region_vertical_bg(&rgb, sz, 1, sz - 1, 1, sz - 1);
            let s = score_icon(&rgb, bg, tpl, sz, bounds, 0.0);
            if s > best {
                best = s;
            }
        }
    }
    best.max(0.0)
}

/// Identify which catalog `tab_index` is currently displayed on the entrance screen directly from
/// the visible theme icons and page layout, independent of language or top-tab width/count.
pub(super) fn identify_active_entrance_tab(
    bgr: &BgrImage,
    ui: &UiTransform,
    catalog: &ScanCatalog,
) -> Option<(u8, f64)> {
    if bgr.is_empty() || catalog.course_books.is_empty() {
        return None;
    }

    let special_layout = is_special_tab(bgr, ui);
    let mut tab_indices: Vec<u8> = catalog.course_books.iter().map(|b| b.tab_index).collect();
    tab_indices.sort_unstable();
    tab_indices.dedup();

    let mut best_tab: Option<(u8, f64)> = None;
    let mut runner_up = 0.0f64;

    for tab_idx in tab_indices {
        let books: Vec<&CourseBookEntry> = catalog
            .course_books
            .iter()
            .filter(|b| b.tab_index == tab_idx)
            .collect();
        let tab_is_special = books.iter().all(|b| b.themes.len() == 1);

        let mut slot_scores: Vec<f64> = books
            .iter()
            .flat_map(|b| {
                b.themes
                    .iter()
                    .map(move |th| score_theme_badge_icon(bgr, ui, catalog, b, th))
            })
            .collect();
        slot_scores.sort_by(|a, b| b.total_cmp(a));
        let top1 = slot_scores.first().copied().unwrap_or(0.0);
        let top2 = slot_scores.get(1).copied().unwrap_or(top1);
        // Score every tab uniformly from its distinct catalog theme icons (special cards sit at
        // `(725, 519)` / `(1255, 519)`, disjoint from all 5 right-arc badge slots).
        let layout_bonus = if tab_is_special == special_layout {
            0.05
        } else {
            0.0
        };
        let combined = top1 * 0.70 + top2 * 0.30 + layout_bonus;

        if best_tab.is_none_or(|(_, prev)| combined > prev) {
            if let Some((_, prev)) = best_tab {
                runner_up = runner_up.max(prev);
            }
            best_tab = Some((tab_idx, combined));
        } else {
            runner_up = runner_up.max(combined);
        }
    }

    let (tab_idx, score) = best_tab?;
    (score >= 0.44 && score - runner_up >= 0.10).then_some((tab_idx, score))
}

/// Classify whether a theme badge on the active entrance page is visibly unlocked or locked,
/// preventing dropped clicks from silently skipping unlocked themes.
pub(super) fn classify_theme_badge_lock(
    bgr: &BgrImage,
    ui: &UiTransform,
    catalog: &ScanCatalog,
    book: &CourseBookEntry,
    theme: &CourseThemeEntry,
) -> (BadgeLockState, f64) {
    let icon_score = score_theme_badge_icon(bgr, ui, catalog, book, theme);
    if book.themes.len() == 1 {
        // Special-tab book cards keep the same artwork when locked and reject clicks via a toast.
        return (BadgeLockState::Uncertain, icon_score);
    }

    let (cx, cy, _) = badge_icon_geometry(book.ach_id, false, theme.slot_index, book.special_index);

    if book.ach_id >= 4
        && let Some([px0, py0, px1, py1]) =
            entrance_pill_box(book.ach_id, false, theme.slot_index, book.special_index)
    {
        // Books 4+ display a yellow-gold `NN%` progress pill on unlocked badges and collapse it
        // when locked (exposing the underlying parchment map background while keeping the icon).
        let pct_hit = read_theme_badge_percent(bgr, ui, catalog, book, theme);
        let mut yellow_hits = 0usize;
        let mut n = 0usize;
        let mut y = py0 + 14.0;
        while y < py1 - 12.0 {
            let mut x = px0 + 8.0;
            while x < px1 - 8.0 {
                let [r, g, b] = sample_rgb_design(bgr, ui, x + ui.center_dx, y + ui.center_dy);
                if r >= 200 && r as i32 - b as i32 >= 75 && g as i32 - b as i32 >= 45 {
                    yellow_hits += 1;
                }
                n += 1;
                x += 4.0;
            }
            y += 4.0;
        }
        let yellow_frac = yellow_hits as f64 / n.max(1) as f64;
        if pct_hit.is_some() || (icon_score >= 0.48 && yellow_frac >= 0.55) {
            return (BadgeLockState::Unlocked, icon_score);
        }
        // Require the badge icon itself to be settled/loaded (`>= 0.45`) before declaring Locked,
        // so a staggered slot-4 badge still fading in (`icon_score < 0.45`) stays Uncertain.
        if icon_score >= 0.45 && pct_hit.is_none() && yellow_frac <= 0.30 {
            return (BadgeLockState::Locked, icon_score);
        }
        return (BadgeLockState::Uncertain, icon_score);
    }

    // Book 1 replaces locked badges with a dark-teal tinted silhouette and a horizontal lock bar.
    let mut r_sum = 0.0;
    let mut b_sum = 0.0;
    let mut lum_sum = 0.0;
    let mut n = 0usize;
    for dy in [-48.0, -32.0, 32.0, 48.0] {
        for dx in [-48.0, -24.0, 0.0, 24.0, 48.0] {
            let rgb = sample_rgb_design(bgr, ui, cx + ui.center_dx + dx, cy + ui.center_dy + dy);
            r_sum += rgb[0] as f64;
            b_sum += rgb[2] as f64;
            lum_sum += luma(rgb);
            n += 1;
        }
    }
    let nf = n.max(1) as f64;
    let mean_lum = lum_sum / nf;
    let teal_bias = (b_sum - r_sum) / nf;

    if mean_lum < 108.0 && teal_bias >= 4.0 {
        // Even slot 4 shares its grayscale artwork with the dark-teal locked silhouette, so the
        // crushed luminance and positive blue-over-red tint uniquely identify locked badges.
        (BadgeLockState::Locked, icon_score)
    } else if icon_score >= 0.56 && mean_lum >= 122.0 && teal_bias < 4.0 {
        (BadgeLockState::Unlocked, icon_score)
    } else {
        (BadgeLockState::Uncertain, icon_score)
    }
}

/// Detect story section header `(y_top, confidence)` pairs (in design units) inside the scrapbook list.
/// Every story begins with a full-width colored section header bar (~60-85 design px tall) spanning
/// continuously across the left column, inter-column gutter (`x = 1205..1270`), and right column,
/// paired with a circular `01..NN` story-number badge at its left end.
pub(super) fn detect_story_headers(bgr: &BgrImage, ui: &UiTransform) -> Vec<(f64, f64)> {
    if bgr.is_empty() {
        return Vec::new();
    }
    let step = 4.0;
    let min_y = viewport_top(ui);
    let max_y = viewport_bottom(ui);
    if max_y <= min_y + 80.0 {
        return Vec::new();
    }

    let is_header_bar_pixel = |rgb: [u8; 3]| -> bool {
        if is_cream_paper(rgb) {
            return false;
        }
        let l = luma(rgb);
        let sat = rgb[0].max(rgb[1]).max(rgb[2]) - rgb[0].min(rgb[1]).min(rgb[2]);
        (42.0..=188.0).contains(&l) && (l <= 176.0 || sat >= 24)
    };

    // Sample left, inter-column gutter, and right bands per row.
    // Task cards never cross the inter-column gutter (`1205..1270`), whereas story header bars
    // span continuously across `~695..1565`.
    let mut rows: Vec<(f64, f64, f64, f64, f64)> = Vec::new();
    let mut y = min_y;
    while y < max_y {
        let mut left_hits = 0usize;
        let mut left_n = 0usize;
        let mut x = 800.0;
        while x <= 1148.0 {
            if is_header_bar_pixel(sample_rgb_design(bgr, ui, x, y)) {
                left_hits += 1;
            }
            left_n += 1;
            x += 24.0;
        }

        let mut gutter_hits = 0usize;
        let mut gutter_paper = 0usize;
        let mut gutter_n = 0usize;
        for gx in [1206.0, 1222.0, 1238.0, 1254.0, 1270.0] {
            let rgb = sample_rgb_design(bgr, ui, gx, y);
            if is_header_bar_pixel(rgb) {
                gutter_hits += 1;
            } else if is_cream_paper(rgb) {
                gutter_paper += 1;
            }
            gutter_n += 1;
        }

        let mut right_hits = 0usize;
        let mut right_paper = 0usize;
        let mut right_n = 0usize;
        let mut rx = 1304.0;
        while rx <= 1520.0 {
            let rgb = sample_rgb_design(bgr, ui, rx, y);
            if is_header_bar_pixel(rgb) {
                right_hits += 1;
            } else if is_cream_paper(rgb) {
                right_paper += 1;
            }
            right_n += 1;
            rx += 24.0;
        }

        let lf = left_hits as f64 / left_n.max(1) as f64;
        let gf = gutter_hits as f64 / gutter_n.max(1) as f64;
        let rf = right_hits as f64 / right_n.max(1) as f64;
        let pf = (gutter_paper + right_paper) as f64 / (gutter_n + right_n).max(1) as f64;
        rows.push((y, lf, gf, rf, pf));
        y += step;
    }

    let mut candidates: Vec<(f64, f64)> = Vec::new();
    let mut run_start: Option<usize> = None;
    for i in 0..=rows.len() {
        let is_bar = i < rows.len() && rows[i].1 >= 0.40 && rows[i].2 >= 0.60 && rows[i].3 >= 0.48;
        if is_bar {
            if run_start.is_none() {
                run_start = Some(i);
            }
        } else if let Some(s) = run_start.take() {
            let y_top = rows[s].0;
            let y_bot = rows[i - 1].0 + step;
            let h = y_bot - y_top;
            if !(36.0..=126.0).contains(&h) {
                continue;
            }

            // Confirm bright background/story paper exists below the header bar (and above it when not clipped at top).
            let below_end = (i + 14).min(rows.len());
            let below_start = (i + 2).min(below_end);
            let below_paper = if below_end > below_start {
                rows[below_start..below_end]
                    .iter()
                    .map(|r| r.4)
                    .sum::<f64>()
                    / (below_end - below_start) as f64
            } else {
                0.0
            };
            if below_paper < 0.40 {
                continue;
            }

            if s >= 6 {
                let above_start = s.saturating_sub(12);
                let above_end = s.saturating_sub(2);
                let above_paper = rows[above_start..above_end]
                    .iter()
                    .map(|r| r.4)
                    .sum::<f64>()
                    / (above_end - above_start).max(1) as f64;
                if above_paper < 0.30 {
                    continue;
                }
            }

            // Corroborate with the circular story-number badge (`01..NN`) at the left end of the header.
            let y_mid = (y_top + y_bot) * 0.5;
            let badge_y = (y_mid - 68.0).max(min_y);
            let badge = region_texture_stats(
                bgr,
                ui,
                STORY_NUM_X0,
                badge_y,
                STORY_NUM_X1 - STORY_NUM_X0,
                136.0,
            );
            if badge.std < 12.0 || badge.hgrad < 1.8 {
                continue;
            }

            let bar_density: f64 = rows[s..i]
                .iter()
                .map(|r| (r.1 + r.2 + r.3) / 3.0)
                .sum::<f64>()
                / (i - s) as f64;
            let conf = bar_density + below_paper * 0.5 + (badge.std / 80.0).min(0.6);
            candidates.push((y_top, conf));
        }
    }

    // Non-maximum suppression: consecutive stories are always > 340 design px apart.
    candidates.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut kept: Vec<(f64, f64)> = Vec::new();
    for (cy, conf) in candidates {
        if kept.iter().all(|&(other, _)| (other - cy).abs() >= 340.0) {
            kept.push((cy, conf));
        }
    }
    kept.sort_by(|a, b| a.0.total_cmp(&b.0));
    kept
}

/// Extract dark-stroke ink intensity (`0..=255`) from a digit box and compute ZNCC against all 10
/// digit templates in `catalog.course_digits[digit_family]`.
fn score_digit_patch(
    bgr: &BgrImage,
    ui: &UiTransform,
    (dx, dy): (f64, f64),
    y_banner: f64,
    templates: &[Vec<u8>; 10],
    (tw, th): (usize, usize),
) -> [f64; 10] {
    let rgb = downsample_bgr_to_rgb(
        bgr,
        ui.px(dx),
        ui.py(dy),
        ui.px(DIGIT_W_DESIGN),
        ui.py(DIGIT_H_DESIGN),
        tw,
        th,
    );
    let n = tw * th;
    let valid_rows = (((y_banner - 1.0 - dy) / DIGIT_H_DESIGN * th as f64).floor() as isize)
        .clamp(0, th as isize) as usize;
    let valid_n = valid_rows * tw;
    if valid_rows < th / 2 {
        return [0.0; 10];
    }

    let mut lumas = Vec::with_capacity(n);
    for px in rgb.as_chunks::<3>().0 {
        lumas.push(0.299 * px[0] as f64 + 0.587 * px[1] as f64 + 0.114 * px[2] as f64);
    }
    let mut sorted = lumas[..valid_n].to_vec();
    sorted.sort_by(f64::total_cmp);
    let bg = sorted[(valid_n * 85 / 100).min(valid_n.saturating_sub(1))];
    // Fill any clipped bottom rows overlapping the card title banner (`y >= y_banner`) with paper `bg`.
    for slot in &mut lumas[valid_n..] {
        *slot = bg;
    }

    let mut ink = Vec::with_capacity(n);
    let mut sum_c = 0.0;
    let mut sq_c = 0.0;
    let mut max_ink = 0.0f64;
    for l in lumas {
        let v = (bg - l).clamp(0.0, 255.0);
        ink.push(v);
        sum_c += v;
        sq_c += v * v;
        if v > max_ink {
            max_ink = v;
        }
    }
    let nf = n as f64;
    let var_c = (sq_c - (sum_c * sum_c) / nf).max(0.0);
    if max_ink < 6.0 || var_c < 3.0 * nf {
        return [0.0; 10];
    }
    let std_c = var_c.sqrt();

    let mut scores = [0.0f64; 10];
    for (d, tpl) in templates.iter().enumerate() {
        if tpl.len() != n {
            continue;
        }
        let mut sum_t = 0.0;
        let mut sq_t = 0.0;
        let mut dot = 0.0;
        for (&c, &t_u8) in ink.iter().zip(tpl.iter()) {
            let t = t_u8 as f64;
            sum_t += t;
            sq_t += t * t;
            dot += c * t;
        }
        let var_t = (sq_t - (sum_t * sum_t) / nf).max(0.0);
        let den = std_c * var_t.sqrt();
        if den > 1e-6 {
            scores[d] = (dot - (sum_c * sum_t) / nf) / den;
        }
    }
    scores
}

/// Match the 3-digit `#NNN` stamp above a card's title banner using a shared `(dx, dy)` offset
/// so all three digits keep their exact relative geometry.
fn match_card_digits(
    bgr: &BgrImage,
    ui: &UiTransform,
    catalog: &ScanCatalog,
    col_x: f64,
    y_banner: f64,
    digit_family: u8,
) -> ([[f64; 10]; 3], f64) {
    let family = (digit_family as usize).min(catalog.course_digits.len().saturating_sub(1));
    let templates = &catalog.course_digits[family];
    let tw = catalog.course_digit_w;
    let th = catalog.course_digit_h;
    if tw == 0 || th == 0 {
        return ([[0.0; 10]; 3], 0.0);
    }

    let mut best_scores = [[0.0f64; 10]; 3];
    let mut best_total = f64::NEG_INFINITY;
    let mut best_num = 0u16;

    // Coarse-to-fine search around the nominal `#NNN` stamp anchor above `y_banner`.
    let mut best_shift = (0.0f64, 0.0f64);
    for dy_step in (-12..=12).step_by(4) {
        for dx_step in (-12..=12).step_by(4) {
            let mut s_all = [[0.0f64; 10]; 3];
            let mut sum_top = 0.0;
            let mut digits = [0u16; 3];
            for k in 0..3 {
                let sc = score_digit_patch(
                    bgr,
                    ui,
                    (
                        col_x + DIGIT_OFF_X[k] + dx_step as f64,
                        y_banner + DIGIT_OFF_Y[k] + dy_step as f64,
                    ),
                    y_banner,
                    templates,
                    (tw, th),
                );
                let (d, &val) = sc
                    .iter()
                    .enumerate()
                    .max_by(|a, b| a.1.total_cmp(b.1))
                    .unwrap();
                s_all[k] = sc;
                digits[k] = d as u16;
                sum_top += val;
            }
            // Gently prefer leading digit '0' when scores are close since per-story index < 100.
            let weighted = sum_top + s_all[0][0] * 0.12;
            if weighted > best_total {
                best_total = weighted;
                best_scores = s_all;
                best_num = digits[0] * 100 + digits[1] * 10 + digits[2];
                best_shift = (dx_step as f64, dy_step as f64);
            }
        }
    }

    // Refine around the coarse peak in 1-design-unit (1 native pixel at 1920x7680) steps.
    for dy in [-2.0, -1.0, 0.0, 1.0, 2.0] {
        for dx in [-2.0, -1.0, 0.0, 1.0, 2.0] {
            if dx == 0.0 && dy == 0.0 {
                continue;
            }
            let sx = best_shift.0 + dx;
            let sy = best_shift.1 + dy;
            let mut s_all = [[0.0f64; 10]; 3];
            let mut sum_top = 0.0;
            let mut digits = [0u16; 3];
            for k in 0..3 {
                let sc = score_digit_patch(
                    bgr,
                    ui,
                    (col_x + DIGIT_OFF_X[k] + sx, y_banner + DIGIT_OFF_Y[k] + sy),
                    y_banner,
                    templates,
                    (tw, th),
                );
                let (d, &val) = sc
                    .iter()
                    .enumerate()
                    .max_by(|a, b| a.1.total_cmp(b.1))
                    .unwrap();
                s_all[k] = sc;
                digits[k] = d as u16;
                sum_top += val;
            }
            let weighted = sum_top + s_all[0][0] * 0.12;
            if weighted > best_total {
                best_total = weighted;
                best_scores = s_all;
                best_num = digits[0] * 100 + digits[1] * 10 + digits[2];
            }
        }
    }

    let avg_conf = (best_scores[0][(best_num / 100) as usize]
        + best_scores[1][((best_num / 10) % 10) as usize]
        + best_scores[2][(best_num % 10) as usize])
        / 3.0;
    (best_scores, avg_conf)
}

/// Score how well `digit_scores` matches a catalog task's `display_index` (`1..=999`).
pub(super) fn score_display_index(digit_scores: &[[f64; 10]; 3], display_index: u16) -> f64 {
    let d0 = ((display_index / 100) % 10) as usize;
    let d1 = ((display_index / 10) % 10) as usize;
    let d2 = (display_index % 10) as usize;
    digit_scores[0][d0] + digit_scores[1][d1] + digit_scores[2][d2]
}

/// Estimate the column's rendered bright paper RGB so banner and paper segmentation adapts
/// cleanly to brightness sliders, Windows Night Light / color-temperature shifts, and HDR tone mapping.
fn estimate_column_paper_rgb(
    bgr: &BgrImage,
    ui: &UiTransform,
    col_x: f64,
    y_min: f64,
    y_max: f64,
) -> [f64; 3] {
    let x0 = col_x + 48.0;
    let x1 = (col_x + 408.0).min(ui.design_w - 4.0);
    let mut samples: Vec<(f64, [u8; 3])> = Vec::new();
    let mut y = y_min;
    while y < y_max {
        let mut x = x0;
        while x <= x1 {
            let rgb = sample_rgb_design(bgr, ui, x, y);
            let [r, g, b] = rgb;
            let l = luma(rgb);
            if l >= 115.0 && r as i32 >= b as i32 - 24 && g as i32 >= b as i32 - 18 {
                samples.push((l, rgb));
            }
            x += 48.0;
        }
        y += 32.0;
    }
    if samples.len() < 16 {
        return [244.0, 236.0, 220.0];
    }
    samples.sort_by(|a, b| a.0.total_cmp(&b.0));
    let lo = samples.len() * 72 / 100;
    let hi = (samples.len() * 90 / 100).max(lo + 1).min(samples.len());
    let band = &samples[lo..hi];
    let n = band.len() as f64;
    let mut sum = [0.0f64; 3];
    for &(_, rgb) in band {
        sum[0] += rgb[0] as f64;
        sum[1] += rgb[1] as f64;
        sum[2] += rgb[2] as f64;
    }
    [sum[0] / n, sum[1] / n, sum[2] / n]
}

struct CardBodyGeometry {
    #[cfg_attr(not(test), allow(dead_code))]
    inline_photo: bool,
    body_start_y: f64,
    paper_bottom_y: f64,
    paper_rgb: [f64; 3],
}

/// Inspect a card's body below its title banner (`y_banner_bot`) up to `max_bottom`:
/// detects whether an inline photograph sits below the title, estimates the card's own rendered
/// paper RGB, and traces the actual contiguous paper body down to its bottom edge.
fn measure_card_body(
    bgr: &BgrImage,
    ui: &UiTransform,
    col_x: f64,
    y_banner_bot: f64,
    max_bottom: f64,
    frame_paper: [f64; 3],
) -> CardBodyGeometry {
    let viewport_bot = viewport_bottom(ui);
    let limit_y = max_bottom.min(viewport_bot);

    let band_paper = |y0: f64, y1: f64| -> f64 {
        if y1 <= y0 {
            return 0.0;
        }
        let mut hits = 0usize;
        let mut total = 0usize;
        let mut y = y0;
        while y < y1 {
            let mut x = col_x + 68.0;
            while x <= (col_x + 416.0).min(ui.design_w - 4.0) {
                if is_frame_paper(sample_rgb_design(bgr, ui, x, y), frame_paper) {
                    hits += 1;
                }
                total += 1;
                x += 28.0;
            }
            y += 16.0;
        }
        if total == 0 {
            0.0
        } else {
            hits as f64 / total as f64
        }
    };

    let upper_paper = band_paper(y_banner_bot + 30.0, (y_banner_bot + 245.0).min(limit_y));
    let lower_paper = band_paper(y_banner_bot + 275.0, (y_banner_bot + 460.0).min(limit_y));
    let inline_photo = limit_y >= y_banner_bot + 350.0 && upper_paper < 0.48 && lower_paper >= 0.22;

    // Anchor `body_start_y` immediately below either the inline photograph or the title banner.
    let body_start_y = if inline_photo {
        let scan_end = (y_banner_bot + 360.0).min(limit_y);
        let mut resume_y = (y_banner_bot + 265.0).min(limit_y);
        let mut y = y_banner_bot + 235.0;
        while y < scan_end {
            let mut hits = 0usize;
            let mut total = 0usize;
            let mut x = col_x + 68.0;
            while x <= (col_x + 416.0).min(ui.design_w - 4.0) {
                if is_frame_paper(sample_rgb_design(bgr, ui, x, y), frame_paper) {
                    hits += 1;
                }
                total += 1;
                x += 24.0;
            }
            if total > 0 && hits as f64 / total as f64 >= 0.35 {
                resume_y = y;
                break;
            }
            y += 4.0;
        }
        resume_y
    } else {
        (y_banner_bot + 16.0).min(limit_y)
    };

    // Estimate the card's own rendered paper RGB from bright warm-neutral samples in its body.
    let mut rs = Vec::new();
    let mut gs = Vec::new();
    let mut bs = Vec::new();
    let paper_sample_end = (body_start_y + 220.0).min(limit_y);
    let mut y = body_start_y;
    while y < paper_sample_end {
        let mut x = col_x + 58.0;
        while x <= (col_x + 416.0).min(ui.design_w - 4.0) {
            let rgb = sample_rgb_design(bgr, ui, x, y);
            if is_frame_paper(rgb, frame_paper) {
                rs.push(rgb[0] as f64);
                gs.push(rgb[1] as f64);
                bs.push(rgb[2] as f64);
            }
            x += 18.0;
        }
        y += 12.0;
    }

    let paper_rgb = if rs.len() >= 8 {
        rs.sort_by(f64::total_cmp);
        gs.sort_by(f64::total_cmp);
        bs.sort_by(f64::total_cmp);
        let p = (rs.len() * 80 / 100).min(rs.len() - 1);
        [rs[p], gs[p], bs[p]]
    } else {
        frame_paper
    };

    // Trace contiguous card paper downward until entering the darker/warmer inter-card gap.
    // A 20-row (80 design px) gap threshold bridges across a 60 px progress pill while stopping
    // inside the ~108 px inter-card gap before adjacent cards or illustrations below.
    let trace_limit = limit_y.min(body_start_y + 620.0);
    let mut last_paper_y = body_start_y;
    let mut gap_rows = 0usize;
    let mut ty = body_start_y;
    while ty < trace_limit {
        let mut hits = 0usize;
        let mut total = 0usize;
        let mut x = col_x + 56.0;
        while x <= (col_x + 416.0).min(ui.design_w - 4.0) {
            if matches_card_paper(sample_rgb_design(bgr, ui, x, ty), paper_rgb) {
                hits += 1;
            }
            total += 1;
            x += 16.0;
        }
        let frac = if total == 0 {
            0.0
        } else {
            hits as f64 / total as f64
        };
        if frac >= 0.22 {
            last_paper_y = ty;
            gap_rows = 0;
        } else {
            gap_rows += 1;
            if gap_rows >= 20 {
                break;
            }
        }
        ty += 4.0;
    }

    let paper_bottom_y = (last_paper_y + 10.0).min(limit_y);
    CardBodyGeometry {
        inline_photo,
        body_start_y,
        paper_bottom_y,
        paper_rgb,
    }
}

// Row-major green excess, averaged in 4x4 blocks at 1360-wide capture scale.
// Each sample covers the same design-space area regardless of capture resolution.
const STAMP_W: usize = 34;
const STAMP_H: usize = 26;
const STAMP_STEP: f64 = 4.0 * 1920.0 / 1360.0;
const STAMP: &[u8; STAMP_W * STAMP_H] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/resources/courses/checkmark.gray"
));
const STAMP_MIN_SCORE: f64 = 0.65;

// Stickers can cover the lower right. Exclude those pixels from both correlation
// means and variances rather than scoring the agreement between two black fills.
const STAMP_SAMPLES: usize = 13 * STAMP_W + 13 * 14;
fn masked_stamp(src: &[u8], stride: usize) -> [u8; STAMP_SAMPLES] {
    let mut samples = [0; STAMP_SAMPLES];
    let mut offset = 0;
    for y in 0..STAMP_H {
        let n = if y < 13 { STAMP_W } else { 14 };
        samples[offset..offset + n].copy_from_slice(&src[y * stride..y * stride + n]);
        offset += n;
    }
    samples
}

fn detect_green_checkmark(
    bgr: &BgrImage,
    ui: &UiTransform,
    col_x: f64,
    body: &CardBodyGeometry,
) -> bool {
    // Search the right edge only. Leave room for the ring crossing the paper boundary.
    const WIDTH: usize = 48;
    let x0 = col_x + 232.0;
    let y0 = body.body_start_y - 16.0;
    let y1 = (body.paper_bottom_y + 28.0).min(viewport_bottom(ui));
    let height = ((y1 - y0) / STAMP_STEP).floor() as usize;
    if height < STAMP_H {
        return false;
    }

    let mut ink = Vec::with_capacity(WIDTH * height);
    for y in 0..height {
        for x in 0..WIDTH {
            let mut sum = 0u16;
            for dy in 0..4 {
                for dx in 0..4 {
                    let [r, g, b] = sample_rgb_design(
                        bgr,
                        ui,
                        x0 + (x * 4 + dx) as f64 * STAMP_STEP / 4.0,
                        y0 + (y * 4 + dy) as f64 * STAMP_STEP / 4.0,
                    );
                    sum += u16::from(g.saturating_sub(r.max(b)).min(40));
                }
            }
            ink.push(((sum * 6 + 8) / 16) as u8);
        }
    }

    let reference = masked_stamp(STAMP, STAMP_W);
    for y in 0..=height - STAMP_H {
        for x in 0..=WIDTH - STAMP_W {
            let patch = masked_stamp(&ink[y * WIDTH + x..], WIDTH);
            if zncc_u8(&patch, &reference) >= STAMP_MIN_SCORE {
                return true;
            }
        }
    }
    false
}

/// Detect the circular pink reward badge with its bright white center emblem in the card's
/// fixed reward-pin slot (`col_x + 324..444`, `y_banner - 84..+64`).
fn detect_reward_pin(
    bgr: &BgrImage,
    ui: &UiTransform,
    col_x: f64,
    y_banner: f64,
    paper: [f64; 3],
) -> bool {
    let y0 = (y_banner - 84.0).max(4.0);
    let y1 = (y_banner + 64.0).min(ui.design_h - 4.0);
    let x0 = col_x + 324.0;
    let x1 = (col_x + 444.0).min(ui.design_w - 4.0);
    if y1 <= y0 || x1 <= x0 {
        return false;
    }

    let paper_l = luma_f64(paper);
    let scale = (paper_l / 240.0).clamp(0.65, 1.0);
    let mut pink_hits = 0usize;
    let mut above_hits = 0usize;
    let mut total = 0usize;
    let mut min_px = f64::INFINITY;
    let mut max_px = f64::NEG_INFINITY;
    let mut min_py = f64::INFINITY;
    let mut max_py = f64::NEG_INFINITY;

    let mut y = y0;
    while y < y1 {
        let mut x = x0;
        while x < x1 {
            let [r, g, b] = sample_rgb_design(bgr, ui, x, y);
            if (r as f64) >= paper_l * 0.80
                && (r as f64 - g as f64) >= 42.0 * scale
                && (r as f64 - b as f64) >= 32.0 * scale
                && (g as f64) >= paper_l * 0.28
            {
                pink_hits += 1;
                if y < y_banner - 4.0 {
                    above_hits += 1;
                }
                min_px = min_px.min(x);
                max_px = max_px.max(x);
                min_py = min_py.min(y);
                max_py = max_py.max(y);
            }
            total += 1;
            x += 4.0;
        }
        y += 4.0;
    }
    if total == 0 {
        return false;
    }
    let frac = pink_hits as f64 / total as f64;
    if pink_hits < 55 || above_hits < 12 || frac < 0.055 {
        return false;
    }

    // Confirm the bright neutral-white center emblem enclosed inside the pink circular badge.
    let wx0 = min_px + 8.0;
    let wx1 = max_px - 4.0;
    let wy0 = min_py + 8.0;
    let wy1 = max_py - 4.0;
    if wx1 <= wx0 || wy1 <= wy0 {
        return false;
    }
    let white_floor = (paper_l * 0.90).min(232.0);
    let mut white_hits = 0usize;
    let mut wy = wy0;
    while wy <= wy1 {
        let mut wx = wx0;
        while wx <= wx1 {
            let [r, g, b] = sample_rgb_design(bgr, ui, wx, wy);
            let min_c = r.min(g).min(b) as f64;
            let max_c = r.max(g).max(b) as f64;
            if min_c >= white_floor && (max_c - min_c) <= 28.0 {
                white_hits += 1;
            }
            wx += 4.0;
        }
        wy += 4.0;
    }
    white_hits >= 4
}

struct PillScan {
    kind: PillKind,
    bottom_y: f64,
    center_x: f64,
}

/// Locate the horizontal progress pill (claimable green vs in-progress coral) inside a card's
/// detected paper body, anchored to `body.body_start_y .. body.paper_bottom_y`.
fn detect_progress_pill(
    bgr: &BgrImage,
    ui: &UiTransform,
    col_x: f64,
    body: &CardBodyGeometry,
) -> Option<PillScan> {
    let x0 = col_x + 58.0;
    let x1 = (col_x + 328.0).min(ui.design_w - 4.0);
    let margin_x0 = (col_x + 334.0).min(ui.design_w - 4.0);
    let margin_x1 = (col_x + 376.0).min(ui.design_w - 4.0);
    let viewport_bot = viewport_bottom(ui);
    let search_y0 = body.body_start_y + 20.0;
    let search_y1 = (body.paper_bottom_y - 14.0).min(viewport_bot);
    if search_y1 <= search_y0 + 48.0 || x1 <= x0 + 60.0 {
        return None;
    }

    let card_paper = body.paper_rgb;
    let card_paper_l = luma_f64(card_paper);
    let scale = (card_paper_l / 240.0).clamp(0.65, 1.0);

    let is_green_pill = |rgb: [u8; 3]| -> bool {
        let [r, g, b] = rgb;
        let rel_r_drop = (card_paper[0] - r as f64) - (card_paper[1] - g as f64);
        let rel_b_drop = (card_paper[2] - b as f64) - (card_paper[1] - g as f64);
        luma(rgb) >= card_paper_l * 0.60
            && (g as f64 - r as f64) >= 2.0 * scale
            && (g as f64 - b as f64) >= 12.0 * scale
            && rel_r_drop >= 4.0 * scale
            && rel_b_drop >= 8.0 * scale
    };
    let is_coral_pill = |rgb: [u8; 3]| -> bool {
        let [r, g, b] = rgb;
        let rg = r as f64 - g as f64;
        let gb = g as f64 - b as f64;
        let rb = r as f64 - b as f64;
        // Both saturated salmon-coral fills and faint unfilled coral tracks drop green at least
        // ~45% as much as blue relative to card paper, whereas warm beige parchment shading drops
        // blue far more than green (`rel_b_drop >> rel_g_drop` and `gb > rg`).
        let rel_g_drop = (card_paper[1] - g as f64) - (card_paper[0] - r as f64);
        let rel_b_drop = (card_paper[2] - b as f64) - (card_paper[0] - r as f64);
        luma(rgb) >= card_paper_l * 0.50
            && rg >= 7.5 * scale
            && rb >= 10.5 * scale
            && rg + 4.0 * scale >= gb
            && rel_g_drop >= 5.5 * scale
            && rel_g_drop * 2.2 >= rel_b_drop
    };

    let step = 4.0;
    // `(y, green_hits, coral_hits, right_margin_paper_ok)`
    let mut rows: Vec<(f64, usize, usize, bool)> = Vec::new();
    let pill_samples = (((x1 - x0) / 4.0) as usize).max(1);

    let mut y = search_y0;
    while y < search_y1 {
        // Confirm the uncovered right margin stays paper-colored (distinguishing 265 px progress
        // pills from wider inline photographs).
        let mut bg_paper = 0usize;
        let mut margin_pill = 0usize;
        let mut margin_n = 0usize;
        let mut mx = margin_x0;
        while mx <= margin_x1 {
            let mrgb = sample_rgb_design(bgr, ui, mx, y);
            if is_frame_paper(mrgb, card_paper) {
                bg_paper += 1;
            }
            if is_green_pill(mrgb) || is_coral_pill(mrgb) {
                margin_pill += 1;
            }
            margin_n += 1;
            mx += 8.0;
        }
        let margin_ok =
            margin_n == 0 || (bg_paper * 10 >= margin_n * 4 && margin_pill * 10 <= margin_n * 3);

        let mut green = 0usize;
        let mut coral = 0usize;
        let mut x = x0;
        while x < x1 {
            let rgb = sample_rgb_design(bgr, ui, x, y);
            if is_green_pill(rgb) {
                green += 1;
            } else if is_coral_pill(rgb) {
                coral += 1;
            }
            x += 4.0;
        }
        rows.push((y, green, coral, margin_ok));
        y += step;
    }

    // 48 design px (~60 design px rendered pill height minus vertical border taper).
    let win = 12usize;
    if rows.len() < win {
        return None;
    }
    let min_row_hits = (pill_samples * 28 / 100).max(10);
    let mut best_start = 0usize;
    let mut best_green = 0usize;
    let mut best_coral = 0usize;
    let mut best_total = 0usize;

    for i in 0..=rows.len() - win {
        let slice = &rows[i..i + win];
        let margin_ok_rows = slice.iter().filter(|r| r.3).count();
        if margin_ok_rows < 8 {
            continue;
        }
        let g_rows = slice.iter().filter(|r| r.1 >= min_row_hits).count();
        let c_rows = slice.iter().filter(|r| r.2 >= min_row_hits).count();
        let g_sum: usize = if g_rows >= 8 {
            slice.iter().map(|r| r.1).sum()
        } else {
            0
        };
        let c_sum: usize = if c_rows >= 8 {
            slice.iter().map(|r| r.2).sum()
        } else {
            0
        };
        let dominant = g_sum.max(c_sum);
        if dominant > best_total {
            best_total = dominant;
            best_start = i;
            best_green = g_sum;
            best_coral = c_sum;
        }
    }

    let win_samples = win * pill_samples;
    let frac = best_total as f64 / win_samples as f64;
    if best_total < 140 || frac < 0.28 {
        return None;
    }

    let kind = if best_green >= best_coral {
        PillKind::ClaimableGreen
    } else {
        PillKind::InProgressCoral
    };
    Some(PillScan {
        kind,
        bottom_y: rows[best_start + win - 1].0 + 8.0,
        center_x: (x0 + x1) * 0.5,
    })
}

/// Locate the active cyan-blue stage dot below the progress pill and fit an evenly-spaced
/// `total_stage` dot lattice around it to determine its 1-based index `k`.
#[allow(clippy::too_many_arguments)]
fn detect_active_stage_dot(
    bgr: &BgrImage,
    ui: &UiTransform,
    col_x: f64,
    pill_center_x: f64,
    pill_bottom_y: f64,
    card_paper_bottom: f64,
    paper_rgb: [f64; 3],
    total_stage: u8,
) -> Option<(u8, f64)> {
    if !(2..=6).contains(&total_stage) {
        return None;
    }
    let y0 = (pill_bottom_y - 4.0).max(4.0);
    let y1 = (pill_bottom_y + 44.0)
        .min(card_paper_bottom + 4.0)
        .min(viewport_bottom(ui))
        .min(ui.design_h - 4.0);
    // Stay strictly inside the card interior, clear of left spine rings and right-edge stickers.
    let x0 = (col_x + 68.0).max(4.0);
    let x1 = (col_x + 340.0).min(ui.design_w - 4.0);
    if y1 <= y0 + 8.0 || x1 <= x0 + 40.0 {
        return None;
    }

    let paper_l = luma_f64(paper_rgb);
    let scale = (paper_l / 240.0).clamp(0.65, 1.0);
    let cyan_score = |rgb: [u8; 3]| -> f64 {
        let [r, g, b] = rgb;
        let dr = r as f64 - paper_rgb[0];
        let dg = g as f64 - paper_rgb[1];
        let db = b as f64 - paper_rgb[2];
        if db <= dr || dg <= dr {
            return 0.0;
        }
        (db - dr) + 0.35 * (dg - dr)
    };

    // Step 1: find the active cyan-blue dot peak (`B > R` and `G > R` relative to card paper).
    let mut best_cx = pill_center_x;
    let mut best_cy = pill_bottom_y + 18.0;
    let mut best_cyan = f64::NEG_INFINITY;

    let mut y = y0;
    while y <= y1 {
        let mut x = x0;
        while x <= x1 {
            let mut sum = 0.0;
            let mut n = 0usize;
            for oy in [-4.0, 0.0, 4.0] {
                for ox in [-4.0, 0.0, 4.0] {
                    sum += cyan_score(sample_rgb_design(bgr, ui, x + ox, y + oy));
                    n += 1;
                }
            }
            let avg = sum / n as f64;
            if avg > best_cyan {
                best_cyan = avg;
                best_cx = x;
                best_cy = y;
            }
            x += 2.0;
        }
        y += 2.0;
    }
    if best_cyan < 24.0 * scale {
        return None;
    }

    // Refine the coarse 2 px peak to its cyan-weighted centroid for sub-pixel lattice alignment.
    let mut px_peak = 0.0f64;
    for oy in -9..=9 {
        for ox in -9..=9 {
            let c = cyan_score(sample_rgb_design(
                bgr,
                ui,
                best_cx + ox as f64,
                best_cy + oy as f64,
            ));
            if c > px_peak {
                px_peak = c;
            }
        }
    }
    if px_peak > 0.0 {
        let thr = px_peak * 0.35;
        let mut wx = 0.0;
        let mut wy = 0.0;
        let mut ws = 0.0;
        for oy in -9..=9 {
            for ox in -9..=9 {
                let sx = best_cx + ox as f64;
                let sy = best_cy + oy as f64;
                let c = cyan_score(sample_rgb_design(bgr, ui, sx, sy));
                if c >= thr {
                    wx += sx * c;
                    wy += sy * c;
                    ws += c;
                }
            }
        }
        if ws > 0.0 {
            best_cx = wx / ws;
            best_cy = wy / ws;
        }
    }

    // Estimate local card paper luminance around the dot row (clear of the progress pill above).
    let mut paper_samples = Vec::new();
    for dy in [-11.0, 11.0, 16.0] {
        let sy = (best_cy + dy).clamp(4.0, ui.design_h - 4.0);
        let mut sx = x0;
        while sx <= x1 {
            paper_samples.push(luma(sample_rgb_design(bgr, ui, sx, sy)));
            sx += 12.0;
        }
    }
    paper_samples.sort_by(f64::total_cmp);
    let local_paper_l = paper_samples
        .get(paper_samples.len() * 80 / 100)
        .copied()
        .unwrap_or(paper_l);
    let ink_cap = 80.0 * scale;

    // Isolated dot contrast against both row paper and local vertical surround (rejecting tall
    // vertical edges or solid decorative smears that remain dark above and below the dot row).
    let dot_ink = |cx: f64, cy: f64| -> f64 {
        let mut sum = 0.0;
        for oy in [-3.0, 0.0, 3.0] {
            for ox in [-3.0, 0.0, 3.0] {
                sum += luma(sample_rgb_design(bgr, ui, cx + ox, cy + oy));
            }
        }
        let center_l = sum / 9.0;
        let ink_paper = (local_paper_l - center_l).max(0.0);

        let mut up = 0.0;
        let mut dn = 0.0;
        for ox in [-3.0, 0.0, 3.0] {
            up += luma(sample_rgb_design(bgr, ui, cx + ox, cy - 10.5));
            dn += luma(sample_rgb_design(bgr, ui, cx + ox, cy + 10.5));
        }
        let ink_local = (0.5 * (up / 3.0 + dn / 3.0) - center_l).max(0.0);
        ink_paper.min(ink_local)
    };

    // Step 2: matched-filter lattice fit over every candidate 1-based active index `k`, using
    // the real dot pitch (with tolerance) and card tilt while penalizing all competing empty
    // slots outside `1..=total_stage` so extra dots cannot be skipped by shifted `k` hypotheses.
    let n_dots = total_stage as i32;
    let pitches = [
        STAGE_DOT_PITCH_DESIGN - 0.8,
        STAGE_DOT_PITCH_DESIGN,
        STAGE_DOT_PITCH_DESIGN + 0.8,
        22.0,
        24.0,
    ];
    let mut best_k = 1u8;
    let mut best_score = f64::NEG_INFINITY;
    let mut second_score = f64::NEG_INFINITY;

    for k in 1..=n_dots {
        let mut k_best = f64::NEG_INFINITY;
        let m_min = (-(n_dots - 1)).min(-k);
        let m_max = (n_dots - 1).max(n_dots + 1 - k);

        for pitch in pitches {
            for tilt_sin in [CARD_TILT_SIN, 0.0] {
                for row_dy in [-1.5, 0.0, 1.5] {
                    let mut inactive_sum = 0.0;
                    for j in 1..=n_dots {
                        if j == k {
                            continue;
                        }
                        let m = (j - k) as f64;
                        let cx = best_cx + m * pitch;
                        let cy = best_cy + row_dy + m * pitch * tilt_sin;
                        inactive_sum += dot_ink(cx, cy).min(ink_cap);
                    }
                    let avg_inactive = inactive_sum / (n_dots - 1) as f64;

                    let mut flank_sum = 0.0;
                    for m in m_min..=m_max {
                        if m >= 1 - k && m <= n_dots - k {
                            continue;
                        }
                        let mf = m as f64;
                        let cx = best_cx + mf * pitch;
                        let cy = best_cy + row_dy + mf * pitch * tilt_sin;
                        flank_sum += dot_ink(cx, cy).min(ink_cap);
                    }

                    let score = avg_inactive - 0.65 * flank_sum;
                    if score > k_best {
                        k_best = score;
                    }
                }
            }
        }

        if k_best > best_score {
            second_score = best_score;
            best_score = k_best;
            best_k = k as u8;
        } else if k_best > second_score {
            second_score = k_best;
        }
    }

    let margin = if second_score.is_finite() {
        (best_score - second_score).max(0.0)
    } else {
        best_score.max(0.0)
    };
    Some((best_k, margin))
}

/// Detect all playable course cards in one column (`1` = left, `2` = right) on the current frame.
pub(super) fn detect_column_cards(
    bgr: &BgrImage,
    ui: &UiTransform,
    catalog: &ScanCatalog,
    column: u8,
    digit_family: u8,
) -> Vec<DetectedCard> {
    if bgr.is_empty() {
        return Vec::new();
    }
    let col_x = column_origin_x(column);
    let x0 = col_x + 28.0;
    let x1 = (col_x + 392.0).min(ui.design_w - 4.0);
    let step = 4.0;
    let y_min = viewport_top(ui);
    let viewport_bot = viewport_bottom(ui);
    let y_max = viewport_bot - 60.0;
    let frame_paper = estimate_column_paper_rgb(bgr, ui, col_x, y_min, y_max);
    let frame_paper_luma = luma_f64(frame_paper);
    let luma_scale = (frame_paper_luma / 240.0).clamp(0.65, 1.0);

    // Step 1: compute per-row non-paper title-banner density across the column's banner width.
    let mut row_banner: Vec<(f64, f64, f64)> = Vec::new();
    let mut y = y_min;
    while y < y_max {
        let mut banner_hits = 0usize;
        let mut paper_hits = 0usize;
        let mut total = 0usize;
        let mut x = x0;
        while x <= x1 {
            let rgb = sample_rgb_design(bgr, ui, x, y);
            let l = luma(rgb);
            if is_frame_paper(rgb, frame_paper) {
                paper_hits += 1;
            } else if l >= frame_paper_luma * 0.22 && l <= frame_paper_luma * 0.82 {
                banner_hits += 1;
            }
            total += 1;
            x += 12.0;
        }
        let n = total.max(1) as f64;
        row_banner.push((y, banner_hits as f64 / n, paper_hits as f64 / n));
        y += step;
    }

    // Group title banners with hysteresis so dense light-colored title glyphs inside a banner
    // (which can drop single-row `banner_hits` to ~0.32) do not split the banner into fragments,
    // while standalone framed photos merge into tall runs rejected above title height.
    let mut banners: Vec<(f64, f64)> = Vec::new();
    let mut idx_row = 0usize;
    while idx_row < row_banner.len() {
        if row_banner[idx_row].1 < 0.24 {
            idx_row += 1;
            continue;
        }
        let mut s = idx_row;
        while idx_row < row_banner.len() && row_banner[idx_row].1 >= 0.24 {
            idx_row += 1;
        }
        let mut e = idx_row;
        while s < e && row_banner[s].1 < 0.44 {
            s += 1;
        }
        while e > s && row_banner[e - 1].1 < 0.44 {
            e -= 1;
        }
        if e <= s {
            continue;
        }

        let y_top = row_banner[s].0;
        let y_raw_bot = row_banner[e - 1].0 + step;
        let h = y_raw_bot - y_top;
        let top_n = (e - s).min(3);
        let top_bf = row_banner[s..s + top_n].iter().map(|r| r.1).sum::<f64>() / top_n as f64;
        if top_bf < 0.55 {
            continue;
        }

        let y_banner_bot = if (48.0..=175.0).contains(&h) {
            let strong = row_banner[s..e].iter().filter(|r| r.1 >= 0.52).count();
            let mean_bf = row_banner[s..e].iter().map(|r| r.1).sum::<f64>() / (e - s) as f64;
            if strong < 4 || mean_bf < 0.48 {
                continue;
            }
            y_raw_bot
        } else if (280.0..=430.0).contains(&h) {
            // A tilted dark inline photo (~247 px) can touch a featured card's title banner
            // (~76+ px) and merge into a 290..430 px run, cleanly taller than standalone framed
            // photos (~257 px); keep only if the top ribbon strip is solid.
            let head_end = (s + 10).min(e);
            let head_strong = row_banner[s..head_end]
                .iter()
                .filter(|r| r.1 >= 0.52)
                .count();
            if head_strong < 4 {
                continue;
            }
            (y_top + 84.0).min(y_raw_bot)
        } else {
            continue;
        };

        // Reject full-width story section headers, which span continuously across the inter-column
        // gutter as a dark horizontal ribbon relative to the background below.
        let y_mid = (y_top + y_banner_bot) * 0.5;
        let y_below_gutter = (y_banner_bot + 36.0).min(viewport_bot);
        let gutter_ribbon_hits = INTER_COLUMN_GUTTER_X
            .into_iter()
            .filter(|&gx| {
                let mid_rgb = sample_rgb_design(bgr, ui, gx, y_mid);
                let bel_rgb = sample_rgb_design(bgr, ui, gx, y_below_gutter);
                !is_frame_paper(mid_rgb, frame_paper)
                    && luma(bel_rgb) - luma(mid_rgb) >= 20.0 * luma_scale
            })
            .count();
        if gutter_ribbon_hits >= 3 {
            continue;
        }

        // Confirm bright card paper exists either directly below the run (standard card or merged
        // banner+photo run) or below an inline photograph (featured photo card).
        let paper_band = |off_start: usize, off_end: usize| -> f64 {
            let end_i = (e + off_end).min(row_banner.len());
            let beg_i = (e + off_start).min(end_i);
            if end_i > beg_i {
                row_banner[beg_i..end_i].iter().map(|r| r.2).sum::<f64>() / (end_i - beg_i) as f64
            } else {
                0.0
            }
        };
        if paper_band(1, 9) >= 0.38
            || paper_band(3, 18) >= 0.30
            || (h <= 175.0 && (paper_band(56, 92) >= 0.28 || paper_band(70, 118) >= 0.25))
        {
            banners.push((y_top, y_banner_bot));
        }
    }

    // Step 2: score `#NNN` digits on every banner candidate first, apply 1D non-maximum
    // suppression so dark bands inside an inline photograph cannot split a featured photo card,
    // and bound each card only by subsequent digit-verified cards so decorative graphics below a
    // card never clip its body trace.
    let min_banner_y = y_min + 42.0;
    struct BannerCandidate {
        y_banner: f64,
        y_banner_bot: f64,
        digit_scores: [[f64; 10]; 3],
        digit_confidence: f64,
    }
    let mut raw_candidates: Vec<BannerCandidate> = banners
        .into_iter()
        .filter(|&(y_banner, _)| y_banner >= min_banner_y && y_banner + 240.0 <= viewport_bot)
        .filter_map(|(y_banner, y_banner_bot)| {
            let (digit_scores, digit_confidence) =
                match_card_digits(bgr, ui, catalog, col_x, y_banner, digit_family);
            (digit_confidence >= 0.22).then_some(BannerCandidate {
                y_banner,
                y_banner_bot,
                digit_scores,
                digit_confidence,
            })
        })
        .collect();
    raw_candidates.sort_by(|a, b| b.digit_confidence.total_cmp(&a.digit_confidence));
    let mut verified: Vec<BannerCandidate> = Vec::new();
    for cand in raw_candidates {
        if verified
            .iter()
            .all(|other| (other.y_banner - cand.y_banner).abs() >= 290.0)
        {
            verified.push(cand);
        }
    }
    verified.sort_by(|a, b| a.y_banner.total_cmp(&b.y_banner));

    let mut cards = Vec::new();
    for (idx, cand) in verified.iter().enumerate() {
        let y_banner = cand.y_banner;
        let next_banner_y = verified[idx + 1..]
            .iter()
            .find(|next| next.digit_confidence >= 0.35)
            .map(|next| next.y_banner - 55.0)
            .unwrap_or(viewport_bot - 6.0);
        let max_bottom = next_banner_y.min(viewport_bot);

        let body = measure_card_body(bgr, ui, col_x, cand.y_banner_bot, max_bottom, frame_paper);
        let has_checkmark = detect_green_checkmark(bgr, ui, col_x, &body);
        let has_reward_pin =
            !has_checkmark && detect_reward_pin(bgr, ui, col_x, y_banner, body.paper_rgb);
        let pill_scan = if has_checkmark {
            None
        } else {
            detect_progress_pill(bgr, ui, col_x, &body)
        };

        let mut active_dot_by_total: [Option<(u8, f64)>; 7] = [None; 7];
        if let Some(ref pill) = pill_scan {
            for total_stage in 2..=6u8 {
                active_dot_by_total[total_stage as usize] = detect_active_stage_dot(
                    bgr,
                    ui,
                    col_x,
                    pill.center_x,
                    pill.bottom_y,
                    body.paper_bottom_y,
                    body.paper_rgb,
                    total_stage,
                );
            }
        } else if !has_checkmark && body.paper_bottom_y >= body.body_start_y + 110.0 {
            let fallback_top = (body.paper_bottom_y - 44.0).max(body.body_start_y + 70.0);
            for total_stage in 2..=6u8 {
                active_dot_by_total[total_stage as usize] = detect_active_stage_dot(
                    bgr,
                    ui,
                    col_x,
                    col_x + 195.0,
                    fallback_top,
                    body.paper_bottom_y,
                    body.paper_rgb,
                    total_stage,
                )
                .filter(|&(_, margin)| margin >= 10.0);
            }
        }
        let has_dot_lattice = active_dot_by_total
            .iter()
            .flatten()
            .any(|&(k, margin)| k >= 2 && margin >= 10.0);

        // Require either a valid `#NNN` digit match OR clear playable status (checkmark/pill/reward/dots)
        // with plausible digits, excluding locked placeholders and decorative collage graphics.
        let has_playable_ui =
            has_checkmark || has_reward_pin || pill_scan.is_some() || has_dot_lattice;
        let digits_valid =
            cand.digit_confidence >= 0.36 || (has_playable_ui && cand.digit_confidence >= 0.22);
        if !digits_valid || (!has_playable_ui && cand.digit_confidence < 0.48) {
            continue;
        }

        cards.push(DetectedCard {
            column,
            y_banner,
            digit_scores: cand.digit_scores,
            state: CardVisualState {
                has_checkmark,
                has_reward_pin,
                pill: pill_scan.as_ref().map(|p| p.kind),
                active_dot_by_total,
            },
        });
    }

    cards
}

/// Resolve the completed stage `s` (`0..=total_stage`) from a card's visual state.
pub(super) fn resolve_completed_stage(state: &CardVisualState, total_stage: u8) -> u8 {
    let total = total_stage.max(1);
    if state.has_checkmark {
        return total;
    }
    let claimable = state.has_unclaimed_reward();

    // Require a consistent unclaimed-reward state (`has_unclaimed_reward`) for unclaimed stage
    // credit: uninitialized `0/0` locked tasks render an empty green track without a reward badge,
    // while in-progress coral bars never represent a completed stage even under corner clutter.
    if total == 1 {
        return u8::from(claimable);
    }

    let active_k = state
        .active_dot_by_total
        .get(total as usize)
        .and_then(|opt| opt.map(|(k, _)| k))
        .unwrap_or(1)
        .clamp(1, total);

    if claimable {
        active_k
    } else {
        active_k.saturating_sub(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paint_box(
        raw: &mut [u8],
        w: usize,
        x0: usize,
        y0: usize,
        x1: usize,
        y1: usize,
        rgb: [u8; 3],
    ) {
        let bgr = [rgb[2], rgb[1], rgb[0]];
        for y in y0..y1 {
            for x in x0..x1 {
                let o = (y * w + x) * 3;
                raw[o..o + 3].copy_from_slice(&bgr);
            }
        }
    }

    fn paint_stamp(raw: &mut [u8], ui: &UiTransform, left: f64, top: f64) {
        for y in 0..STAMP_H {
            for x in 0..STAMP_W {
                let green = STAMP[y * STAMP_W + x] / 6;
                if green == 0 {
                    continue;
                }
                let px = |i: usize| ui.px(left + i as f64 * STAMP_STEP).round() as usize;
                let py = |i: usize| ui.py(top + i as f64 * STAMP_STEP).round() as usize;
                paint_box(
                    raw,
                    ui.width as usize,
                    px(x),
                    py(y),
                    px(x + 1),
                    py(y + 1),
                    [192 - green, 192, 192 - green],
                );
            }
        }
    }

    #[test]
    fn stamp_mask_ignores_sticker_but_rejects_green_blocks() {
        let ui = UiTransform::new(1360, 2720);
        let col_x = column_origin_x(1);
        let body = CardBodyGeometry {
            body_start_y: 400.0,
            paper_bottom_y: 680.0,
            inline_photo: false,
            paper_rgb: [244.0, 241.0, 225.0],
        };
        let mut raw = vec![240; 1360 * 540 * 3];
        paint_box(&mut raw, 1360, 790, 435, 864, 478, [145, 190, 128]);
        let block = BgrImage::from_raw(1360, 540, raw.clone());
        assert!(!detect_green_checkmark(&block, &ui, col_x, &body));
        paint_stamp(&mut raw, &ui, col_x + 264.0, 530.0);
        let occluded = BgrImage::from_raw(1360, 540, raw);
        assert!(detect_green_checkmark(&occluded, &ui, col_x, &body));
    }

    fn stamp_digits(
        raw: &mut [u8],
        w: usize,
        cat: &ScanCatalog,
        family: usize,
        (col_x, y_banner): (f64, f64),
        digits: [usize; 3],
        bg_rgb: [u8; 3],
    ) {
        if family >= cat.course_digits.len() {
            return;
        }
        let h = raw.len() / (w * 3);
        let (tw, th) = (cat.course_digit_w, cat.course_digit_h);
        for (k, digit) in digits.into_iter().enumerate() {
            let tpl = &cat.course_digits[family][digit];
            let bx = col_x + DIGIT_OFF_X[k];
            let by = y_banner + DIGIT_OFF_Y[k];
            let iy1 = (y_banner as usize).saturating_sub(2).min(h);
            for py in (by.round() as usize)..(by + DIGIT_H_DESIGN).round() as usize {
                if py >= iy1 {
                    break;
                }
                let ty = (((py as f64 - by) / DIGIT_H_DESIGN) * th as f64)
                    .floor()
                    .clamp(0.0, (th - 1) as f64) as usize;
                for px in (bx.round() as usize)..(bx + DIGIT_W_DESIGN).round() as usize {
                    if px >= w {
                        continue;
                    }
                    let tx = (((px as f64 - bx) / DIGIT_W_DESIGN) * tw as f64)
                        .floor()
                        .clamp(0.0, (tw - 1) as f64) as usize;
                    let a = tpl[ty * tw + tx] as f64 / 255.0;
                    if a > 0.05 {
                        let o = (py * w + px) * 3;
                        raw[o] = (bg_rgb[2] as f64 * (1.0 - 0.7 * a)).round() as u8;
                        raw[o + 1] = (bg_rgb[1] as f64 * (1.0 - 0.7 * a)).round() as u8;
                        raw[o + 2] = (bg_rgb[0] as f64 * (1.0 - 0.7 * a)).round() as u8;
                    }
                }
            }
        }
    }

    #[test]
    fn active_stage_dot_lattice_identifies_k_across_multi_stage_counts() {
        let ui = UiTransform::new(1920, 7680);
        let (w, h) = (ui.width as usize, ui.height as usize);
        let col_x = column_origin_x(1);
        let pill_center_x = col_x + 195.0;
        let pill_bottom_y = 600.0;
        let card_paper_bottom = pill_bottom_y + 60.0;
        let paper_rgb = [246.0, 241.0, 229.0];
        let dot_cy = pill_bottom_y + 20.0;

        for dot_center_x in [col_x + 139.0, col_x + 157.5, col_x + 216.0, col_x + 258.0] {
            for pitch in [STAGE_DOT_PITCH_DESIGN, 24.0] {
                for total_stage in 2..=6u8 {
                    for target_k in 1..=total_stage {
                        let mut raw = vec![0u8; w * h * 3];
                        // Fill with cream paper `#F6F1E5`.
                        paint_box(&mut raw, w, 0, 0, w, h, [246, 241, 229]);

                        let start_x = dot_center_x - (total_stage as f64 - 1.0) * 0.5 * pitch;
                        for j in 1..=total_stage {
                            let cx = start_x + (j as f64 - 1.0) * pitch;
                            let color = if j == target_k {
                                [55, 175, 215] // Cyan active dot
                            } else {
                                [132, 110, 100] // Warm brown inactive dot
                            };
                            let px0 = ui.px(cx - 6.0).round() as usize;
                            let py0 = ui.py(dot_cy - 6.0).round() as usize;
                            let px1 = ui.px(cx + 6.0).round() as usize;
                            let py1 = ui.py(dot_cy + 6.0).round() as usize;
                            paint_box(&mut raw, w, px0, py0, px1, py1, color);
                        }

                        let img = BgrImage::from_raw(w, h, raw);
                        let detected = detect_active_stage_dot(
                            &img,
                            &ui,
                            col_x,
                            pill_center_x,
                            pill_bottom_y,
                            card_paper_bottom,
                            paper_rgb,
                            total_stage,
                        );
                        assert_eq!(
                            detected.map(|(k, _)| k),
                            Some(target_k),
                            "center={dot_center_x} pitch={pitch} total={total_stage} target_k={target_k} got={detected:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn four_stage_tilted_card_resolves_three_completed_stages() {
        let ui = UiTransform::new(1920, 7680);
        let (w, h) = (ui.width as usize, ui.height as usize);
        let col_x = column_origin_x(2);
        let pill_center_x = col_x + 195.0;
        let pill_bottom_y = 600.0;
        let card_paper_bottom = pill_bottom_y + 60.0;

        for brightness in [1.0f64, 0.75] {
            let scale_rgb = |c: [u8; 3]| -> [u8; 3] {
                [
                    (c[0] as f64 * brightness).round() as u8,
                    (c[1] as f64 * brightness).round() as u8,
                    (c[2] as f64 * brightness).round() as u8,
                ]
            };
            let paper_u8 = scale_rgb([243, 240, 235]);
            let paper_f64 = [paper_u8[0] as f64, paper_u8[1] as f64, paper_u8[2] as f64];

            let mut raw = vec![0u8; w * h * 3];
            paint_box(&mut raw, w, 0, 0, w, h, paper_u8);

            // Coral progress pill immediately above the dot row.
            paint_box(
                &mut raw,
                w,
                (col_x + 60.0) as usize,
                (pill_bottom_y - 48.0) as usize,
                (col_x + 328.0) as usize,
                pill_bottom_y as usize,
                scale_rgb([235, 205, 196]),
            );
            // Left spine clutter and right purple-indigo decoration outside the dot interior.
            paint_box(
                &mut raw,
                w,
                (col_x + 20.0) as usize,
                (pill_bottom_y - 10.0) as usize,
                (col_x + 54.0) as usize,
                (pill_bottom_y + 52.0) as usize,
                scale_rgb([70, 82, 118]),
            );
            paint_box(
                &mut raw,
                w,
                (col_x + 350.0) as usize,
                (pill_bottom_y - 4.0) as usize,
                (col_x + 405.0) as usize,
                (pill_bottom_y + 44.0) as usize,
                scale_rgb([110, 98, 175]),
            );

            // Render 4 tilted dots (`[Dark, Dark, Dark, Cyan]`, active stage 4 -> 3 completed).
            let dot_mid_x = col_x + 151.0;
            let dot_mid_y = pill_bottom_y + 18.5;
            for j in 1..=4i32 {
                let off = (j as f64 - 2.5) * STAGE_DOT_PITCH_DESIGN;
                let cx = dot_mid_x + off;
                let cy = dot_mid_y + off * CARD_TILT_SIN;
                let color = if j == 4 {
                    scale_rgb([82, 188, 219])
                } else {
                    scale_rgb([140, 118, 109])
                };
                paint_box(
                    &mut raw,
                    w,
                    (cx - 5.5).round() as usize,
                    (cy - 5.5).round() as usize,
                    (cx + 5.5).round() as usize,
                    (cy + 5.5).round() as usize,
                    color,
                );
            }

            let img = BgrImage::from_raw(w, h, raw);
            let detected = detect_active_stage_dot(
                &img,
                &ui,
                col_x,
                pill_center_x,
                pill_bottom_y,
                card_paper_bottom,
                paper_f64,
                4,
            );
            let (k, margin) = detected.expect("4-stage tilted active dot should be detected");
            assert_eq!(k, 4, "brightness={brightness}");
            assert!(margin > 15.0, "brightness={brightness} margin={margin}");

            let mut dots = [None; 7];
            dots[4] = detected;
            let state = CardVisualState {
                has_checkmark: false,
                has_reward_pin: false,
                pill: Some(PillKind::InProgressCoral),
                active_dot_by_total: dots,
            };
            assert_eq!(resolve_completed_stage(&state, 4), 3);
        }
    }

    #[test]
    fn warm_cream_card_detects_checkmark_and_rejects_false_coral_pill() {
        let ui = UiTransform::new(1920, 7680);
        let (w, h) = (ui.width as usize, ui.height as usize);
        let col_x = column_origin_x(1);
        let y_banner = 620.0;
        let y_banner_bot = y_banner + 78.0;
        let card_bottom = 1040.0;
        let mut raw = vec![0u8; w * h * 3];

        // Fill scrapbook backdrop with `#EBCEAD` and card paper `#FAF1E2` + warm shading `#F3E8D0`.
        paint_box(&mut raw, w, 0, 0, w, h, [235, 214, 184]);
        paint_box(
            &mut raw,
            w,
            (col_x + 36.0) as usize,
            y_banner as usize,
            (col_x + 458.0) as usize,
            (y_banner + 345.0) as usize,
            [250, 241, 226],
        );
        paint_box(
            &mut raw,
            w,
            (col_x + 200.0) as usize,
            (y_banner + 150.0) as usize,
            (col_x + 440.0) as usize,
            (y_banner + 320.0) as usize,
            [243, 232, 208],
        );

        paint_stamp(&mut raw, &ui, col_x + 250.0, y_banner + 184.0);

        let img = BgrImage::from_raw(w, h, raw);
        let body_std = measure_card_body(
            &img,
            &ui,
            col_x,
            y_banner_bot,
            card_bottom,
            [250.0, 241.0, 226.0],
        );
        assert!(!body_std.inline_photo);
        assert!(detect_green_checkmark(&img, &ui, col_x, &body_std));
        assert!(detect_progress_pill(&img, &ui, col_x, &body_std).is_none());

        // Painting a featured photo card (`y_banner + 420..476`) real coral pill succeeds.
        let mut raw_photo = img.as_bytes().to_vec();
        paint_box(
            &mut raw_photo,
            w,
            (col_x + 36.0) as usize,
            (y_banner + 345.0) as usize,
            (col_x + 458.0) as usize,
            (y_banner + 520.0) as usize,
            [250, 241, 226],
        );
        // Full-width warm photo at `y_banner + 115..345` must NOT be mistaken for a pill.
        paint_box(
            &mut raw_photo,
            w,
            (col_x + 56.0) as usize,
            (y_banner + 115.0) as usize,
            (col_x + 445.0) as usize,
            (y_banner + 345.0) as usize,
            [236, 178, 152],
        );
        // Real `266 px` coral pill below the photo (`y_banner + 420..474`) with cream right margin.
        paint_box(
            &mut raw_photo,
            w,
            (col_x + 62.0) as usize,
            (y_banner + 420.0) as usize,
            (col_x + 325.0) as usize,
            (y_banner + 474.0) as usize,
            [238, 214, 200],
        );
        let img_photo = BgrImage::from_raw(w, h, raw_photo);
        let body_photo = measure_card_body(
            &img_photo,
            &ui,
            col_x,
            y_banner_bot,
            y_banner + 560.0,
            [250.0, 241.0, 226.0],
        );
        assert!(body_photo.inline_photo);
        let pill = detect_progress_pill(&img_photo, &ui, col_x, &body_photo)
            .expect("featured photo card pill should be detected below inline photo");
        assert_eq!(pill.kind, PillKind::InProgressCoral);
        assert!(pill.bottom_y >= y_banner + 460.0);

        // Low-fill coral pill on neutral bright paper (book 5 style `[247, 244, 241]`) succeeds
        // while the card body stops cleanly at the warmer scrapbook gap `[251, 242, 224]`.
        let mut raw_neutral = vec![0u8; w * h * 3];
        paint_box(&mut raw_neutral, w, 0, 0, w, h, [251, 242, 224]);
        paint_box(
            &mut raw_neutral,
            w,
            (col_x + 40.0) as usize,
            y_banner as usize,
            (col_x + 455.0) as usize,
            (y_banner + 360.0) as usize,
            [247, 244, 241],
        );
        paint_box(
            &mut raw_neutral,
            w,
            (col_x + 62.0) as usize,
            (y_banner + 240.0) as usize,
            (col_x + 325.0) as usize,
            (y_banner + 296.0) as usize,
            [238, 224, 219],
        );
        let img_neutral = BgrImage::from_raw(w, h, raw_neutral);
        let body_neutral = measure_card_body(
            &img_neutral,
            &ui,
            col_x,
            y_banner_bot,
            y_banner + 520.0,
            [249.0, 243.0, 232.0],
        );
        assert!(body_neutral.paper_bottom_y < y_banner + 380.0);
        let pill_neutral = detect_progress_pill(&img_neutral, &ui, col_x, &body_neutral)
            .expect("low-fill coral pill on bright neutral card paper should be detected");
        assert_eq!(pill_neutral.kind, PillKind::InProgressCoral);

        // A green grass photograph (`392 px` wide) on an uncompleted featured photo card must NOT
        // trigger `detect_green_checkmark`.
        let mut raw_green_photo = vec![0u8; w * h * 3];
        paint_box(&mut raw_green_photo, w, 0, 0, w, h, [239, 219, 181]);
        paint_box(
            &mut raw_green_photo,
            w,
            (col_x + 56.0) as usize,
            (y_banner + 115.0) as usize,
            (col_x + 445.0) as usize,
            (y_banner + 345.0) as usize,
            [118, 172, 98],
        );
        let img_green_photo = BgrImage::from_raw(w, h, raw_green_photo);
        let body_green = measure_card_body(
            &img_green_photo,
            &ui,
            col_x,
            y_banner_bot,
            y_banner + 560.0,
            [239.0, 219.0, 181.0],
        );
        assert!(body_green.inline_photo);
        assert!(!detect_green_checkmark(
            &img_green_photo,
            &ui,
            col_x,
            &body_green
        ));
    }

    #[test]
    fn resolve_completed_stage_matches_contract_for_all_states() {
        let mut dots = [None; 7];
        dots[3] = Some((2, 15.0));

        let completed = CardVisualState {
            has_checkmark: true,
            has_reward_pin: false,
            pill: None,
            active_dot_by_total: [None; 7],
        };
        assert_eq!(resolve_completed_stage(&completed, 1), 1);
        assert_eq!(resolve_completed_stage(&completed, 5), 5);
        let stamped_with_clutter = CardVisualState {
            has_reward_pin: true,
            pill: Some(PillKind::InProgressCoral),
            ..completed
        };
        assert_eq!(resolve_completed_stage(&stamped_with_clutter, 1), 1);
        assert!(!stamped_with_clutter.has_unclaimed_reward());

        let claimable_multi = CardVisualState {
            has_checkmark: false,
            has_reward_pin: true,
            pill: Some(PillKind::ClaimableGreen),
            active_dot_by_total: dots,
        };
        assert_eq!(resolve_completed_stage(&claimable_multi, 1), 1);
        assert_eq!(resolve_completed_stage(&claimable_multi, 3), 2);

        let in_progress_multi = CardVisualState {
            has_checkmark: false,
            has_reward_pin: false,
            pill: Some(PillKind::InProgressCoral),
            active_dot_by_total: dots,
        };
        assert_eq!(resolve_completed_stage(&in_progress_multi, 1), 0);
        assert_eq!(resolve_completed_stage(&in_progress_multi, 3), 1);

        // Uninitialized `0/0` locked tasks show an empty green bar with active dot 1 and no reward pin.
        let mut zero_zero_dots = [None; 7];
        zero_zero_dots[2] = Some((1, 15.0));
        let locked_zero_zero = CardVisualState {
            has_checkmark: false,
            has_reward_pin: false,
            pill: Some(PillKind::ClaimableGreen),
            active_dot_by_total: zero_zero_dots,
        };
        assert_eq!(resolve_completed_stage(&locked_zero_zero, 1), 0);
        assert_eq!(resolve_completed_stage(&locked_zero_zero, 2), 0);

        // Corner decorations overlapping `has_reward_pin` must never promote an in-progress coral
        // card or demote a finished checkmark card that has no progress pill.
        let mut four_dots = [None; 7];
        four_dots[4] = Some((4, 22.0));
        let coral_with_corner_clutter = CardVisualState {
            has_checkmark: false,
            has_reward_pin: true,
            pill: Some(PillKind::InProgressCoral),
            active_dot_by_total: four_dots,
        };
        assert!(!coral_with_corner_clutter.has_unclaimed_reward());
        assert_eq!(resolve_completed_stage(&coral_with_corner_clutter, 1), 0);
        assert_eq!(resolve_completed_stage(&coral_with_corner_clutter, 4), 3);

        let completed_with_corner_clutter = CardVisualState {
            has_checkmark: true,
            has_reward_pin: true,
            pill: None,
            active_dot_by_total: [None; 7],
        };
        assert!(!completed_with_corner_clutter.has_unclaimed_reward());
        assert_eq!(
            resolve_completed_stage(&completed_with_corner_clutter, 4),
            4
        );
    }

    #[test]
    fn reward_pin_requires_badge_slot_and_enclosed_white_emblem() {
        let ui = UiTransform::new(1920, 7680);
        let (w, h) = (ui.width as usize, ui.height as usize);
        let col_x = column_origin_x(2);
        let y_banner = 1200.0;
        let paper = [246.0, 241.0, 229.0];

        // Outer-corner pink decoration without the enclosed white badge emblem must be rejected.
        let mut raw_clutter = vec![0u8; w * h * 3];
        paint_box(&mut raw_clutter, w, 0, 0, w, h, [246, 241, 229]);
        paint_box(
            &mut raw_clutter,
            w,
            (col_x + 355.0) as usize,
            (y_banner - 60.0) as usize,
            (col_x + 490.0) as usize,
            (y_banner + 45.0) as usize,
            [232, 174, 168],
        );
        let img_clutter = BgrImage::from_raw(w, h, raw_clutter);
        assert!(!detect_reward_pin(
            &img_clutter,
            &ui,
            col_x,
            y_banner,
            paper
        ));

        // Genuine reward badge inside `col_x + 339..432` with white center emblem succeeds.
        let mut raw_badge = vec![0u8; w * h * 3];
        paint_box(&mut raw_badge, w, 0, 0, w, h, [246, 241, 229]);
        paint_box(
            &mut raw_badge,
            w,
            (col_x + 344.0) as usize,
            (y_banner - 68.0) as usize,
            (col_x + 428.0) as usize,
            (y_banner + 24.0) as usize,
            [240, 152, 158],
        );
        paint_box(
            &mut raw_badge,
            w,
            (col_x + 372.0) as usize,
            (y_banner - 40.0) as usize,
            (col_x + 400.0) as usize,
            (y_banner - 10.0) as usize,
            [252, 250, 252],
        );
        let img_badge = BgrImage::from_raw(w, h, raw_badge);
        assert!(detect_reward_pin(&img_badge, &ui, col_x, y_banner, paper));
    }

    #[test]
    fn decorative_block_and_shifted_stamp_do_not_drop_completed_card() {
        let Ok(cat) =
            crate::features::catalog::load_from_path(std::path::Path::new("data/catalog.bin"))
        else {
            return;
        };
        let ui = UiTransform::new(1920, 7680);
        let (w, h) = (ui.width as usize, ui.height as usize);
        let col_x = column_origin_x(1);
        let y_banner = 620.0;
        let mut raw = vec![0u8; w * h * 3];
        paint_box(&mut raw, w, 0, 0, w, h, [246, 241, 229]);

        // Stamp `#001` from family 0 above `y_banner`.
        stamp_digits(
            &mut raw,
            w,
            &cat,
            0,
            (col_x, y_banner),
            [0, 0, 1],
            [246, 241, 229],
        );

        // Card title banner (`y_banner..y_banner + 68`) and right-shifted green completion stamp
        // in the newer book layouts.
        paint_box(
            &mut raw,
            w,
            (col_x + 24.0) as usize,
            y_banner as usize,
            (col_x + 410.0) as usize,
            (y_banner + 68.0) as usize,
            [92, 112, 140],
        );
        paint_stamp(&mut raw, &ui, col_x + 288.0, y_banner + 165.0);

        // Non-digit decorative banner/illustration tucked closely below the card (`y_banner + 330..410`),
        // which must not clip the card body or completion stamp above it.
        paint_box(
            &mut raw,
            w,
            (col_x + 24.0) as usize,
            (y_banner + 330.0) as usize,
            (col_x + 410.0) as usize,
            (y_banner + 410.0) as usize,
            [108, 94, 82],
        );

        let img = BgrImage::from_raw(w, h, raw);
        let cards = detect_column_cards(&img, &ui, &cat, 1, 0);
        assert_eq!(
            cards.len(),
            1,
            "expected exactly 1 verified card: {cards:?}"
        );
        assert!(
            cards[0].state.has_checkmark,
            "right-shifted completion stamp must not be clipped by decorative block below"
        );
    }

    #[test]
    fn tall_photo_card_and_book4_dense_title_detect_cards_and_stages() {
        let Ok(cat) =
            crate::features::catalog::load_from_path(std::path::Path::new("data/catalog.bin"))
        else {
            return;
        };
        if cat.course_digits.len() <= 2 {
            return;
        }
        let ui = UiTransform::new(1920, 7680);
        let (w, h) = (ui.width as usize, ui.height as usize);
        let col_x = column_origin_x(2);
        let scrap_bg = [237, 218, 182];
        let card_paper = [250, 241, 225];
        let mut raw = vec![0u8; w * h * 3];
        paint_box(&mut raw, w, 0, 0, w, h, scrap_bg);

        // Card 1: Book 4 right-column `#007` tall photo card (`2/3` in-progress) whose wrapped
        // description and location row push its coral pill to `y_banner + 560..616` and dots to `+636`.
        let y1 = 700.0;
        paint_box(
            &mut raw,
            w,
            (col_x + 40.0) as usize,
            y1 as usize,
            (col_x + 460.0) as usize,
            (y1 + 675.0) as usize,
            card_paper,
        );
        stamp_digits(&mut raw, w, &cat, 2, (col_x, y1), [0, 0, 7], scrap_bg);
        paint_box(
            &mut raw,
            w,
            (col_x + 24.0) as usize,
            y1 as usize,
            (col_x + 420.0) as usize,
            (y1 + 78.0) as usize,
            [159, 92, 69],
        );
        // Inline photograph directly below the title banner.
        paint_box(
            &mut raw,
            w,
            (col_x + 56.0) as usize,
            (y1 + 92.0) as usize,
            (col_x + 436.0) as usize,
            (y1 + 338.0) as usize,
            [108, 92, 134],
        );
        // Cyan location hint above the progress pill must not be mistaken for an active dot.
        paint_box(
            &mut raw,
            w,
            (col_x + 76.0) as usize,
            (y1 + 420.0) as usize,
            (col_x + 260.0) as usize,
            (y1 + 452.0) as usize,
            [91, 183, 193],
        );
        // Coral progress pill at `y1 + 560..616` and 3 tilted stage dots (`[Dark, Dark, Cyan]`).
        paint_box(
            &mut raw,
            w,
            (col_x + 62.0) as usize,
            (y1 + 560.0) as usize,
            (col_x + 325.0) as usize,
            (y1 + 616.0) as usize,
            [240, 221, 207],
        );
        let dot_mid_x = col_x + 216.0;
        let dot_mid_y = y1 + 636.0;
        for j in 1..=3i32 {
            let off = (j as f64 - 2.0) * STAGE_DOT_PITCH_DESIGN;
            let cx = dot_mid_x + off;
            let cy = dot_mid_y + off * CARD_TILT_SIN;
            let color = if j == 3 {
                [82, 188, 219]
            } else {
                [131, 109, 101]
            };
            paint_box(
                &mut raw,
                w,
                (cx - 5.5).round() as usize,
                (cy - 5.5).round() as usize,
                (cx + 5.5).round() as usize,
                (cy + 5.5).round() as usize,
                color,
            );
        }

        // Card 2: Book 4 right-column `#007` compact completed `1/1` card whose dense light-cream
        // title strokes drop middle banner rows to ~0.38 density (previously splitting the banner).
        let y2 = 1600.0;
        paint_box(
            &mut raw,
            w,
            (col_x + 40.0) as usize,
            y2 as usize,
            (col_x + 460.0) as usize,
            (y2 + 350.0) as usize,
            card_paper,
        );
        stamp_digits(&mut raw, w, &cat, 2, (col_x, y2), [0, 0, 7], scrap_bg);
        paint_box(
            &mut raw,
            w,
            (col_x + 24.0) as usize,
            y2 as usize,
            (col_x + 420.0) as usize,
            (y2 + 78.0) as usize,
            [159, 92, 69],
        );
        paint_box(
            &mut raw,
            w,
            (col_x + 68.0) as usize,
            (y2 + 28.0) as usize,
            (col_x + 284.0) as usize,
            (y2 + 56.0) as usize,
            [254, 239, 211],
        );
        paint_stamp(&mut raw, &ui, col_x + 288.0, y2 + 165.0);

        // Standalone decorative framed photo below Card 2 (no `#NNN` digits, pink region inside)
        // must NOT be emitted as a playable card.
        let y3 = 2120.0;
        paint_box(
            &mut raw,
            w,
            (col_x + 16.0) as usize,
            (y3 - 20.0) as usize,
            (col_x + 496.0) as usize,
            (y3 + 286.0) as usize,
            [244, 239, 234],
        );
        paint_box(
            &mut raw,
            w,
            (col_x + 52.0) as usize,
            y3 as usize,
            (col_x + 462.0) as usize,
            (y3 + 257.0) as usize,
            [96, 84, 118],
        );
        paint_box(
            &mut raw,
            w,
            (col_x + 340.0) as usize,
            (y3 + 12.0) as usize,
            (col_x + 440.0) as usize,
            (y3 + 112.0) as usize,
            [242, 166, 158],
        );

        let img = BgrImage::from_raw(w, h, raw);
        let cards = detect_column_cards(&img, &ui, &cat, 2, 2);
        assert_eq!(
            cards.len(),
            2,
            "expected exactly 2 playable cards (standalone photo rejected): {cards:?}"
        );

        assert!(
            score_display_index(&cards[0].digit_scores, 7)
                > score_display_index(&cards[0].digit_scores, 1),
            "tall photo card should match #007 in digit family 2"
        );
        assert_eq!(cards[0].state.pill, Some(PillKind::InProgressCoral));
        assert_eq!(
            cards[0].state.active_dot_by_total[3].map(|(k, _)| k),
            Some(3)
        );
        assert_eq!(resolve_completed_stage(&cards[0].state, 3), 2);

        assert!(
            score_display_index(&cards[1].digit_scores, 7)
                > score_display_index(&cards[1].digit_scores, 1),
            "dense-title card should match #007 in digit family 2"
        );
        assert!(cards[1].state.has_checkmark);
        assert!(!cards[1].state.has_reward_pin);
        assert_eq!(resolve_completed_stage(&cards[1].state, 1), 1);
    }

    fn paint_catalog_icon(
        raw: &mut [u8],
        stride: usize,
        tpl_rgba: &[u8],
        sz: usize,
        cx: f64,
        cy: f64,
        side: f64,
    ) {
        let x0 = (cx - side * 0.5).round() as i32;
        let y0 = (cy - side * 0.5).round() as i32;
        let iside = side.round() as i32;
        let h = raw.len() / (stride * 3);
        for dy in 0..iside {
            let py = y0 + dy;
            if py < 0 || py >= h as i32 {
                continue;
            }
            let ty = ((dy as usize * sz) / iside.max(1) as usize).min(sz - 1);
            for dx in 0..iside {
                let px = x0 + dx;
                if px < 0 || px >= stride as i32 {
                    continue;
                }
                let tx = ((dx as usize * sz) / iside.max(1) as usize).min(sz - 1);
                let to = (ty * sz + tx) * 4;
                let a = tpl_rgba[to + 3] as f64 / 255.0;
                if a <= 0.01 {
                    continue;
                }
                let o = (py as usize * stride + px as usize) * 3;
                raw[o] = (tpl_rgba[to + 2] as f64 * a + raw[o] as f64 * (1.0 - a)).round() as u8;
                raw[o + 1] =
                    (tpl_rgba[to + 1] as f64 * a + raw[o + 1] as f64 * (1.0 - a)).round() as u8;
                raw[o + 2] =
                    (tpl_rgba[to] as f64 * a + raw[o + 2] as f64 * (1.0 - a)).round() as u8;
            }
        }
    }

    #[test]
    fn entrance_tab_and_badge_lock_identify_all_catalog_pages_without_top_tabs() {
        let Ok(cat) =
            crate::features::catalog::load_from_path(std::path::Path::new("data/catalog.bin"))
        else {
            return;
        };
        let ui = UiTransform::new(1920, 1080);
        let (w, h) = (1920usize, 1080usize);

        let mut tabs: Vec<u8> = cat.course_books.iter().map(|b| b.tab_index).collect();
        tabs.sort_unstable();
        tabs.dedup();

        for tab_idx in tabs {
            let mut raw = vec![0u8; w * h * 3];
            paint_box(&mut raw, w, 0, 0, w, h, [168, 162, 152]);

            let tab_books: Vec<&CourseBookEntry> = cat
                .course_books
                .iter()
                .filter(|b| b.tab_index == tab_idx)
                .collect();
            let is_special = tab_books.iter().all(|b| b.themes.len() == 1);

            for book in &tab_books {
                for theme in &book.themes {
                    let (cx, cy, side) = badge_icon_geometry(
                        book.ach_id,
                        is_special,
                        theme.slot_index,
                        book.special_index,
                    );
                    if !is_special && theme.slot_index >= 3 {
                        if book.ach_id == 1 {
                            // Book 1 locked slots render a dark teal silhouette with no progress pill.
                            paint_box(
                                &mut raw,
                                w,
                                (cx - 90.0) as usize,
                                (cy - 90.0) as usize,
                                (cx + 90.0) as usize,
                                (cy + 90.0) as usize,
                                [62, 82, 88],
                            );
                        } else {
                            // Books 4+ locked slots keep the badge artwork while collapsing the yellow pill.
                            paint_catalog_icon(
                                &mut raw,
                                w,
                                &cat.icon_pool[theme.icon_idx],
                                cat.icon_sz,
                                cx,
                                cy,
                                side,
                            );
                        }
                    } else {
                        paint_catalog_icon(
                            &mut raw,
                            w,
                            &cat.icon_pool[theme.icon_idx],
                            cat.icon_sz,
                            cx,
                            cy,
                            side,
                        );
                        if book.ach_id >= 4
                            && let Some([px0, py0, px1, py1]) = entrance_pill_box(
                                book.ach_id,
                                false,
                                theme.slot_index,
                                book.special_index,
                            )
                        {
                            paint_box(
                                &mut raw,
                                w,
                                px0.round() as usize,
                                py0.round() as usize,
                                px1.round() as usize,
                                py1.round() as usize,
                                [246, 202, 98],
                            );
                        }
                    }
                }
            }

            let img = BgrImage::from_raw(w, h, raw);
            let detected = identify_active_entrance_tab(&img, &ui, &cat);
            assert_eq!(
                detected.map(|(t, _)| t),
                Some(tab_idx),
                "failed to identify tab {tab_idx}: got {detected:?}"
            );

            if !is_special {
                let book = tab_books[0];
                let (s0, _) = classify_theme_badge_lock(&img, &ui, &cat, book, &book.themes[0]);
                let (s4, _) = classify_theme_badge_lock(&img, &ui, &cat, book, &book.themes[4]);
                assert_eq!(s0, BadgeLockState::Unlocked, "book {}", book.ach_id);
                assert_eq!(s4, BadgeLockState::Locked, "book {}", book.ach_id);
            }
        }
    }
}
