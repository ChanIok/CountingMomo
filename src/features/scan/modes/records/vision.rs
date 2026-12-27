use crate::features::catalog::{
    PackedTextMask, RecordAlbumEntry, ScanCatalog, centered_anchor, extract_soft_ink,
    match_text_mask, read_proportional_ascii,
};
use crate::features::scan::shared::matcher::{IconBounds, VerticalBg, score_icon};
use crate::vision::BgrImage;
use crate::vision::ops::downsample_bgr_to_rgb;

pub(super) const COLUMNS: [i32; 6] = [401, 595, 788, 982, 1176, 1369];
const SHELF_GAPS: [i32; 7] = [386, 577, 771, 965, 1158, 1352, 1540];
const COVER: i32 = 159;

fn luma(bgr: &BgrImage, x: i32, y: i32) -> i32 {
    let off = (y as usize * bgr.width() + x as usize) * 3;
    let p = &bgr.as_bytes()[off..];
    (p[0] as i32 + 5 * p[1] as i32 + 2 * p[2] as i32) / 8
}

pub(super) fn is_popup(bgr: &BgrImage) -> bool {
    let mut paper = 0;
    for x in [365, 570, 770, 965, 1160, 1350, 1545] {
        for y in (280..785).step_by(20) {
            let i = (y * bgr.width() + x) * 3;
            let p = &bgr.as_bytes()[i..];
            if p[2] > 145 && p[2] > p[0] && p[1] > 115 {
                paper += 1;
            }
        }
    }
    paper > 110
}

pub(super) fn language(bgr: &BgrImage, cat: &ScanCatalog) -> (usize, f32) {
    let mut best = (0, 0.0);
    for x in (885..=975).step_by(18) {
        let result = centered_anchor(
            bgr,
            [x, 945],
            [56.0, 45.0, 38.0],
            [243.0, 231.0, 213.0],
            &cat.ui_anchors_gramophone,
        );
        if result.1 > best.1 {
            best = result;
        }
    }
    best
}

fn cover_patch(bgr: &BgrImage, cat: &ScanCatalog, x: i32, y: i32) -> Vec<u8> {
    downsample_bgr_to_rgb(
        bgr,
        x as f64,
        y as f64,
        COVER as f64,
        COVER as f64,
        cat.icon_sz,
        cat.icon_sz,
    )
}

/// Score the unoccluded outer U-frame of a cover icon so an active top playback banner
/// or centered equalizer/download overlay cannot corrupt cover identification.
fn outer_frame_cover_score(patch: &[u8], tpl_rgba: &[u8], sz: usize) -> f64 {
    if sz < 8 {
        return 0.0;
    }
    let y0 = sz / 4;
    let y1 = sz - 1;
    let x0 = 1;
    let x1 = sz - 2;
    let cx0 = sz * 7 / 24;
    let cx1 = sz * 16 / 24;
    let cy0 = sz / 3;
    let cy1 = sz.saturating_sub(3);

    let mut sum_p = 0.0f64;
    let mut sum_t = 0.0f64;
    let mut n = 0usize;
    for y in y0..y1 {
        for x in x0..x1 {
            if (cx0..=cx1).contains(&x) && (cy0..=cy1).contains(&y) {
                continue;
            }
            let p_off = (y * sz + x) * 3;
            let t_off = (y * sz + x) * 4;
            let a = tpl_rgba[t_off + 3] as f64 / 255.0;
            for c in 0..3 {
                sum_p += patch[p_off + c] as f64;
                sum_t += tpl_rgba[t_off + c] as f64 * a + 200.0 * (1.0 - a);
                n += 1;
            }
        }
    }
    if n == 0 {
        return 0.0;
    }

    let mean_p = sum_p / n as f64;
    let mean_t = sum_t / n as f64;
    let mut num = 0.0f64;
    let mut den_p = 0.0f64;
    let mut den_t = 0.0f64;
    for y in y0..y1 {
        for x in x0..x1 {
            if (cx0..=cx1).contains(&x) && (cy0..=cy1).contains(&y) {
                continue;
            }
            let p_off = (y * sz + x) * 3;
            let t_off = (y * sz + x) * 4;
            let a = tpl_rgba[t_off + 3] as f64 / 255.0;
            for c in 0..3 {
                let dp = patch[p_off + c] as f64 - mean_p;
                let dt = (tpl_rgba[t_off + c] as f64 * a + 200.0 * (1.0 - a)) - mean_t;
                num += dp * dt;
                den_p += dp * dp;
                den_t += dt * dt;
            }
        }
    }
    if den_p > 0.0 && den_t > 0.0 {
        num / (den_p * den_t).sqrt()
    } else {
        0.0
    }
}

fn cover_score(patch: &[u8], cat: &ScanCatalog, icon: usize) -> f64 {
    let sz = cat.icon_sz;
    let full = score_icon(
        patch,
        VerticalBg::flat([200.0; 3]),
        &cat.icon_pool[icon],
        sz,
        IconBounds::new(1, sz - 2, 2, sz - 1),
        0.0,
    );
    full.max(outer_frame_cover_score(patch, &cat.icon_pool[icon], sz))
}

pub(super) fn score_cover_icon(
    bgr: &BgrImage,
    cat: &ScanCatalog,
    x: i32,
    y: i32,
    icon: usize,
) -> f64 {
    let patch = cover_patch(bgr, cat, x, y);
    cover_score(&patch, cat, icon)
}

pub(super) fn identify_cover(
    bgr: &BgrImage,
    cat: &ScanCatalog,
    x: i32,
    y: i32,
) -> Option<(usize, f64)> {
    let patch = cover_patch(bgr, cat, x, y);
    cat.record_albums
        .iter()
        .map(|album| {
            let icon = album.cover_icon_idx;
            (icon, cover_score(&patch, cat, icon))
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))
}

/// The add-playlist tile has a flat dark-brown background and a plus sign.
fn is_playlist_add_tile(bgr: &BgrImage, x: i32, y: i32) -> bool {
    let mut sum = 0i64;
    let mut sq = 0i64;
    let mut dark_brown = 0usize;
    let mut n = 0i64;
    for yy in (y + 14..y + COVER - 14).step_by(5) {
        for xx in (x + 14..x + COVER - 20).step_by(5) {
            if (x + 46..=x + 112).contains(&xx) && (y + 46..=y + 112).contains(&yy) {
                continue;
            }
            let off = (yy as usize * bgr.width() + xx as usize) * 3;
            let p = &bgr.as_bytes()[off..off + 3];
            let (b, g, r) = (p[0], p[1], p[2]);
            if r < 118 && g < 98 && b < 76 && r >= g && g >= b {
                dark_brown += 1;
            }
            let v = i64::from(luma(bgr, xx, yy));
            sum += v;
            sq += v * v;
            n += 1;
        }
    }
    n > 0 && dark_brown * 10 >= (n as usize) * 8 && sq * n - sum * sum < 484 * n * n
}

/// The shelf lip and its shadow remain visible between covers, even on a partial row.
pub(super) fn album_rows(bgr: &BgrImage, cat: &ScanCatalog) -> Vec<i32> {
    let mut peaks = Vec::new();
    for y in 258..=595 {
        let shadow = y + 177;
        let mut rises = 0;
        let mut drops = 0;
        let mut lips = 0;
        let mut score = 0;
        for x in SHELF_GAPS {
            let rise = luma(bgr, x, shadow - 7) - luma(bgr, x, shadow - 11);
            let drop = luma(bgr, x, shadow - 2) - luma(bgr, x, shadow + 2);
            let lip = luma(bgr, x, shadow - 4);
            rises += i32::from(rise >= 18);
            drops += i32::from(drop >= 32);
            lips += i32::from(lip >= 225);
            score += rise + drop;
        }
        if rises >= 6 && drops >= 6 && lips >= 6 {
            peaks.push((score, y));
        }
    }

    peaks.sort_unstable_by(|a, b| b.cmp(a));
    let mut rows: Vec<i32> = Vec::new();
    let x = COLUMNS[0];
    for (_, y) in peaks {
        if rows.iter().any(|&prev| (prev - y).abs() < 235) || is_playlist_add_tile(bgr, x, y) {
            continue;
        }
        if locked_cover(bgr, x, y)
            || identify_cover(bgr, cat, x, y).is_some_and(|(_, score)| score >= 0.38)
        {
            rows.push(y);
        }
    }
    rows.sort_unstable();
    rows
}

/// Unused slots on the last shelf show only the flat cream paper above the lip.
pub(super) fn empty_album_slot(bgr: &BgrImage, x: i32, y: i32) -> bool {
    let mut sum = 0i64;
    let mut sq = 0i64;
    let mut n = 0i64;
    for yy in (y + 16..y + COVER - 20).step_by(6) {
        for xx in (x + 16..x + COVER - 16).step_by(6) {
            let off = (yy as usize * bgr.width() + xx as usize) * 3;
            let p = &bgr.as_bytes()[off..off + 3];
            if p[2] < p[1] || p[1] < p[0] {
                return false;
            }
            let v = i64::from(luma(bgr, xx, yy));
            sum += v;
            sq += v * v;
            n += 1;
        }
    }
    sum >= 224 * n && sq * n - sum * sum < 100 * n * n
}

/// The shackle is narrower than the lock body. A cloud has its widest
/// horizontal span above the central arrow instead.
fn padlock(bgr: &BgrImage, cx: i32, cy: i32, threshold: i32) -> bool {
    let mut rows = [0; 51];
    for (i, row) in rows.iter_mut().enumerate() {
        *row = (cx - 23..=cx + 23)
            .filter(|&x| luma(bgr, x, cy + i as i32 - 25) > threshold)
            .count();
    }
    let Some(top) = rows.iter().position(|&n| n >= 3) else {
        return false;
    };
    let bottom = rows.iter().rposition(|&n| n >= 3).unwrap();
    let height = bottom - top + 1;
    if height < 16 {
        return false;
    }
    let split = top + height * 2 / 5;
    let upper = &rows[top..split];
    let lower = &rows[split..=bottom];
    let width = *lower.iter().max().unwrap();
    width >= 14
        && upper.iter().sum::<usize>() * 4 < upper.len() * width * 3
        && lower.iter().filter(|&&n| n * 3 >= width * 2).count() * 2 >= lower.len()
}

pub(super) fn locked_cover(bgr: &BgrImage, x: i32, y: i32) -> bool {
    // Match the 2D padlock geometry (solid upper lock body with no internal vertical bar gaps,
    // dimmed shackle hollow, two shackle legs, dimmed keyhole, and dimmed outer backdrop).
    let is_neutral_bright = |xx: i32, yy: i32, floor: u8| {
        let off = (yy as usize * bgr.width() + xx as usize) * 3;
        let p = &bgr.as_bytes()[off..off + 3];
        let max_c = p[0].max(p[1]).max(p[2]);
        let min_c = p[0].min(p[1]).min(p[2]);
        min_c >= floor && max_c - min_c <= 24
    };
    let is_dim = |xx: i32, yy: i32| luma(bgr, xx, yy) < 180;

    for dy_off in -3..=3 {
        for dx_off in -2..=2 {
            let cx = x + 80 + dx_off;
            let cy = y + 80 + dy_off;

            let mut body_top = 0usize;
            let mut gap_col = false;
            for dx in -13..=12 {
                let mut col_hits = 0usize;
                for dy in -6..=-3 {
                    if is_neutral_bright(cx + dx, cy + dy, 185) {
                        body_top += 1;
                        col_hits += 1;
                    }
                }
                if (-11..=10).contains(&dx) && col_hits < 3 {
                    gap_col = true;
                    break;
                }
            }
            if gap_col || body_top < 88 {
                continue;
            }

            let mut left_flank = 0usize;
            let mut right_flank = 0usize;
            for dy in 0..=8 {
                for dx in -13..=-6 {
                    left_flank += usize::from(is_neutral_bright(cx + dx, cy + dy, 168));
                }
                for dx in 5..=12 {
                    right_flank += usize::from(is_neutral_bright(cx + dx, cy + dy, 168));
                }
            }
            if left_flank < 60 || right_flank < 60 {
                continue;
            }

            let mut keyhole_dim = 0usize;
            for dy in 1..=7 {
                for dx in -2..=1 {
                    keyhole_dim += usize::from(is_dim(cx + dx, cy + dy));
                }
            }
            if keyhole_dim < 23 {
                continue;
            }

            let mut shackle_top = 0usize;
            for dy in -19..=-18 {
                for dx in -6..=5 {
                    shackle_top += usize::from(is_neutral_bright(cx + dx, cy + dy, 180));
                }
            }
            if shackle_top < 16 {
                continue;
            }

            let mut shackle_hollow = 0usize;
            let mut leg_left = 0usize;
            let mut leg_right = 0usize;
            for dy in -15..=-12 {
                for dx in -5..=4 {
                    shackle_hollow += usize::from(is_dim(cx + dx, cy + dy));
                }
                for dx in -11..=-8 {
                    leg_left += usize::from(is_neutral_bright(cx + dx, cy + dy, 168));
                }
                for dx in 6..=10 {
                    leg_right += usize::from(is_neutral_bright(cx + dx, cy + dy, 168));
                }
            }
            if shackle_hollow < 36 || leg_left < 4 || leg_right < 4 {
                continue;
            }

            let mut outer_dim = 0usize;
            for dy in [-22, -21, 17, 18] {
                for dx in -12..=11 {
                    outer_dim += usize::from(is_dim(cx + dx, cy + dy));
                }
            }
            if outer_dim >= 84 {
                return true;
            }
        }
    }
    false
}

pub(super) struct Row {
    pub y: i32,
    pub rank: u8,
    pub duration: Option<i16>,
    pub duration_hidden: bool,
    pub title: PackedTextMask,
}

impl Row {
    pub fn same(&self, other: &Row) -> bool {
        if self.rank != other.rank {
            return false;
        }
        let score = match_text_mask(
            &self.title.pixels,
            self.title.w as usize,
            self.title.h as usize,
            &other.title,
            5,
            3,
        );
        score > 0.76 || (self.duration.is_some() && self.duration == other.duration && score > 0.55)
    }
}

fn parse_duration(text: &str) -> Option<i16> {
    let (minutes, seconds) = text.split_once(':')?;
    let secs = seconds.parse::<i16>().ok()?;
    if minutes.len() > 2 || seconds.len() != 2 || secs >= 60 {
        return None;
    }
    Some(minutes.parse::<i16>().ok()? * 60 + secs)
}

/// Horizontal base coordinate for a track slot on the left-curving arc (`center_y = 527.5`).
pub(super) fn arc_row_x(y: i32) -> i32 {
    let center = y as f32 + 65.0;
    let dist = (center - 527.5).abs();
    let radius = 10_000.0_f32 / 12.0;
    let arc_dx = radius - (radius * radius - dist * dist).max(0.0).sqrt();
    (153.0 + arc_dx).round() as i32
}

const TRACK_SLOT_YS: [i32; 5] = [177, 320, 462, 605, 745];

fn read_row(bgr: &BgrImage, cat: &ScanCatalog, y: i32) -> Option<Row> {
    let x = arc_row_x(y);
    let center = y + 65;

    let mut bg_top = Vec::new();
    let mut bg_bot = Vec::new();
    for xx in (x + 150..x + 660).step_by(6) {
        bg_top.push(luma(bgr, xx, center - 28));
        bg_bot.push(luma(bgr, xx, center + 28));
    }
    bg_top.sort_unstable();
    bg_bot.sort_unstable();
    let light_top = bg_top[bg_top.len() / 2];
    let light_bot = bg_bot[bg_bot.len() / 2];
    if (light_top - light_bot).abs() > 22 {
        return None;
    }
    let light = (light_top + light_bot) / 2;
    let selected = light > 130;
    let bright = |left: i32, right: i32, level: i32| {
        (center - 21..center + 22)
            .map(|yy| {
                (x + left..x + right)
                    .filter(|&xx| luma(bgr, xx, yy) > level)
                    .count()
            })
            .sum::<usize>()
    };

    let has_left_btn = bright(20, 88, (light + 38).max(92)) > 75;
    let has_padlock = padlock(bgr, x + 818, center, (light + 38).max(95));
    let bright_text = bright(106, 776, 198);
    let locked = !selected && !has_left_btn && has_padlock;
    let needs_download = !selected && !locked && bright_text < 40;
    let rank = if locked {
        2
    } else if needs_download {
        1
    } else {
        0
    };

    let fg = if selected {
        [90.0, 65.0, 49.0]
    } else if locked || needs_download {
        [186.0, 174.0, 158.0]
    } else {
        [243.0, 231.0, 213.0]
    };
    let bg = if selected {
        [light as f32 + 18.0, light as f32, light as f32 - 42.0]
    } else {
        [light as f32 + 9.0, light as f32 - 2.0, light as f32 - 7.0]
    };

    let half_h = cat.track_mask_h as i32;
    let title = extract_soft_ink(
        bgr,
        [
            x + 106,
            center - half_h,
            x + 106 + 2 * cat.track_mask_w as i32,
            center + half_h,
        ],
        bg,
        fg,
        cat.track_mask_w,
        cat.track_mask_h,
    );
    let duration_rect = [x + 678, center - 24, x + 776, center + 24];
    let duration_ink = extract_soft_ink(bgr, duration_rect, bg, fg, 98, 48);
    let dur_pixels = duration_ink.iter().filter(|&&v| v > 96).count();
    let iqr_top = bg_top[bg_top.len() * 3 / 4] - bg_top[bg_top.len() / 4];
    let iqr_bot = bg_bot[bg_bot.len() * 3 / 4] - bg_bot[bg_bot.len() / 4];
    let pill_flat = iqr_top <= 24 && iqr_bot <= 24;
    let mid_start = (cat.track_mask_h / 6) * cat.track_mask_w;
    let mid_end = (cat.track_mask_h - cat.track_mask_h / 6) * cat.track_mask_w;
    let mid_title_ink = title[mid_start..mid_end]
        .iter()
        .filter(|&&v| v > 80)
        .count();
    if mid_title_ink < 6
        || (dur_pixels < 18 && !(pill_flat && (selected || has_left_btn || has_padlock)))
    {
        return None;
    }

    let read_duration = |ink: &[u8], w: usize, h: usize| {
        cat.duration_glyphs
            .iter()
            .filter_map(|glyphs| {
                let (text, score) = read_proportional_ascii(ink, w, h, glyphs, "0123456789:")?;
                (score > 0.30).then_some((parse_duration(&text)?, score))
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(secs, _)| secs)
    };
    let duration = if dur_pixels >= 18 {
        read_duration(&duration_ink, 98, 48).or_else(|| {
            // Wide timestamps without narrow '1' digits auto-shrink slightly to fit the
            // right-aligned time box; upsampling by ~1.12x restores native glyph scale.
            let scaled = extract_soft_ink(bgr, duration_rect, bg, fg, 110, 54);
            read_duration(&scaled, 110, 54)
        })
    } else {
        None
    };
    Some(Row {
        y,
        rank,
        duration,
        duration_hidden: dur_pixels < 8,
        title: PackedTextMask {
            w: cat.track_mask_w as u16,
            h: cat.track_mask_h as u16,
            active_w: cat.track_mask_w as u16,
            pixels: title,
        },
    })
}

pub(super) fn track_rows(bgr: &BgrImage, cat: &ScanCatalog) -> Vec<Row> {
    // Settled rows snap to five fixed vertical slots around the centered selection.
    // Requiring strong inward contrast on both pill edges at a slot rejects mid-scroll
    // frames and background texture between slots.
    let mut slots: [Option<Row>; TRACK_SLOT_YS.len()] = Default::default();
    for (idx, &slot_y) in TRACK_SLOT_YS.iter().enumerate() {
        let mut best: Option<(i32, i32)> = None;
        for y in slot_y - 6..=slot_y + 6 {
            let x0 = arc_row_x(y) + 90;
            let x1 = x0 + 630;
            let signed_edge = |inside, outside| {
                (x0..x1)
                    .step_by(9)
                    .map(|x| (luma(bgr, x, inside) - luma(bgr, x, outside)).max(0))
                    .sum::<i32>()
            };
            let Some((min_edge, score)) = (50..=56)
                .map(|r| {
                    let top = signed_edge(y + 65 - r + 2, y + 65 - r - 2);
                    let bottom = signed_edge(y + 65 + r - 2, y + 65 + r + 2);
                    (top.min(bottom), top.min(bottom) + (top + bottom) / 4)
                })
                .max_by_key(|&(_, score)| score)
            else {
                continue;
            };
            if min_edge >= 500 && best.is_none_or(|(prev, _)| score > prev) {
                best = Some((score, y));
            }
        }
        if let Some((_, y)) = best {
            slots[idx] = read_row(bgr, cat, y);
        }
    }

    let Some(center) = slots[2].take() else {
        return Vec::new();
    };
    let mut rows = Vec::with_capacity(TRACK_SLOT_YS.len());
    if let Some(r1) = slots[1].take() {
        if let Some(r0) = slots[0].take() {
            rows.push(r0);
        }
        rows.push(r1);
    }
    rows.push(center);
    if let Some(r3) = slots[3].take() {
        rows.push(r3);
        if let Some(r4) = slots[4].take() {
            rows.push(r4);
        }
    }
    rows
}

/// Match an ordered subsequence in each download rank; the two ranks can
/// interleave in the album's catalog order.
pub(super) fn resolve_tracks(
    rows: &[Row],
    album: &RecordAlbumEntry,
    lang: usize,
) -> Option<(Vec<u32>, f32)> {
    let mut tracks: Vec<_> = album.tracks.iter().collect();
    tracks.sort_by_key(|track| track.sort);
    let mut ids = Vec::new();
    let mut total = 0.0;
    for rank in 0..=1 {
        let group: Vec<_> = rows.iter().filter(|r| r.rank == rank).collect();
        if group.is_empty() {
            continue;
        }
        tracks.retain(|t| !ids.contains(&t.obfs_track_id));
        if group.len() > tracks.len() {
            return None;
        }

        let mut best = vec![0.0; tracks.len() + 1];
        let mut choices = Vec::new();
        for row in group {
            let mut take = vec![false; tracks.len()];
            let mut next = vec![f32::NEG_INFINITY; tracks.len() + 1];
            for (i, track) in tracks.iter().enumerate() {
                let mask = &track.title_masks[lang];
                let mut score = match_text_mask(
                    &row.title.pixels,
                    mask.w as usize,
                    mask.h as usize,
                    mask,
                    5,
                    3,
                );
                if let Some(secs) = row.duration {
                    let diff = (secs - track.duration_secs).abs();
                    score += if track.duration_secs > 0 && diff == 0 {
                        0.55
                    } else if track.duration_secs > 0 && diff <= 1 {
                        0.35
                    } else {
                        -0.18
                    };
                } else if row.duration_hidden && track.duration_secs <= 0 {
                    score += 0.35;
                }
                take[i] = best[i] + score > next[i];
                next[i + 1] = next[i].max(best[i] + score);
            }
            best = next;
            choices.push(take);
        }

        total += best[tracks.len()];
        let mut end = tracks.len();
        let mut matched = Vec::new();
        for take in choices.iter().rev() {
            end = take[..end].iter().rposition(|&yes| yes)?;
            matched.push(tracks[end].obfs_track_id);
        }
        ids.extend(matched.into_iter().rev());
    }
    Some((ids, total))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::catalog::RecordTrackEntry;

    #[test]
    fn downloads_have_their_own_sort_order() {
        let album = RecordAlbumEntry {
            obfs_album_id: 1,
            cover_icon_idx: 0,
            tracks: (1..=4)
                .map(|i| RecordTrackEntry {
                    obfs_track_id: i,
                    sort: i as i32,
                    duration_secs: i as i16 * 60,
                    title_masks: Default::default(),
                })
                .collect(),
        };
        let rows = [(0, "02:00"), (0, "04:00"), (1, "01:00")].map(|(rank, duration)| Row {
            y: 0,
            rank,
            duration: parse_duration(duration),
            duration_hidden: false,
            title: Default::default(),
        });
        assert_eq!(resolve_tracks(&rows, &album, 0).unwrap().0, [2, 4, 1]);
        assert_eq!(parse_duration("00:60"), None);
    }

    #[test]
    fn arc_row_x_is_symmetric_around_center_slot() {
        assert_eq!(arc_row_x(462), 153);
        assert_eq!(arc_row_x(319), 165);
        assert_eq!(arc_row_x(605), 165);
        assert!((arc_row_x(176) - 204).abs() <= 1);
        assert!((arc_row_x(746) - 203).abs() <= 1);
    }

    #[test]
    fn all_catalog_shared_cover_albums_disambiguate_full_and_single_track_subsets() {
        let Ok(cat) =
            crate::features::catalog::load_from_path(std::path::Path::new("data/catalog.bin"))
        else {
            return;
        };
        for album in &cat.record_albums {
            let siblings: Vec<_> = cat
                .record_albums
                .iter()
                .filter(|a| a.cover_icon_idx == album.cover_icon_idx)
                .collect();
            let mut sorted: Vec<_> = album.tracks.iter().collect();
            sorted.sort_by_key(|t| t.sort);

            // Full album resolution across all 12 languages must recover exact track IDs.
            for lang in 0..crate::features::catalog::LANG_COUNT {
                let full_rows: Vec<Row> = sorted
                    .iter()
                    .map(|t| Row {
                        y: 462,
                        rank: 0,
                        duration: (t.duration_secs > 0).then_some(t.duration_secs),
                        duration_hidden: t.duration_secs <= 0,
                        title: t.title_masks[lang].clone(),
                    })
                    .collect();
                let (ids, score) = resolve_tracks(&full_rows, album, lang).unwrap();
                let expected: Vec<u32> = sorted.iter().map(|t| t.obfs_track_id).collect();
                assert_eq!(ids, expected, "album {}", album.obfs_album_id);
                assert!(score > 0.9 * full_rows.len() as f32);

                if siblings.len() > 1 {
                    for sibling in &siblings {
                        if sibling.obfs_album_id == album.obfs_album_id
                            || sibling.tracks.len() != full_rows.len()
                        {
                            continue;
                        }
                        if let Some((_, other_score)) = resolve_tracks(&full_rows, sibling, lang) {
                            assert!(
                                score - other_score >= 0.25,
                                "shared cover collision {} vs {}: {score} vs {other_score}",
                                album.obfs_album_id,
                                sibling.obfs_album_id
                            );
                        }
                    }

                    // Even a single owned track in a shared-cover album must beat every sibling album
                    // across every distinct UI font stack (`zh`, `zh-Hant`, `en`/Latin, `ja`, `ko`, `th`).
                    if !matches!(lang, 0..=4 | 11) {
                        continue;
                    }
                    for track in &sorted {
                        let single = [Row {
                            y: 462,
                            rank: 0,
                            duration: (track.duration_secs > 0).then_some(track.duration_secs),
                            duration_hidden: track.duration_secs <= 0,
                            title: track.title_masks[lang].clone(),
                        }];
                        let (_, own_score) = resolve_tracks(&single, album, lang).unwrap();
                        for sibling in &siblings {
                            if sibling.obfs_album_id == album.obfs_album_id
                                || sibling.tracks.len() < 2
                            {
                                continue;
                            }
                            if let Some((_, sib_score)) = resolve_tracks(&single, sibling, lang) {
                                assert!(
                                    own_score - sib_score >= 0.08,
                                    "single-track shared-cover ambiguity album={} track={} vs sibling={}: {own_score} vs {sib_score}",
                                    album.obfs_album_id,
                                    track.obfs_track_id,
                                    sibling.obfs_album_id
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn track_rows_snaps_to_fixed_slots_and_rejects_inter_slot_edges() {
        let cat = ScanCatalog {
            track_mask_w: 268,
            track_mask_h: 34,
            ..Default::default()
        };
        let (w, h) = (1920usize, 1080usize);
        let mut raw = vec![28u8; w * h * 3];

        // Paint a valid center pill at y = 462 and a second pill at y = 605, plus a strong
        // spurious background contrast band between slots at y = 704 (`704 + 65 = 769`).
        for &(slot_y, fill_bgr) in &[(462usize, [140u8, 206, 239]), (605, [46, 55, 71])] {
            let x0 = arc_row_x(slot_y as i32) as usize;
            for y in slot_y + 11..slot_y + 119 {
                for x in x0..x0 + 850 {
                    let o = (y * w + x) * 3;
                    raw[o..o + 3].copy_from_slice(&fill_bgr);
                }
            }
            // Add left button and title/duration strokes so `read_row` accepts real pills.
            let c = slot_y + 65;
            for y in c - 10..c + 10 {
                for x in x0 + 40..x0 + 68 {
                    let o = (y * w + x) * 3;
                    raw[o..o + 3].copy_from_slice(&[215, 230, 242]);
                }
                for x in (x0 + 130..x0 + 260).step_by(3) {
                    let o = (y * w + x) * 3;
                    let stroke = if slot_y == 462 {
                        [49, 65, 90]
                    } else {
                        [213, 231, 243]
                    };
                    raw[o..o + 3].copy_from_slice(&stroke);
                }
            }
        }
        // Paint high-contrast grass/step noise in the inter-slot band below y = 605's border.
        for y in 730..832usize {
            for x in 200..960usize {
                let o = (y * w + x) * 3;
                raw[o..o + 3].copy_from_slice(&[20, 95, 85]);
            }
        }

        let bgr = BgrImage::from_raw(w, h, raw);
        let rows = track_rows(&bgr, &cat);
        assert_eq!(rows.len(), 2);
        assert!((rows[0].y - 462).abs() <= 2);
        assert!((rows[1].y - 605).abs() <= 2);
    }

    #[test]
    fn locked_cover_recognizes_padlock_and_rejects_equalizer_overlay() {
        let w = COVER as usize;
        // 1. Deep-blue unlocked cover with 6 additive warm-gold vertical equalizer bars
        // (symmetric around cx = 80 so a dark bar gap lands directly on cx).
        let mut eq_raw = vec![0u8; w * w * 3];
        for px in eq_raw.as_chunks_mut::<3>().0 {
            *px = [165, 85, 45];
        }
        let base_y = 98usize;
        for (bar, bh) in [(0, 20), (1, 34), (2, 26), (3, 38), (4, 24), (5, 18)] {
            let bx0 = (80 - 30 + bar * 11) as usize;
            for yy in base_y - bh..=base_y {
                for xx in bx0..bx0 + 5 {
                    let o = (yy * w + xx) * 3;
                    eq_raw[o] = eq_raw[o].saturating_add(75);
                    eq_raw[o + 1] = eq_raw[o + 1].saturating_add(150);
                    eq_raw[o + 2] = eq_raw[o + 2].saturating_add(185);
                }
            }
        }
        let eq_bgr = BgrImage::from_raw(w, w, eq_raw);
        assert!(!locked_cover(&eq_bgr, 0, 0));

        // 2. Dimmed locked cover with 2D padlock shackle, hollow, solid upper body, and keyhole.
        let mut lock_raw = vec![96u8; w * w * 3];
        let mut paint = |x0: i32, x1: i32, y0: i32, y1: i32, val: u8| {
            for yy in y0..=y1 {
                for xx in x0..=x1 {
                    let o = (yy as usize * w + xx as usize) * 3;
                    lock_raw[o..o + 3].fill(val);
                }
            }
        };
        let (cx, cy) = (80i32, 80i32);
        paint(cx - 7, cx + 6, cy - 19, cy - 18, 232);
        paint(cx - 10, cx - 8, cy - 17, cy - 11, 226);
        paint(cx + 7, cx + 9, cy - 17, cy - 11, 226);
        paint(cx - 14, cx + 13, cy - 6, cy + 12, 230);
        paint(cx - 3, cx + 2, cy, cy + 8, 72);
        let lock_bgr = BgrImage::from_raw(w, w, lock_raw);
        assert!(locked_cover(&lock_bgr, 0, 0));
    }

    #[test]
    fn outer_frame_cover_score_preserves_identity_under_playback_overlay() {
        let Ok(cat) =
            crate::features::catalog::load_from_path(std::path::Path::new("data/catalog.bin"))
        else {
            return;
        };
        let sz = cat.icon_sz;
        let mut unique_icons: Vec<usize> =
            cat.record_albums.iter().map(|a| a.cover_icon_idx).collect();
        unique_icons.sort_unstable();
        unique_icons.dedup();

        for &icon in &unique_icons {
            let rgba = &cat.icon_pool[icon];
            let mut patch = vec![0u8; sz * sz * 3];
            for i in 0..sz * sz {
                let a = rgba[i * 4 + 3] as f64 / 255.0;
                for c in 0..3 {
                    patch[i * 3 + c] = (rgba[i * 4 + c] as f64 * a + 200.0 * (1.0 - a)) as u8;
                }
            }
            // Corrupt top playback banner and center equalizer waveform region.
            for y in 0..sz / 4 {
                for x in 0..sz {
                    let o = (y * sz + x) * 3;
                    patch[o..o + 3].copy_from_slice(&[75, 58, 42]);
                }
            }
            for y in sz / 3..=sz.saturating_sub(3) {
                for x in (sz * 7 / 24..=sz * 16 / 24).step_by(2) {
                    let o = (y * sz + x) * 3;
                    patch[o] = patch[o].saturating_add(185);
                    patch[o + 1] = patch[o + 1].saturating_add(155);
                    patch[o + 2] = patch[o + 2].saturating_add(75);
                }
            }

            let best = unique_icons
                .iter()
                .map(|&cand| (cand, cover_score(&patch, &cat, cand)))
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .unwrap();
            assert_eq!(best.0, icon, "misidentified playing cover icon {icon}");
            assert!(best.1 >= 0.75, "low playing cover score {}", best.1);
        }
    }
}
