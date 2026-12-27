use crate::core::Error;
use crate::features::catalog::{
    ASCII_FAMILY_COUNT, LANG_COUNT, PackedTextMask, ScanCatalog, ascii_family_for_lang,
    detect_language_from_anchors, extract_soft_ink, match_text_mask, read_proportional_ascii,
};
use crate::features::scan::modes::readables::layout::{
    COL_XS, HEADER_ANCHOR_CY, HEADER_ANCHOR_X0, HEADER_BG_RGB, HEADER_COUNT_RECT, HEADER_FG_RGB,
    ICON_BOX, LEFT_TABS, PHASE_STRIP_DX0, PHASE_STRIP_DX1, REGION_BOX, ROW_STEP, TILE_BG_RGB,
    TILE_FG_RGB, TITLE_BOX,
};
use crate::features::scan::shared::UiTransform;
use crate::features::scan::shared::visual::refine_phase_offset;
use crate::utils::image;
use crate::vision::ops::{
    downsample_bgr_to_rgb, gaussian_blur_f32, match_template_ccoeff_normed_f32, subtract_clamp_zero,
};
use crate::vision::{BgrImage, FloatImage, Rect};

const SIGNAL_SMOOTH_SIGMA: f64 = 0.8;
const SIGNAL_BLUR_SIGMA: f64 = 2.0;

/// Keep top-2 language candidates when the header anchor margin is tighter than this threshold.
const LANG_TOP2_MARGIN: f32 = 0.06;

/// Weighting between title similarity and region similarity across all catalog books.
const TITLE_WEIGHT: f64 = 0.80;
const REGION_WEIGHT: f64 = 0.20;

#[derive(Debug, Clone)]
pub(super) struct HeaderLangCandidates {
    pub candidates: Vec<(usize, f32)>,
    pub raw_best: (usize, f32),
}

impl HeaderLangCandidates {
    pub(super) fn top_lang(&self) -> Option<usize> {
        self.candidates.first().map(|&(lang, _)| lang)
    }

    pub(super) fn best_score(&self) -> f32 {
        self.candidates.first().map_or(0.0, |&(_, s)| s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum TileOwnership {
    Empty,
    Collected,
    Uncollected,
    Borderline { mean: f64, std: f64 },
}

pub(super) struct TileInks {
    pub region: Vec<u8>,
    pub title: Vec<u8>,
}

#[derive(Debug, Clone)]
pub(super) struct TileScoreSummary {
    pub scores: Vec<f64>,
    pub best_book_idx: usize,
    pub best_score: f64,
    pub margin: f64,
    pub best_region_idx: usize,
    pub best_region_score: f32,
}

fn icon_signal_from_gray(value: &FloatImage) -> FloatImage {
    let smoothed = gaussian_blur_f32(value, SIGNAL_SMOOTH_SIGMA);
    let blurred = gaussian_blur_f32(value, SIGNAL_BLUR_SIGMA);
    subtract_clamp_zero(&smoothed, &blurred)
}

pub(super) fn load_search_template() -> Result<FloatImage, Error> {
    let pixels = image::load_memory(
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/resources/compendium/search.png"
        )),
        "search.png",
    )?;
    let gray = pixels.to_gray().to_f32();
    Ok(icon_signal_from_gray(&gray))
}

/// Match the top-right compendium search header badge (`resources/compendium/search.png`, 0.5x)
/// against the corresponding top-right region at template resolution.
pub(super) fn search_header_score(bgr: &BgrImage, ui: &UiTransform, template: &FloatImage) -> f64 {
    const TOLERANCE: i32 = 4;
    let out_w = template.width() + (2 * TOLERANCE) as usize;
    let out_h = template.height() + (2 * TOLERANCE) as usize;
    let rx = ((905 - TOLERANCE) * 2) as f64;
    let ry = ((18 - TOLERANCE) * 2) as f64;
    let rw = (out_w * 2) as f64;
    let rh = (out_h * 2) as f64;

    let rgb = downsample_bgr_to_rgb(
        bgr,
        ui.px(rx),
        ui.py(ry),
        ui.px(rw),
        ui.py(rh),
        out_w,
        out_h,
    );
    let mut gray_data = Vec::with_capacity(out_w * out_h);
    for px in rgb.as_chunks::<3>().0 {
        let l = 0.299 * px[0] as f32 + 0.587 * px[1] as f32 + 0.114 * px[2] as f32;
        gray_data.push(l);
    }
    let query = icon_signal_from_gray(&FloatImage::from_raw(out_w, out_h, gray_data));
    match_template_ccoeff_normed_f32(&query, template)
        .min_max_loc()
        .max_val
}

fn pixel_rect(ui: &UiTransform, rect: [i32; 4]) -> [i32; 4] {
    rect.map(|v| (v as f64 * ui.scale).round() as i32)
}

/// Measure both selection borders at the native capture scale.
fn tab_selection_border(bgr: &BgrImage, ui: &UiTransform, tab_index: usize) -> f32 {
    let tab = LEFT_TABS[tab_index];
    let cy = (tab[1] + tab[3]) / 2;
    let top_edge = ui.py((cy - 68) as f64).round() as i32;
    let bottom_edge = ui.py((cy + 66) as f64).round() as i32;
    let radius = ui.py(4.0).round().max(1.0) as usize;
    let pad = 3 * radius as i32;
    let strip_top = top_edge - pad;
    let strip_h = bottom_edge + pad - strip_top;
    let [left, _, right, _] = pixel_rect(ui, [52, 0, 180, 0]);
    if strip_top < 0 || strip_top + strip_h > bgr.height() as i32 || bgr.width() < right as usize {
        return 0.0;
    }
    let strip = Rect::new(left, strip_top, right - left, strip_h);
    let value = bgr.crop(strip).to_gray().to_f32();
    let rows = value.reduce_avg_rows(Rect::new(0, 0, strip.width, strip.height));

    let edge = |y: i32| {
        let center = (y - strip_top) as usize;
        let lo = center - radius;
        let hi = center + radius;
        (lo..=hi)
            .map(|i| rows[i] - rows[i - radius].max(rows[i + radius]))
            .fold(0.0f32, f32::max)
    };
    edge(top_edge).min(edge(bottom_edge))
}

pub(super) fn detect_active_left_tab(bgr: &BgrImage, ui: &UiTransform) -> Option<usize> {
    let mut best_idx = 0usize;
    let mut best = 0.0f32;
    let mut second = 0.0f32;

    for idx in 0..LEFT_TABS.len() {
        let score = tab_selection_border(bgr, ui, idx);
        if score > best {
            second = best;
            best = score;
            best_idx = idx;
        } else if score > second {
            second = score;
        }
    }

    if best >= 9.0 && (best >= second * 1.25 || best - second >= 6.0) {
        Some(best_idx)
    } else {
        None
    }
}

/// Detect client language candidates from the readables header title anchor.
/// Keeps top-2 languages when top-1 margin is below `0.06` so page-1 tile confirmations lock it.
pub(super) fn detect_header_language_candidates(
    bgr: &BgrImage,
    ui: &UiTransform,
    catalog: &ScanCatalog,
) -> HeaderLangCandidates {
    let w = catalog.anchor_w;
    let h = catalog.anchor_h;
    if w == 0 || h == 0 {
        return HeaderLangCandidates {
            candidates: vec![(0, 0.0)],
            raw_best: (0, 0.0),
        };
    }

    let scale = if h <= 28 { 2 } else { 1 };
    let top = HEADER_ANCHOR_CY - (h as i32 * scale) / 2;
    let rect = [
        HEADER_ANCHOR_X0,
        top,
        HEADER_ANCHOR_X0 + w as i32 * scale,
        top + h as i32 * scale,
    ];
    let raw_ink = extract_soft_ink(
        bgr,
        pixel_rect(ui, rect),
        HEADER_BG_RGB,
        HEADER_FG_RGB,
        w,
        h,
    );
    let raw_best = detect_language_from_anchors(&raw_ink, w, h, &catalog.ui_anchors_readables);

    let mut ranked: Vec<(usize, f32)> = Vec::with_capacity(LANG_COUNT);
    let mut trimmed = vec![0u8; w * h];
    for (lang, mask) in catalog.ui_anchors_readables.iter().enumerate() {
        let raw_score = match_text_mask(&raw_ink, w, h, mask, 3, 2);

        // Zero columns past the anchor title so an adjacent `(N/758)` counter does not dilute norm.
        trimmed.copy_from_slice(&raw_ink);
        let cut = (mask.active_w as usize + 6).min(w);
        for row in trimmed.chunks_exact_mut(w) {
            row[cut..].fill(0);
        }
        let trim_score = match_text_mask(&trimmed, w, h, mask, 3, 2);
        ranked.push((lang, raw_score.max(trim_score)));
    }

    ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut candidates = vec![ranked[0]];
    if ranked.len() >= 2 && ranked[0].1 - ranked[1].1 < LANG_TOP2_MARGIN && ranked[1].1 > 0.0 {
        candidates.push(ranked[1]);
    }

    HeaderLangCandidates {
        candidates,
        raw_best,
    }
}

/// Extract `(owned, total)` from a header counter string such as `"(123/758)"` or `"123/758"`.
pub(super) fn parse_count_pair(text: &str, expected_total: usize) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut best: Option<(usize, usize, u8)> = None;

    for (slash_idx, &b) in bytes.iter().enumerate() {
        if b != b'/' {
            continue;
        }
        let mut l = slash_idx;
        while l > 0 && bytes[l - 1].is_ascii_digit() {
            l -= 1;
        }
        let mut r = slash_idx + 1;
        while r < bytes.len() && bytes[r].is_ascii_digit() {
            r += 1;
        }
        if l == slash_idx || r == slash_idx + 1 {
            continue;
        }

        let Ok(owned) = text[l..slash_idx].parse::<usize>() else {
            continue;
        };
        let Ok(total) = text[slash_idx + 1..r].parse::<usize>() else {
            continue;
        };
        if total == 0 || owned > total {
            continue;
        }

        let wrapped = l > 0 && bytes[l - 1] == b'(' && r < bytes.len() && bytes[r] == b')';
        let exact_total = expected_total > 0 && total == expected_total;
        let plausible_total = total >= 100 || expected_total == 0;
        if !exact_total && !plausible_total {
            continue;
        }

        let priority = u8::from(exact_total) * 2 + u8::from(wrapped);
        if best.is_none_or(|(_, _, prev_prio)| priority > prev_prio) {
            best = Some((owned, total, priority));
        }
    }

    best.map(|(owned, total, _)| (owned, total))
}

/// Parse `(owned, total)` from the readables header counter using `header_count_glyphs`.
pub(super) fn parse_header_counts(
    bgr: &BgrImage,
    ui: &UiTransform,
    catalog: &ScanCatalog,
    anchor_lang: Option<usize>,
) -> Option<(usize, usize)> {
    let primary_fam = anchor_lang.map_or(0, ascii_family_for_lang);
    let mut families = vec![primary_fam];
    for fallback in [0, 4] {
        if !families.contains(&fallback) && fallback < ASCII_FAMILY_COUNT {
            families.push(fallback);
        }
    }
    let max_glyph_h = families
        .iter()
        .filter_map(|&f| catalog.header_count_glyphs[f].iter().map(|g| g.h).max())
        .max()
        .unwrap_or(0);
    if max_glyph_h == 0 {
        return None;
    }

    let half_scale = max_glyph_h <= 14;
    let expected_total = catalog.readable_books.len();

    let mut slices = Vec::with_capacity(8);
    if let Some(lang) = anchor_lang
        && lang < LANG_COUNT
    {
        let active_w = i32::from(catalog.ui_anchors_readables[lang].active_w);
        if active_w > 0 && active_w + 4 < catalog.anchor_w as i32 {
            let anchor_scale = if catalog.anchor_h <= 28 { 2 } else { 1 };
            let x0 = (HEADER_ANCHOR_X0 + active_w * anchor_scale - 12)
                .clamp(HEADER_COUNT_RECT[0], HEADER_COUNT_RECT[2] - 72);
            let x1 = (x0 + 178).min(HEADER_COUNT_RECT[2]);
            slices.push([x0, HEADER_COUNT_RECT[1], x1, HEADER_COUNT_RECT[3]]);
        }
    }
    // Overlapping sliding windows across `255..980` so both short titles (e.g. English)
    // and wide titles (e.g. German or Spanish) keep `(N/M)` centered inside a low-noise window.
    for x0 in [308, 390, 472, 554, 636, 718, 800] {
        slices.push([
            x0,
            HEADER_COUNT_RECT[1],
            (x0 + 180).min(HEADER_COUNT_RECT[2]),
            HEADER_COUNT_RECT[3],
        ]);
    }

    let mut best: Option<(usize, usize, bool, f32)> = None;
    for rect in slices {
        let raw_w = (rect[2] - rect[0]).max(1) as usize;
        let raw_h = (rect[3] - rect[1]).max(1) as usize;
        let out_w = if half_scale {
            (raw_w / 2).max(1)
        } else {
            raw_w
        };
        let out_h = if half_scale {
            (raw_h / 2).max(1)
        } else {
            raw_h
        };
        let ink = extract_soft_ink(
            bgr,
            pixel_rect(ui, rect),
            HEADER_BG_RGB,
            HEADER_FG_RGB,
            out_w,
            out_h,
        );
        for &fam in &families {
            let Some((text, score)) = read_proportional_ascii(
                &ink,
                out_w,
                out_h,
                &catalog.header_count_glyphs[fam],
                "0123456789/()",
            ) else {
                continue;
            };
            if score < 0.24 {
                continue;
            }
            let Some((owned, total)) = parse_count_pair(&text, expected_total) else {
                continue;
            };
            let exact = expected_total > 0 && total == expected_total;
            if best.is_none_or(|(_, _, prev_exact, prev_s)| {
                (exact && !prev_exact) || (exact == prev_exact && score > prev_s)
            }) {
                best = Some((owned, total, exact, score));
            }
        }
    }

    best.map(|(owned, total, _, _)| (owned, total))
}

fn box_luma_mean_std(bgr: &BgrImage, x0: i32, y0: i32, x1: i32, y1: i32) -> (f64, f64) {
    let sw = bgr.width() as i32;
    let sh = bgr.height() as i32;
    let lx = x0.clamp(0, sw);
    let rx = x1.clamp(lx, sw);
    let ty = y0.clamp(0, sh);
    let by = y1.clamp(ty, sh);
    if rx <= lx || by <= ty {
        return (0.0, 0.0);
    }

    let bytes = bgr.as_bytes();
    let stride = bgr.width();
    let mut sum = 0.0;
    let mut sq = 0.0;
    let mut count = 0usize;
    for y in ty..by {
        let row = y as usize * stride;
        for x in lx..rx {
            let o = (row + x as usize) * 3;
            let l =
                0.299 * bytes[o + 2] as f64 + 0.587 * bytes[o + 1] as f64 + 0.114 * bytes[o] as f64;
            sum += l;
            sq += l * l;
            count += 1;
        }
    }

    let n = count as f64;
    let mean = sum / n;
    let std = (sq / n - mean * mean).max(0.0).sqrt();
    (mean, std)
}

/// Classify a tile slot at `(x0, y0)` into `Empty`, `Collected`, `Uncollected`, or `Borderline`.
pub(super) fn classify_tile(bgr: &BgrImage, ui: &UiTransform, x0: f64, y0: f64) -> TileOwnership {
    let bx = x0.round() as i32;
    let by = y0.round() as i32;
    let [left, top, right, bottom] = pixel_rect(
        ui,
        [
            bx + ICON_BOX[0],
            by + ICON_BOX[1],
            bx + ICON_BOX[2],
            by + ICON_BOX[3],
        ],
    );
    let (mean, std) = box_luma_mean_std(bgr, left, top, right, bottom);

    if mean > 200.0 && std < 14.0 {
        return TileOwnership::Empty;
    }
    if mean > 125.0 && std > 35.0 {
        return TileOwnership::Collected;
    }
    if mean < 114.0 && std < 32.0 {
        return TileOwnership::Uncollected;
    }
    TileOwnership::Borderline { mean, std }
}

pub(super) fn resolve_borderline_collected(mean: f64, std: f64) -> bool {
    mean >= 120.0 && std >= 34.0
}

pub(super) fn extract_tile_inks(
    bgr: &BgrImage,
    ui: &UiTransform,
    catalog: &ScanCatalog,
    x0: f64,
    y0: f64,
) -> TileInks {
    let bx = x0.round() as i32;
    let by = y0.round() as i32;

    let rw = catalog.region_mask_w;
    let rh = catalog.region_mask_h;
    let r_scale = if rh <= 20 { 2 } else { 1 };
    let region_rect = [
        bx + REGION_BOX[0],
        by + REGION_BOX[1],
        bx + REGION_BOX[0] + rw as i32 * r_scale,
        by + REGION_BOX[1] + rh as i32 * r_scale,
    ];
    let region = extract_soft_ink(
        bgr,
        pixel_rect(ui, region_rect),
        TILE_BG_RGB,
        TILE_FG_RGB,
        rw,
        rh,
    );

    let tw = catalog.book_mask_w;
    let th = catalog.book_mask_h;
    let t_scale = if th <= 36 { 2 } else { 1 };
    let title_rect = [
        bx + TITLE_BOX[0],
        by + TITLE_BOX[1],
        bx + TITLE_BOX[0] + tw as i32 * t_scale,
        by + TITLE_BOX[1] + th as i32 * t_scale,
    ];
    let title = extract_soft_ink(
        bgr,
        pixel_rect(ui, title_rect),
        TILE_BG_RGB,
        TILE_FG_RGB,
        tw,
        th,
    );

    TileInks { region, title }
}

const BOOK_TITLE_MAX_DX: i32 = 12;
const BOOK_TITLE_MAX_DY: i32 = 6;

/// Subtract the flat parchment background ink floor estimated from the lower 45% histogram
/// quantiles of a title box (even the densest two-line title leaves >54% background pixels),
/// preventing uniform card grain from biasing uncentered cosine scores toward dense two-line masks.
fn denoise_title_ink(raw_ink: &[u8], out: &mut Vec<u8>) {
    out.clear();
    if raw_ink.is_empty() {
        return;
    }

    let mut hist = [0u32; 256];
    for &v in raw_ink {
        hist[usize::from(v)] += 1;
    }

    let n = raw_ink.len() as u32;
    let t25 = n / 4;
    let t45 = (n * 45) / 100;
    let mut acc = 0u32;
    let mut p25 = 0u8;
    let mut p45 = 0u8;
    let mut got25 = false;
    for (val, &cnt) in hist.iter().enumerate() {
        acc += cnt;
        if !got25 && acc > t25 {
            p25 = val as u8;
            got25 = true;
        }
        if acc > t45 {
            p45 = val as u8;
            break;
        }
    }

    if p45 == 0 {
        out.extend_from_slice(raw_ink);
        return;
    }

    let spread = (p45 - p25).max(2);
    let floor = p45.saturating_add(spread).saturating_add(2);
    out.extend(raw_ink.iter().map(|&v| v.saturating_sub(floor)));
}

/// Coarse-to-fine book title mask matching using the exact same cosine similarity and
/// unexplained-ink norm as `catalog::match_text_mask(..., 12, 6)`, searching an even 2px grid
/// first and then refining 1px 8-neighbors around the top coarse peak(s).
fn match_book_title_mask_with_scratch(
    obs_ink: &[u8],
    obs_w: usize,
    obs_h: usize,
    obs_total_sq: u64,
    mask: &PackedTextMask,
    strokes: &mut Vec<(i16, i16, u32)>,
) -> f32 {
    if obs_w == 0
        || obs_ink.len() != obs_w * obs_h
        || obs_total_sq == 0
        || mask.active_w == 0
        || mask.w == 0
    {
        return 0.0;
    }

    let width = (usize::from(mask.active_w.max(16)) + 8 + BOOK_TITLE_MAX_DX as usize).min(obs_w);
    strokes.clear();
    let mut energy = 0u64;
    for (y, row) in mask.pixels.chunks_exact(mask.w as usize).enumerate() {
        for (x, &v) in row.iter().take(width).enumerate() {
            if v != 0 {
                strokes.push((x as i16, y as i16, u32::from(v)));
                energy += u64::from(v).pow(2);
            }
        }
    }
    if energy == 0 {
        return 0.0;
    }

    let eval_shift = |dx: i32, dy: i32| -> u64 {
        let mut dot = 0u64;
        for &(x, y, v) in strokes.as_slice() {
            let ux = (i32::from(x) + dx) as usize;
            let uy = (i32::from(y) + dy) as usize;
            if ux < width && uy < obs_h {
                dot += u64::from(v) * u64::from(obs_ink[uy * obs_w + ux]);
            }
        }
        dot
    };

    // Stage 1: coarse 2px grid using a 2x2 local cell max so even 1px-thin glyph stems at odd
    // `(dx, dy)` shifts peak reliably before exact 1px refinement in Stage 2.
    let eval_coarse_cell = |dx: i32, dy: i32| -> u64 {
        let mut dot = 0u64;
        for &(x, y, v) in strokes.as_slice() {
            let ux0 = i32::from(x) + dx;
            let uy0 = i32::from(y) + dy;
            let mut cell_max = 0u8;
            for oy in 0..=1 {
                let uy = (uy0 + oy) as usize;
                if uy >= obs_h {
                    continue;
                }
                let row_off = uy * obs_w;
                for ox in 0..=1 {
                    let ux = (ux0 + ox) as usize;
                    if ux < width {
                        let px = obs_ink[row_off + ux];
                        if px > cell_max {
                            cell_max = px;
                        }
                    }
                }
            }
            dot += u64::from(v) * u64::from(cell_max);
        }
        dot
    };

    let mut peak1 = (0u64, 0i32, 0i32);
    let mut peak2 = (0u64, 0i32, 0i32);
    for dy in (-BOOK_TITLE_MAX_DY..=BOOK_TITLE_MAX_DY).step_by(2) {
        for dx in (-BOOK_TITLE_MAX_DX..=BOOK_TITLE_MAX_DX).step_by(2) {
            let dot = eval_coarse_cell(dx, dy);
            if dot > peak1.0 {
                peak2 = peak1;
                peak1 = (dot, dx, dy);
            } else if dot > peak2.0 {
                peak2 = (dot, dx, dy);
            }
        }
    }

    let denom = (energy as f32 * obs_total_sq as f32).sqrt();
    let mut best = 0u64;

    // Stage 2: evaluate exact 1px 3x3 neighborhoods around the top-2 coarse cell peaks.
    let (_, dx1, dy1) = peak1;
    let y1_lo = (dy1 - 1).max(-BOOK_TITLE_MAX_DY);
    let y1_hi = (dy1 + 1).min(BOOK_TITLE_MAX_DY);
    let x1_lo = (dx1 - 1).max(-BOOK_TITLE_MAX_DX);
    let x1_hi = (dx1 + 1).min(BOOK_TITLE_MAX_DX);
    for dy in y1_lo..=y1_hi {
        for dx in x1_lo..=x1_hi {
            best = best.max(eval_shift(dx, dy));
        }
    }

    let (dot2, dx2, dy2) = peak2;
    if dot2 > 0 {
        let y2_lo = (dy2 - 1).max(-BOOK_TITLE_MAX_DY);
        let y2_hi = (dy2 + 1).min(BOOK_TITLE_MAX_DY);
        let x2_lo = (dx2 - 1).max(-BOOK_TITLE_MAX_DX);
        let x2_hi = (dx2 + 1).min(BOOK_TITLE_MAX_DX);
        for dy in y2_lo..=y2_hi {
            for dx in x2_lo..=x2_hi {
                if (dx - dx1).abs() <= 1 && (dy - dy1).abs() <= 1 {
                    continue;
                }
                best = best.max(eval_shift(dx, dy));
            }
        }
    }

    best as f32 / denom
}

#[cfg(test)]
fn match_book_title_mask(obs_ink: &[u8], w: usize, h: usize, mask: &PackedTextMask) -> f32 {
    let obs_total_sq = obs_ink.iter().map(|&v| u64::from(v).pow(2)).sum::<u64>();
    let mut strokes = Vec::new();
    match_book_title_mask_with_scratch(obs_ink, w, h, obs_total_sq, mask, &mut strokes)
}

/// Score a collected tile against all catalog books by combining region-mask similarity
/// and title-mask similarity for a candidate language.
pub(super) fn score_tile_for_lang(
    inks: &TileInks,
    catalog: &ScanCatalog,
    lang: usize,
) -> TileScoreSummary {
    let n_regions = catalog.readable_regions.len();
    let n_books = catalog.readable_books.len();
    if n_regions == 0 || n_books == 0 || lang >= LANG_COUNT {
        return TileScoreSummary {
            scores: vec![-1.0; n_books],
            best_book_idx: 0,
            best_score: -1.0,
            margin: 0.0,
            best_region_idx: 0,
            best_region_score: 0.0,
        };
    }

    let mut region_scores = vec![0.0f32; n_regions];
    let mut best_region_idx = 0usize;
    let mut best_region_score = f32::NEG_INFINITY;
    let rw = catalog.region_mask_w;
    let rh = catalog.region_mask_h;
    let mut trimmed_reg = vec![0u8; rw * rh];
    for (r_idx, reg) in catalog.readable_regions.iter().enumerate() {
        let mask = &reg.masks[lang];
        trimmed_reg.copy_from_slice(&inks.region);
        let cut = (mask.active_w as usize + 8).min(rw);
        for row in trimmed_reg.chunks_exact_mut(rw) {
            row[cut..].fill(0);
        }
        let s = match_text_mask(&trimmed_reg, rw, rh, mask, 5, 3);
        region_scores[r_idx] = s;
        if s > best_region_score {
            best_region_score = s;
            best_region_idx = r_idx;
        }
    }

    let mut denoised_title = Vec::with_capacity(inks.title.len());
    denoise_title_ink(&inks.title, &mut denoised_title);
    let obs_title_sq = denoised_title
        .iter()
        .map(|&v| u64::from(v).pow(2))
        .sum::<u64>();
    let mut strokes = Vec::with_capacity(1024);
    let mut scores = Vec::with_capacity(n_books);
    for book in &catalog.readable_books {
        let r_idx = book.region_idx as usize;
        let t_score = match_book_title_mask_with_scratch(
            &denoised_title,
            catalog.book_mask_w,
            catalog.book_mask_h,
            obs_title_sq,
            &book.title_masks[lang],
            &mut strokes,
        );
        let r_score = region_scores.get(r_idx).copied().unwrap_or(0.0);
        scores.push(TITLE_WEIGHT * f64::from(t_score) + REGION_WEIGHT * f64::from(r_score));
    }

    let (best_book_idx, best_score, margin) = summarize_book_scores(&scores);

    TileScoreSummary {
        scores,
        best_book_idx,
        best_score,
        margin,
        best_region_idx,
        best_region_score,
    }
}

pub fn summarize_book_scores(scores: &[f64]) -> (usize, f64, f64) {
    let mut best_idx = 0usize;
    let mut best_score = f64::NEG_INFINITY;
    let mut second_score = f64::NEG_INFINITY;
    for (idx, &s) in scores.iter().enumerate() {
        if s > best_score {
            second_score = best_score;
            best_score = s;
            best_idx = idx;
        } else if s > second_score {
            second_score = s;
        }
    }
    let margin = if second_score.is_finite() {
        (best_score - second_score).max(0.0)
    } else {
        best_score.max(0.0)
    };
    (best_idx, best_score, margin)
}

/// Sample a 1D vertical luminance profile across the clean right margins of visible tile rows.
/// Captured on page 0 where `FIRST_ROW_Y` is exact, then used to lock scrolled rows without bias.
pub(super) fn sample_row_border_profile(
    bgr: &BgrImage,
    ui: &UiTransform,
    row_ys: &[f64],
) -> Vec<f64> {
    let step = ROW_STEP as usize;
    let mut profile = vec![0.0f64; step];
    let sw = bgr.width() as i32;
    let sh = bgr.height() as i32;
    if sw <= 0 || sh <= 0 || row_ys.is_empty() {
        return profile;
    }

    let bytes = bgr.as_bytes();
    let stride = bgr.width();
    let mut counts = vec![0usize; step];

    for &ry in row_ys {
        for col_x in COL_XS {
            if matches!(classify_tile(bgr, ui, col_x, ry), TileOwnership::Empty) {
                continue;
            }
            let x0 = ui.px(col_x + PHASE_STRIP_DX0).round() as i32;
            let x1 = ui.px(col_x + PHASE_STRIP_DX1).round() as i32;
            if x0 < 0 || x1 > sw {
                continue;
            }
            for dy in 0..step {
                let y = ui.py(ry + dy as f64).round() as i32;
                if y < 0 || y >= sh {
                    continue;
                }
                let row = y as usize * stride;
                let mut sum = 0.0;
                let mut n = 0usize;
                let mut x = x0;
                while x < x1 {
                    let o = (row + x as usize) * 3;
                    sum += 0.299 * bytes[o + 2] as f64
                        + 0.587 * bytes[o + 1] as f64
                        + 0.114 * bytes[o] as f64;
                    n += 1;
                    x += 2;
                }
                if n > 0 {
                    profile[dy] += sum / n as f64;
                    counts[dy] += 1;
                }
            }
        }
    }

    for (val, cnt) in profile.iter_mut().zip(counts.iter()) {
        if *cnt > 0 {
            *val /= *cnt as f64;
        }
    }
    profile
}

/// Lock vertical row phase on scrolled pages by correlating the clean tile-margin profile
/// against page 0's reference border profile.
pub(super) fn refine_readable_phase(
    bgr: &BgrImage,
    ui: &UiTransform,
    row_ys: &[f64],
    ref_profile: &[f64],
) -> f64 {
    let step = ROW_STEP as usize;
    if row_ys.is_empty() || ref_profile.len() != step {
        return 0.0;
    }

    let n = step as f64;
    let ref_mean = ref_profile.iter().sum::<f64>() / n;
    let ref_var: f64 = ref_profile
        .iter()
        .map(|&v| {
            let d = v - ref_mean;
            d * d
        })
        .sum();
    if ref_var < 16.0 {
        return 0.0;
    }
    let ref_norm = ref_var.sqrt();

    refine_phase_offset(8, 0.05, |delta| {
        let shifted: Vec<f64> = row_ys.iter().map(|&ry| ry + delta).collect();
        let cur = sample_row_border_profile(bgr, ui, &shifted);
        let cur_mean = cur.iter().sum::<f64>() / n;
        let mut dot = 0.0;
        let mut cur_var = 0.0;
        for (&a, &b) in cur.iter().zip(ref_profile.iter()) {
            let da = a - cur_mean;
            let db = b - ref_mean;
            dot += da * db;
            cur_var += da * da;
        }
        if cur_var < 16.0 {
            0.0
        } else {
            dot / (cur_var.sqrt() * ref_norm)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_header_count_pairs_with_and_without_parens() {
        assert_eq!(parse_count_pair("(123/758)", 758), Some((123, 758)));
        assert_eq!(parse_count_pair("123/758", 758), Some((123, 758)));
        assert_eq!(parse_count_pair("1(0/758)", 758), Some((0, 758)));
        assert_eq!(parse_count_pair("1/2 (420/758)", 758), Some((420, 758)));
        assert_eq!(parse_count_pair("(758/758)", 758), Some((758, 758)));
        assert_eq!(parse_count_pair("(900/758)", 758), None);
        assert_eq!(parse_count_pair("no numbers", 758), None);
        // Wide headers (e.g. German ~520 px title + counter ending past x=900) must fit HEADER_COUNT_RECT.
        assert!(HEADER_COUNT_RECT[2] >= 950);
    }

    #[test]
    fn classifies_empty_collected_and_uncollected_tiles() {
        let mut raw = vec![0u8; 600 * 220 * 3];
        // Empty parchment: bright & flat (#EDE3D2 -> BGR 210, 227, 237)
        for px in raw.as_chunks_mut::<3>().0 {
            px[0] = 210;
            px[1] = 227;
            px[2] = 237;
        }
        let empty = BgrImage::from_raw(600, 220, raw.clone());
        assert_eq!(
            classify_tile(&empty, &UiTransform::new(1920, 3840), 0.0, 0.0),
            TileOwnership::Empty
        );

        // Uncollected charcoal silhouette inside icon box [41..137, 34..146]
        let mut uncol_raw = raw.clone();
        for y in 34..146 {
            for x in 41..137 {
                let o = (y * 600 + x) * 3;
                let v = if (x + y) % 5 == 0 { 68u8 } else { 52u8 };
                uncol_raw[o] = v;
                uncol_raw[o + 1] = v;
                uncol_raw[o + 2] = v;
            }
        }
        let uncol = BgrImage::from_raw(600, 220, uncol_raw);
        assert_eq!(
            classify_tile(&uncol, &UiTransform::new(1920, 3840), 0.0, 0.0),
            TileOwnership::Uncollected
        );

        // Collected book: bright pages + darker spine/outline (high mean, high std)
        let mut col_raw = raw;
        for y in 34..146 {
            for x in 41..137 {
                let o = (y * 600 + x) * 3;
                let v = if x < 70 { 85u8 } else { 235u8 };
                col_raw[o] = v;
                col_raw[o + 1] = v;
                col_raw[o + 2] = v;
            }
        }
        let col = BgrImage::from_raw(600, 220, col_raw);
        assert_eq!(
            classify_tile(&col, &UiTransform::new(1920, 3840), 0.0, 0.0),
            TileOwnership::Collected
        );
    }

    #[test]
    fn detects_active_left_tab_by_selection_frame_borders() {
        let ui = UiTransform::new(1360, 2720);
        let mut frame = BgrImage::from_raw(180, 580, vec![60; 180 * 580 * 3]);
        // Native capture coordinates for the edges of the fourth tab.
        frame.fill_rect(Rect::new(35, 419, 94, 2), [170; 3]);
        frame.fill_rect(Rect::new(35, 514, 94, 2), [170; 3]);
        assert_eq!(detect_active_left_tab(&frame, &ui), Some(3));
    }

    #[test]
    fn coarse_to_fine_book_title_mask_matches_exact_across_odd_shifts() {
        let (w, h) = (152usize, 26usize);
        let mut raw = vec![0u8; w * h];

        // Paint smooth anti-aliased multi-stroke synthetic title glyphs in `x = 12..86, y = 7..19`.
        let mut paint_stroke = |x: usize, y: usize| {
            for dy in -1i32..=1 {
                for dx in -1i32..=1 {
                    let nx = (x as i32 + dx) as usize;
                    let ny = (y as i32 + dy) as usize;
                    if nx < w && ny < h {
                        let v = match dx.abs() + dy.abs() {
                            0 => 255u8,
                            1 => 170u8,
                            _ => 85u8,
                        };
                        let slot = &mut raw[ny * w + nx];
                        if v > *slot {
                            *slot = v;
                        }
                    }
                }
            }
        };

        for gx in [16usize, 30, 46, 62, 78] {
            for y in 8..=17 {
                paint_stroke(gx, y);
            }
            for x in gx..=(gx + 6) {
                paint_stroke(x, 8);
                paint_stroke(x, 13);
            }
            for k in 0..=6 {
                paint_stroke(gx + k, 11 + k);
            }
        }

        let mask = PackedTextMask {
            w: w as u16,
            h: h as u16,
            active_w: 90,
            pixels: raw,
        };

        for (dx, dy) in [
            (0i32, 0i32),
            (5, -3),
            (-7, 3),
            (9, 0),
            (11, -5),
            (-12, 6),
            (1, -1),
            (-3, 2),
        ] {
            let mut obs = vec![0u8; w * h];
            for y in 0..h {
                for x in 0..w {
                    let v = mask.pixels[y * w + x];
                    if v == 0 {
                        continue;
                    }
                    let nx = x as i32 + dx;
                    let ny = y as i32 + dy;
                    if (0..w as i32).contains(&nx) && (0..h as i32).contains(&ny) {
                        obs[ny as usize * w + nx as usize] = v;
                    }
                }
            }
            let exact = match_text_mask(&obs, w, h, &mask, BOOK_TITLE_MAX_DX, BOOK_TITLE_MAX_DY);
            let fast = match_book_title_mask(&obs, w, h, &mask);
            assert!(
                exact > 0.70 && (fast - exact).abs() < 1e-5,
                "shift=({dx},{dy}): fast={fast:.6} vs exact={exact:.6}"
            );
        }

        assert_eq!(match_book_title_mask(&vec![0u8; w * h], w, h, &mask), 0.0);
    }

    #[test]
    fn denoise_title_ink_prevents_dense_two_line_mask_from_stealing_short_title() {
        let (w, h) = (152usize, 26usize);
        let mut short_px = vec![0u8; w * h];
        for gx in [0usize, 11, 22] {
            for y in 8..=16 {
                short_px[y * w + gx + 2] = 255;
            }
            for x in gx..=(gx + 6) {
                short_px[9 * w + x] = 255;
                short_px[14 * w + x] = 170;
            }
        }
        let short_mask = PackedTextMask {
            w: w as u16,
            h: h as u16,
            active_w: 30,
            pixels: short_px,
        };

        let mut dense_px = vec![0u8; w * h];
        for line_y in [2usize, 15] {
            for gx in (4..144).step_by(7) {
                for y in line_y..=(line_y + 7) {
                    dense_px[y * w + gx + 2] = 255;
                }
                for x in gx..=(gx + 5) {
                    dense_px[(line_y + 1) * w + x] = 255;
                    dense_px[(line_y + 5) * w + x] = 170;
                }
            }
        }
        let dense_mask = PackedTextMask {
            w: w as u16,
            h: h as u16,
            active_w: 146,
            pixels: dense_px,
        };

        let mut raw_obs = vec![0u8; w * h];
        for (i, slot) in raw_obs.iter_mut().enumerate() {
            *slot = 34 + ((i * 7 + 3) % 11) as u8;
        }
        for y in 0..h {
            for x in 0..w {
                let v = short_mask.pixels[y * w + x];
                if v > 0 && x + 9 < w {
                    raw_obs[y * w + (x + 9)] = ((u16::from(v) * 65 / 100) + 38).min(255) as u8;
                }
            }
        }

        let mut denoised = Vec::new();
        denoise_title_ink(&raw_obs, &mut denoised);
        let short_score = match_book_title_mask(&denoised, w, h, &short_mask);
        let dense_score = match_book_title_mask(&denoised, w, h, &dense_mask);
        assert!(
            short_score > 0.90 && short_score > dense_score + 0.40,
            "short={short_score:.4} vs dense={dense_score:.4}"
        );
    }
}
