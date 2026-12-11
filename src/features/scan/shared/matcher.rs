use crate::features::catalog::{CatalogItem, ScanCatalog};

/// Inclusive-start, exclusive-end sub-rectangle within a downsampled `icon_sz x icon_sz` patch,
/// excluding outer card frames or overlays from both background estimation and ZNCC scoring.
#[derive(Debug, Clone, Copy)]
pub struct IconBounds {
    pub x0: usize,
    pub x1: usize,
    pub y0: usize,
    pub y1: usize,
}

impl IconBounds {
    pub const fn new(x0: usize, x1: usize, y0: usize, y1: usize) -> Self {
        Self { x0, x1, y0, y1 }
    }

    fn clamped(self, sz: usize) -> Self {
        let x1 = self.x1.min(sz);
        let y1 = self.y1.min(sz);
        let x0 = self.x0.min(x1);
        let y0 = self.y0.min(y1);
        Self { x0, x1, y0, y1 }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct VerticalBg {
    pub top: [f64; 3],
    pub bot: [f64; 3],
}

impl VerticalBg {
    pub const fn flat(rgb: [f64; 3]) -> Self {
        Self { top: rgb, bot: rgb }
    }

    #[inline]
    pub fn at(self, u: f64) -> [f64; 3] {
        [
            self.top[0] + (self.bot[0] - self.top[0]) * u,
            self.top[1] + (self.bot[1] - self.top[1]) * u,
            self.top[2] + (self.bot[2] - self.top[2]) * u,
        ]
    }
}

#[derive(Debug, Clone, Copy)]
pub struct IconMatch {
    #[allow(dead_code)]
    pub item_index: usize,
    #[allow(dead_code)]
    pub obfs_id: u32,
    pub score: f64,
    pub margin: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct ResolvedMatch {
    pub obfs_id: u32,
    pub score: f64,
    pub margin: f64,
}

pub fn median_rgb(rs: &mut [u8], gs: &mut [u8], bs: &mut [u8]) -> [f64; 3] {
    if rs.is_empty() {
        return [0.0; 3];
    }
    rs.sort_unstable();
    gs.sort_unstable();
    bs.sort_unstable();
    let mid = rs.len() / 2;
    [rs[mid] as f64, gs[mid] as f64, bs[mid] as f64]
}

pub fn estimate_border_bg(cap_rgb: &[u8], w: usize, h: usize) -> [f64; 3] {
    if w == 0 || h == 0 {
        return [0.0; 3];
    }
    let mut rs = Vec::with_capacity(2 * (w + h));
    let mut gs = Vec::with_capacity(2 * (w + h));
    let mut bs = Vec::with_capacity(2 * (w + h));
    for y in 0..h {
        for x in 0..w {
            if x == 0 || x + 1 == w || y == 0 || y + 1 == h {
                let o = (y * w + x) * 3;
                rs.push(cap_rgb[o]);
                gs.push(cap_rgb[o + 1]);
                bs.push(cap_rgb[o + 2]);
            }
        }
    }
    median_rgb(&mut rs, &mut gs, &mut bs)
}

/// Estimate a linear top-to-bottom background gradient from the upper and lower border bands
/// of `x0..x1, y0..y1`, detrending card parchment/backdrop gradients without stored templates.
pub fn estimate_region_vertical_bg(
    cap_rgb: &[u8],
    stride_w: usize,
    x0: usize,
    x1: usize,
    y0: usize,
    y1: usize,
) -> VerticalBg {
    if x1 <= x0 || y1 <= y0 {
        return VerticalBg::flat([0.0; 3]);
    }
    let span = x1 - x0;
    let mut r_top = Vec::with_capacity(span + 6);
    let mut g_top = Vec::with_capacity(span + 6);
    let mut b_top = Vec::with_capacity(span + 6);
    let mut r_bot = Vec::with_capacity(span + 6);
    let mut g_bot = Vec::with_capacity(span + 6);
    let mut b_bot = Vec::with_capacity(span + 6);

    for x in x0..x1 {
        let ot = (y0 * stride_w + x) * 3;
        r_top.push(cap_rgb[ot]);
        g_top.push(cap_rgb[ot + 1]);
        b_top.push(cap_rgb[ot + 2]);

        let ob = ((y1 - 1) * stride_w + x) * 3;
        r_bot.push(cap_rgb[ob]);
        g_bot.push(cap_rgb[ob + 1]);
        b_bot.push(cap_rgb[ob + 2]);
    }

    let side_rows = 3.min((y1 - y0).saturating_sub(1));
    for dy in 1..=side_rows {
        for x in [x0, x1 - 1] {
            let ot = ((y0 + dy) * stride_w + x) * 3;
            r_top.push(cap_rgb[ot]);
            g_top.push(cap_rgb[ot + 1]);
            b_top.push(cap_rgb[ot + 2]);

            let ob = ((y1 - 1 - dy) * stride_w + x) * 3;
            r_bot.push(cap_rgb[ob]);
            g_bot.push(cap_rgb[ob + 1]);
            b_bot.push(cap_rgb[ob + 2]);
        }
    }

    VerticalBg {
        top: median_rgb(&mut r_top, &mut g_top, &mut b_top),
        bot: median_rgb(&mut r_bot, &mut g_bot, &mut b_bot),
    }
}

/// Joint RGB ZNCC minus optional foreground chroma L1 penalty (`chroma_weight > 0` separates
/// same-silhouette recolors in Glow Up without hurting sepia-tinted Sketches cards).
pub fn score_icon(
    cap_rgb: &[u8],
    bg_grad: VerticalBg,
    tpl_rgba: &[u8],
    sz: usize,
    bounds: IconBounds,
    chroma_weight: f64,
) -> f64 {
    let b = bounds.clamped(sz);
    let n = ((b.x1 - b.x0) * (b.y1 - b.y0)) as f64;
    if n <= 1.0 {
        return 0.0;
    }
    let y_span = (b.y1 - 1 - b.y0).max(1) as f64;
    let mut sum_c = [0.0f64; 3];
    let mut sum_t = [0.0f64; 3];
    let mut sq_c = [0.0f64; 3];
    let mut sq_t = [0.0f64; 3];
    let mut dot = [0.0f64; 3];
    let mut chroma_sum = 0.0f64;
    let mut fg_count = 0usize;

    for y in b.y0..b.y1 {
        let bg = bg_grad.at((y - b.y0) as f64 / y_span);
        for x in b.x0..b.x1 {
            let idx = y * sz + x;
            let co = idx * 3;
            let to = idx * 4;
            let cr = cap_rgb[co] as f64;
            let cg = cap_rgb[co + 1] as f64;
            let cb = cap_rgb[co + 2] as f64;

            let a_u8 = tpl_rgba[to + 3];
            let alpha = a_u8 as f64 / 255.0;
            let inv = 1.0 - alpha;
            let tr = tpl_rgba[to] as f64 * alpha + bg[0] * inv;
            let tg = tpl_rgba[to + 1] as f64 * alpha + bg[1] * inv;
            let tb = tpl_rgba[to + 2] as f64 * alpha + bg[2] * inv;

            let c = [cr, cg, cb];
            let t = [tr, tg, tb];
            for ch in 0..3 {
                sum_c[ch] += c[ch];
                sum_t[ch] += t[ch];
                sq_c[ch] += c[ch] * c[ch];
                sq_t[ch] += t[ch] * t[ch];
                dot[ch] += c[ch] * t[ch];
            }

            if chroma_weight > 0.0 && a_u8 >= 200 {
                chroma_sum += ((cr - cg) - (tr - tg)).abs() + ((cr - cb) - (tr - tb)).abs();
                fg_count += 1;
            }
        }
    }

    let mut num = 0.0;
    let mut var_c = 0.0;
    let mut var_t = 0.0;
    for ch in 0..3 {
        num += dot[ch] - (sum_c[ch] * sum_t[ch]) / n;
        var_c += (sq_c[ch] - (sum_c[ch] * sum_c[ch]) / n).max(0.0);
        var_t += (sq_t[ch] - (sum_t[ch] * sum_t[ch]) / n).max(0.0);
    }
    let den = (var_c * var_t).sqrt();
    let zncc = if den > 1e-6 { num / den } else { 0.0 };

    let chroma_penalty = if chroma_weight > 0.0 && fg_count > 0 {
        chroma_weight * (chroma_sum / fg_count as f64)
    } else {
        0.0
    };
    zncc - chroma_penalty
}

/// Match a captured 24x24 RGB icon patch against a slice of catalog items.
pub fn match_items(
    cap_rgb: &[u8],
    items: &[CatalogItem],
    catalog: &ScanCatalog,
    bounds: IconBounds,
    chroma_weight: f64,
) -> Option<IconMatch> {
    if items.is_empty() {
        return None;
    }
    let b = bounds.clamped(catalog.icon_sz);
    let bg = estimate_region_vertical_bg(cap_rgb, catalog.icon_sz, b.x0, b.x1, b.y0, b.y1);
    let mut best_idx = 0usize;
    let mut best_score = f64::NEG_INFINITY;
    let mut second_score = f64::NEG_INFINITY;

    for (idx, item) in items.iter().enumerate() {
        let s = score_icon(
            cap_rgb,
            bg,
            &catalog.icon_pool[item.icon_idx],
            catalog.icon_sz,
            b,
            chroma_weight,
        );
        if s > best_score {
            second_score = best_score;
            best_score = s;
            best_idx = idx;
        } else if s > second_score {
            second_score = s;
        }
    }

    let margin = if second_score.is_finite() {
        best_score - second_score
    } else {
        best_score
    };
    Some(IconMatch {
        item_index: best_idx,
        obfs_id: items[best_idx].obfs_id,
        score: best_score,
        margin,
    })
}

/// Compute full score vector for one captured icon against a candidate slice (used for 1-to-1 resolution).
pub fn score_all_items(
    cap_rgb: &[u8],
    items: &[CatalogItem],
    catalog: &ScanCatalog,
    bounds: IconBounds,
    chroma_weight: f64,
) -> Vec<f64> {
    let b = bounds.clamped(catalog.icon_sz);
    let bg = estimate_region_vertical_bg(cap_rgb, catalog.icon_sz, b.x0, b.x1, b.y0, b.y1);
    items
        .iter()
        .map(|item| {
            score_icon(
                cap_rgb,
                bg,
                &catalog.icon_pool[item.icon_idx],
                catalog.icon_sz,
                b,
                chroma_weight,
            )
        })
        .collect()
}

/// Extract `(best_score, margin, top1_obfs_id)` from a score vector aligned with `items`.
pub fn summarize_scores(scores: &[f64], items: &[CatalogItem]) -> (f64, f64, u32) {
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
    let top1_id = items.get(best_idx).map(|it| it.obfs_id).unwrap_or(0);
    (best_score, margin, top1_id)
}

/// Resolve a category's captured cards 1-to-1 against its catalog items via exact global maximum-weight
/// bipartite matching (Kuhn-Munkres / Hungarian algorithm). Guarantees no two cards in the same category
/// map to the same item ID and avoids greedy local-optimum swaps.
pub fn resolve_unique_matches(
    card_scores: &[Vec<f64>],
    items: &[CatalogItem],
    min_score: f64,
) -> Vec<Option<(u32, f64)>> {
    resolve_unique_matches_with_margins(card_scores, items, min_score, f64::NEG_INFINITY)
        .into_iter()
        .map(|opt| opt.map(|m| (m.obfs_id, m.score)))
        .collect()
}

/// Like `resolve_unique_matches`, and for every matched card whose score is below `margin_score_ceiling`
/// computes its exact 1-to-1 assignment margin: the minimum global objective drop if that `(card, item)`
/// edge is forbidden (covering all unassigned items, 2-swaps, and multi-step alternating chains), also
/// bounded by `score - s_unassigned` for unassigned items below `min_score`.
pub fn resolve_unique_matches_with_margins(
    card_scores: &[Vec<f64>],
    items: &[CatalogItem],
    min_score: f64,
    margin_score_ceiling: f64,
) -> Vec<Option<ResolvedMatch>> {
    let n_cards = card_scores.len();
    let n_items = items.len();
    let mut assigned: Vec<Option<ResolvedMatch>> = vec![None; n_cards];
    if n_cards == 0 || n_items == 0 {
        return assigned;
    }

    let transposed = n_cards > n_items;
    let rows = n_cards.min(n_items);
    let base_cols = n_cards.max(n_items);
    // For square matrices, append 1 zero-weight dummy column so `cols > rows` always holds; this
    // guarantees an unmatched column (`v == 0`) exists, keeping `u[i] <= max_w` and `v[j] <= 0`
    // and allowing `edge_removal_margin` to model leaving a row unmatched cleanly.
    let cols = base_cols + usize::from(n_cards == n_items);
    let min_floor = min_score.max(0.05);

    // Quantize positive eligible weights to exact i64 to eliminate floating-point drift in dual potentials.
    const SCALE: f64 = 1_000_000.0;
    let mut weights = vec![0i64; rows * cols];
    let mut max_w = 0i64;
    for r in 0..rows {
        let base = r * cols;
        for c in 0..base_cols {
            let (card_idx, item_idx) = if transposed { (c, r) } else { (r, c) };
            let raw = card_scores[card_idx]
                .get(item_idx)
                .copied()
                .unwrap_or(f64::NEG_INFINITY);
            if raw.is_finite() && raw >= min_score {
                let w = ((raw - min_score + min_floor) * SCALE).round().max(1.0) as i64;
                weights[base + c] = w;
                if w > max_w {
                    max_w = w;
                }
            }
        }
    }
    if max_w <= 0 {
        return assigned;
    }

    let mut u = vec![0i64; rows + 1];
    let mut v = vec![0i64; cols + 1];
    let mut p = vec![0usize; cols + 1];
    let mut way = vec![0usize; cols + 1];
    let mut minv = vec![0i64; cols + 1];
    let mut used = vec![false; cols + 1];

    for i in 1..=rows {
        p[0] = i;
        let mut j0 = 0usize;
        minv.fill(i64::MAX / 4);
        used.fill(false);

        loop {
            used[j0] = true;
            let i0 = p[j0];
            let mut delta = i64::MAX / 4;
            let mut j1 = 0usize;
            let row_base = (i0 - 1) * cols;
            for j in 1..=cols {
                if !used[j] {
                    let cur = (max_w - weights[row_base + (j - 1)]) - u[i0] - v[j];
                    if cur < minv[j] {
                        minv[j] = cur;
                        way[j] = j0;
                    }
                    if minv[j] < delta {
                        delta = minv[j];
                        j1 = j;
                    }
                }
            }
            for j in 0..=cols {
                if used[j] {
                    u[p[j]] += delta;
                    v[j] -= delta;
                } else {
                    minv[j] -= delta;
                }
            }
            j0 = j1;
            if p[j0] == 0 {
                break;
            }
        }

        loop {
            let j1 = way[j0];
            p[j0] = p[j1];
            j0 = j1;
            if j0 == 0 {
                break;
            }
        }
    }

    let mut match_col = vec![0usize; rows + 1];
    let mut item_owner: Vec<Option<usize>> = vec![None; n_items];
    let mut matched_pairs: Vec<(usize, usize, usize, usize, f64)> = Vec::with_capacity(rows);
    for (j, &i) in p.iter().enumerate().skip(1) {
        if i == 0 {
            continue;
        }
        match_col[i] = j;
        if j > base_cols {
            continue;
        }
        let (card_idx, item_idx) = if transposed {
            (j - 1, i - 1)
        } else {
            (i - 1, j - 1)
        };
        let raw = card_scores[card_idx]
            .get(item_idx)
            .copied()
            .unwrap_or(f64::NEG_INFINITY);
        if raw.is_finite() && raw >= min_score {
            item_owner[item_idx] = Some(card_idx);
            matched_pairs.push((card_idx, item_idx, i, j, raw));
        }
    }

    for (card_idx, item_idx, r0, c0, raw) in matched_pairs {
        let margin = if raw < margin_score_ceiling {
            let drop =
                edge_removal_margin(r0, c0, rows, cols, &weights, max_w, &u, &v, &p, &match_col);
            let mut m = drop as f64 / SCALE;
            for (k, &s_ik) in card_scores[card_idx].iter().enumerate() {
                if k != item_idx && item_owner[k].is_none() && s_ik.is_finite() {
                    m = m.min(raw - s_ik);
                }
            }
            m.max(0.0)
        } else {
            f64::INFINITY
        };
        assigned[card_idx] = Some(ResolvedMatch {
            obfs_id: items[item_idx].obfs_id,
            score: raw,
            margin,
        });
    }

    assigned
}

/// Exact minimum decrease in global Hungarian matching weight when forbidding matched edge `(r0, c0)`
/// (1-based indices into the `(rows x cols)` Hungarian problem with `cols > rows`, optimal duals `u, v`,
/// column matching `p`, and row matching `match_col`).
#[allow(clippy::too_many_arguments)]
fn edge_removal_margin(
    r0: usize,
    c0: usize,
    rows: usize,
    cols: usize,
    weights: &[i64],
    max_w: i64,
    u: &[i64],
    v: &[i64],
    p: &[usize],
    match_col: &[usize],
) -> i64 {
    const INF: i64 = i64::MAX / 4;

    let mut dist = vec![INF; cols + 1];
    let mut vis = vec![false; cols + 1];
    let r0_base = (r0 - 1) * cols;
    for j in 1..=cols {
        if j != c0 {
            dist[j] = ((max_w - weights[r0_base + (j - 1)]) - u[r0] - v[j]).max(0);
        }
    }

    let mut cycle_drop = INF;
    let mut fwd_unmatched = INF;
    for _ in 0..cols {
        let mut best_j = 0usize;
        let mut best_d = INF;
        for j in 1..=cols {
            if !vis[j] && dist[j] < best_d {
                best_d = dist[j];
                best_j = j;
            }
        }
        if best_j == 0 || best_d >= cycle_drop {
            break;
        }
        vis[best_j] = true;

        if best_j == c0 {
            cycle_drop = cycle_drop.min(best_d);
            continue;
        }
        let i = p[best_j];
        if i == 0 {
            fwd_unmatched = fwd_unmatched.min(best_d);
            continue;
        }

        let row_base = (i - 1) * cols;
        for j2 in 1..=cols {
            if !vis[j2] {
                let rc = ((max_w - weights[row_base + (j2 - 1)]) - u[i] - v[j2]).max(0);
                let cand = best_d + rc;
                if cand < dist[j2] {
                    dist[j2] = cand;
                }
            }
        }
    }

    if fwd_unmatched >= cycle_drop {
        return cycle_drop;
    }

    let mut dist_b = vec![INF; rows + 1];
    let mut vis_b = vec![false; rows + 1];
    dist_b[r0] = 0;

    let mut bwd_drop = INF;
    for _ in 0..rows {
        let mut best_i = 0usize;
        let mut best_d = INF;
        for i in 1..=rows {
            if !vis_b[i] && dist_b[i] < best_d {
                best_d = dist_b[i];
                best_i = i;
            }
        }
        if best_i == 0 || best_d >= bwd_drop || fwd_unmatched + best_d >= cycle_drop {
            break;
        }
        vis_b[best_i] = true;

        let col = match_col[best_i];
        bwd_drop = bwd_drop.min((best_d - v[col]).max(0));

        for i2 in 1..=rows {
            if !vis_b[i2] {
                let rc = ((max_w - weights[(i2 - 1) * cols + (col - 1)]) - u[i2] - v[col]).max(0);
                let cand = best_d + rc;
                if cand < dist_b[i2] {
                    dist_b[i2] = cand;
                }
            }
        }
    }

    cycle_drop.min(fwd_unmatched.saturating_add(bwd_drop))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hungarian_unique_matching_beats_greedy_and_handles_rectangular_matrices() {
        let mk_items = |n: usize| -> Vec<CatalogItem> {
            (0..n)
                .map(|i| CatalogItem {
                    obfs_id: 100 + i as u32,
                    quality: 5,
                    prop: 0,
                    icon_idx: 0,
                })
                .collect()
        };

        let items3 = mk_items(3);
        let scores_greedy_trap = vec![
            vec![0.65, 0.30, 0.30],
            vec![0.60, 0.58, 0.00],
            vec![0.60, 0.58, 0.00],
        ];
        let matched = resolve_unique_matches(&scores_greedy_trap, &items3, 0.15);
        assert_eq!(matched[0].map(|(id, _)| id), Some(102));
        let pair_ids: std::collections::HashSet<u32> = [matched[1], matched[2]]
            .into_iter()
            .flatten()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(pair_ids, [100, 101].into_iter().collect());

        let items2 = mk_items(2);
        let scores_unknown = vec![vec![0.92, 0.18], vec![0.18, 0.05]];
        let matched2 = resolve_unique_matches(&scores_unknown, &items2, 0.15);
        assert_eq!(matched2[0].map(|(id, _)| id), Some(100));
        assert!(matched2[1].is_none());

        let scores_tall = vec![vec![0.80, 0.10], vec![0.85, 0.70], vec![0.20, 0.10]];
        let matched_tall = resolve_unique_matches(&scores_tall, &items2, 0.15);
        assert_eq!(matched_tall[0].map(|(id, _)| id), Some(100));
        assert_eq!(matched_tall[1].map(|(id, _)| id), Some(101));
        assert!(matched_tall[2].is_none());

        let items600 = mk_items(600);
        let mut big = vec![vec![0.05f64; 600]; 460];
        for (i, row) in big.iter_mut().enumerate() {
            row[i] = 0.85;
            row[(i + 1) % 600] = 0.72;
        }
        let started = std::time::Instant::now();
        let res_big = resolve_unique_matches(&big, &items600, 0.15);
        assert_eq!(res_big.iter().filter(|x| x.is_some()).count(), 460);
        assert!(
            started.elapsed().as_millis() < 2000,
            "Hungarian took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn hungarian_assignment_margins_match_exact_oracle_and_avoid_claimed_item_false_positives() {
        let mk_items = |n: usize| -> Vec<CatalogItem> {
            (0..n)
                .map(|i| CatalogItem {
                    obfs_id: 100 + i as u32,
                    quality: 5,
                    prop: 0,
                    icon_idx: 0,
                })
                .collect()
        };

        let items3 = mk_items(3);
        let scores_a = vec![vec![0.18, 0.27, 0.05], vec![0.02, 0.92, 0.04]];
        let res_a = resolve_unique_matches_with_margins(&scores_a, &items3, 0.15, 0.28);
        let m0 = res_a[0].expect("card 0 matched");
        assert_eq!(m0.obfs_id, 100);
        assert!(
            (m0.margin - 0.13).abs() < 1e-5,
            "expected margin 0.13, got {}",
            m0.margin
        );
        assert!(res_a[1].unwrap().margin.is_infinite());

        let scores_b = vec![vec![0.18, 0.27, 0.17], vec![0.02, 0.92, 0.04]];
        let res_b = resolve_unique_matches_with_margins(&scores_b, &items3, 0.15, 0.28);
        let mb = res_b[0].unwrap();
        assert!(
            (mb.margin - 0.01).abs() < 1e-5,
            "expected unassigned margin 0.01, got {}",
            mb.margin
        );

        let items2 = mk_items(2);
        let scores_c = vec![vec![0.24, 0.235], vec![0.235, 0.24]];
        let res_c = resolve_unique_matches_with_margins(&scores_c, &items2, 0.15, 0.28);
        for (i, m) in res_c.iter().enumerate() {
            let m = m.unwrap();
            assert!(
                (m.margin - 0.01).abs() < 1e-5,
                "card {i} expected 2-swap margin 0.01, got {}",
                m.margin
            );
        }

        let scores_d = vec![vec![0.18, 0.27, 0.02], vec![0.01, 0.90, 0.80]];
        let res_d = resolve_unique_matches_with_margins(&scores_d, &items3, 0.15, 0.28);
        let md = res_d[0].unwrap();
        assert!(
            (md.margin - 0.01).abs() < 1e-5,
            "expected 3-step chain margin 0.01, got {}",
            md.margin
        );

        let mut seed = 0x5EED_CAFE_1234_5678u64;
        let mut next_u64 = || -> u64 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let shapes = [
            (1, 1),
            (2, 2),
            (4, 4),
            (5, 5),
            (3, 6),
            (4, 7),
            (6, 3),
            (7, 4),
        ];
        let min_score = 0.15;
        for &(n_cards, n_items) in &shapes {
            let items = mk_items(n_items);
            for trial in 0..8 {
                let mut scores = vec![vec![0.0f64; n_items]; n_cards];
                for row in &mut scores {
                    for cell in row.iter_mut() {
                        let r = (next_u64() % 100) as i32;
                        *cell = if r < 25 {
                            -0.05 + (r as f64) * 0.008
                        } else {
                            ((r - 10) as f64) / 100.0
                        };
                    }
                }
                let res =
                    resolve_unique_matches_with_margins(&scores, &items, min_score, f64::INFINITY);
                let opt_sum: f64 = res.iter().flatten().map(|m| m.score).sum();
                let mut owned_items = vec![false; n_items];
                for m in res.iter().flatten() {
                    owned_items[(m.obfs_id - 100) as usize] = true;
                }

                for (card_idx, opt_m) in res.iter().enumerate() {
                    let Some(m) = opt_m else { continue };
                    let item_idx = (m.obfs_id - 100) as usize;
                    let mut without = scores.clone();
                    without[card_idx][item_idx] = -1.0;
                    let opt_without: f64 = resolve_unique_matches(&without, &items, min_score)
                        .into_iter()
                        .flatten()
                        .map(|(_, s)| s)
                        .sum();
                    let mut expected = (opt_sum - opt_without).max(0.0);
                    for (k, &s_ik) in scores[card_idx].iter().enumerate() {
                        if k != item_idx && !owned_items[k] {
                            expected = expected.min((m.score - s_ik).max(0.0));
                        }
                    }
                    assert!(
                        (m.margin - expected).abs() < 1e-4,
                        "shape=({n_cards},{n_items}) trial={trial} card={card_idx}: got {:.6} vs oracle {:.6}",
                        m.margin,
                        expected
                    );
                }
            }
        }
    }

    #[test]
    fn inset_bounds_ignore_card_frame_borders_on_faint_icons() {
        let sz = 24usize;
        let mut cap = vec![155u8; sz * sz * 3];
        for y in 0..sz {
            for x in 0..sz {
                if x == 0 || x == sz - 1 || y == sz - 1 {
                    let o = (y * sz + x) * 3;
                    cap[o] = 200;
                    cap[o + 1] = 195;
                    cap[o + 2] = 185;
                }
            }
        }
        let mut tpl_true = vec![0u8; sz * sz * 4];
        for &(x, y) in &[(7, 14), (8, 14), (7, 15), (8, 15), (12, 9), (13, 9)] {
            let co = (y * sz + x) * 3;
            cap[co] = 190;
            cap[co + 1] = 178;
            cap[co + 2] = 148;
            let to = (y * sz + x) * 4;
            tpl_true[to] = 190;
            tpl_true[to + 1] = 178;
            tpl_true[to + 2] = 148;
            tpl_true[to + 3] = 255;
        }
        let mut tpl_dark_bar = vec![0u8; sz * sz * 4];
        for y in 9..15 {
            for x in 5..19 {
                let to = (y * sz + x) * 4;
                tpl_dark_bar[to] = 70;
                tpl_dark_bar[to + 1] = 65;
                tpl_dark_bar[to + 2] = 60;
                tpl_dark_bar[to + 3] = 255;
            }
        }

        let inset = IconBounds::new(2, 22, 1, 22);
        let bg = estimate_region_vertical_bg(&cap, sz, inset.x0, inset.x1, inset.y0, inset.y1);
        let s_true = score_icon(&cap, bg, &tpl_true, sz, inset, 0.0);
        let s_bar = score_icon(&cap, bg, &tpl_dark_bar, sz, inset, 0.0);
        assert!(
            s_true > 0.95 && s_true - s_bar > 0.80,
            "inset icon match failed: true={s_true:.3}, distractor={s_bar:.3}"
        );
    }

    #[test]
    fn vertical_bg_detrends_card_gradient_on_faint_icons() {
        let sz = 24usize;
        let mut cap = vec![0u8; sz * sz * 3];
        for y in 0..sz {
            let base = (195.0 - y as f64 * 2.0).round() as u8;
            for x in 0..sz {
                let o = (y * sz + x) * 3;
                cap[o] = base;
                cap[o + 1] = base.saturating_sub(10);
                cap[o + 2] = base.saturating_sub(20);
            }
        }
        let mut tpl = vec![0u8; sz * sz * 4];
        for &(x, y) in &[(10, 10), (11, 10), (10, 11), (11, 11), (12, 12), (13, 12)] {
            let co = (y * sz + x) * 3;
            cap[co] = 235;
            cap[co + 1] = 210;
            cap[co + 2] = 150;
            let to = (y * sz + x) * 4;
            tpl[to] = 235;
            tpl[to + 1] = 210;
            tpl[to + 2] = 150;
            tpl[to + 3] = 255;
        }
        let inset = IconBounds::new(2, 22, 1, 22);
        let grad_bg = estimate_region_vertical_bg(&cap, sz, inset.x0, inset.x1, inset.y0, inset.y1);
        let flat_bg = VerticalBg::flat(estimate_border_bg(&cap, sz, sz));
        let s_grad = score_icon(&cap, grad_bg, &tpl, sz, inset, 0.0);
        let s_flat = score_icon(&cap, flat_bg, &tpl, sz, inset, 0.0);
        assert!(
            s_grad > 0.98 && s_grad > s_flat + 0.20,
            "gradient bg should beat flat bg on faint icon: grad={s_grad:.3}, flat={s_flat:.3}"
        );
    }
}
