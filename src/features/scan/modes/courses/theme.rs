use std::thread;
use std::time::Duration;

use crate::core::{Error, error, with_detail};
use crate::features::catalog::{
    CourseBookEntry, CourseStoryEntry, CourseTaskEntry, CourseThemeEntry, ScanCatalog,
};
use crate::features::scan::capture::{self, Frame};
use crate::features::scan::context::ScanContext;
use crate::features::scan::modes::courses::layout::{
    MAX_THEME_SCROLLS, PARK_X, PARK_Y, SCRAPBOOK_X0, SCRAPBOOK_X1, VIEWPORT_BOTTOM_Y,
    VIEWPORT_TOP_Y, scrapbook_scroll_bounds,
};
use crate::features::scan::modes::courses::percent::ScannedCourseTask;
use crate::features::scan::modes::courses::vision::{
    CardVisualState, DetectedCard, PillKind, detect_column_cards, detect_story_headers,
    resolve_completed_stage, score_display_index,
};
use crate::features::scan::shared::UiTransform;
use crate::features::scan::shared::visual::{measure_vertical_shift, region_diff_fraction};
use crate::features::window;
use crate::vision::BgrImage;

struct ObservedCourseCard {
    column: u8,
    virtual_y: f64,
    digit_scores: [[f64; 10]; 3],
    frames: u32,
    checkmark_votes: u32,
    reward_votes: u32,
    green_pill_votes: u32,
    coral_pill_votes: u32,
    dot_votes: [Vec<(u8, f64)>; 7],
}

impl ObservedCourseCard {
    fn from_detected(card: DetectedCard, virtual_y: f64) -> Self {
        let mut dot_votes: [Vec<(u8, f64)>; 7] = Default::default();
        for ts in 2..=6usize {
            if let Some(v) = card.state.active_dot_by_total[ts] {
                dot_votes[ts].push(v);
            }
        }
        Self {
            column: card.column,
            virtual_y,
            digit_scores: card.digit_scores,
            frames: 1,
            checkmark_votes: u32::from(card.state.has_checkmark),
            reward_votes: u32::from(card.state.has_reward_pin),
            green_pill_votes: u32::from(card.state.pill == Some(PillKind::ClaimableGreen)),
            coral_pill_votes: u32::from(card.state.pill == Some(PillKind::InProgressCoral)),
            dot_votes,
        }
    }

    fn merge(&mut self, other: DetectedCard, virtual_y: f64) {
        let w_prev = self.frames as f64;
        let w_next = w_prev + 1.0;
        self.virtual_y = (self.virtual_y * w_prev + virtual_y) / w_next;
        for k in 0..3 {
            for d in 0..10 {
                self.digit_scores[k][d] =
                    (self.digit_scores[k][d] * w_prev + other.digit_scores[k][d]) / w_next;
            }
        }
        self.frames += 1;
        if other.state.has_checkmark {
            self.checkmark_votes += 1;
        }
        if other.state.has_reward_pin {
            self.reward_votes += 1;
        }
        match other.state.pill {
            Some(PillKind::ClaimableGreen) => self.green_pill_votes += 1,
            Some(PillKind::InProgressCoral) => self.coral_pill_votes += 1,
            None => {}
        }
        for ts in 2..=6usize {
            if let Some(v) = other.state.active_dot_by_total[ts] {
                self.dot_votes[ts].push(v);
            }
        }
    }

    fn finalized_state(&self) -> CardVisualState {
        let majority = self.frames.div_ceil(2);
        let has_checkmark = self.checkmark_votes >= majority;
        let has_reward_pin = self.reward_votes >= majority;
        let pill_votes = self.green_pill_votes + self.coral_pill_votes;
        let unanimous_completed_no_reward =
            self.frames >= 2 && self.checkmark_votes == self.frames && self.reward_votes == 0;
        let pill = if pill_votes < majority
            || (unanimous_completed_no_reward && pill_votes * 2 <= self.frames)
        {
            None
        } else if self.green_pill_votes >= self.coral_pill_votes {
            Some(PillKind::ClaimableGreen)
        } else {
            Some(PillKind::InProgressCoral)
        };

        let mut active_dot_by_total: [Option<(u8, f64)>; 7] = [None; 7];
        for ts in 2..=6usize {
            let votes = &self.dot_votes[ts];
            if votes.is_empty() {
                continue;
            }
            let mut best_k = 1u8;
            let mut best_count = 0usize;
            let mut best_conf = -1.0f64;
            for &(k, _) in votes {
                let mut count = 0usize;
                let mut max_c = -1.0f64;
                for &(vk, vc) in votes {
                    if vk == k {
                        count += 1;
                        max_c = max_c.max(vc);
                    }
                }
                if count > best_count || (count == best_count && max_c > best_conf) {
                    best_k = k;
                    best_count = count;
                    best_conf = max_c;
                }
            }
            active_dot_by_total[ts] = Some((best_k, best_conf));
        }

        CardVisualState {
            has_checkmark,
            has_reward_pin,
            pill,
            active_dot_by_total,
        }
    }

    fn best_display_index(&self) -> u16 {
        let mut num = 0u16;
        for scores in &self.digit_scores {
            let d = scores
                .iter()
                .enumerate()
                .max_by(|a, b| a.1.total_cmp(b.1))
                .map_or(0, |(idx, _)| idx as u16);
            num = num * 10 + d;
        }
        num
    }
}

/// Align observed cards (in top-to-bottom order) monotonically onto catalog tasks in one
/// `(story, column)` slice, allowing locked or hidden catalog tasks to be skipped cleanly.
fn align_column_tasks(
    cards: &[&ObservedCourseCard],
    tasks: &[&CourseTaskEntry],
) -> Vec<(usize, usize)> {
    let m = cards.len();
    let n = tasks.len();
    if m == 0 || n == 0 {
        return Vec::new();
    }

    // DP[i][j] = max total alignment score for first `i` cards against first `j` tasks.
    const SKIP_OBS_PENALTY: f64 = 0.65;
    let neg_inf = f64::NEG_INFINITY;
    let mut dp = vec![vec![neg_inf; n + 1]; m + 1];
    let mut back = vec![vec![0u8; n + 1]; m + 1]; // 1=match, 2=skip task, 3=skip obs
    dp[0].fill(0.0);
    for i in 1..=m {
        dp[i][0] = -(i as f64) * SKIP_OBS_PENALTY;
        back[i][0] = 3;
    }

    for i in 1..=m {
        for j in 1..=n {
            // Option 1: skip catalog task `j - 1` (locked or hidden task absent from screen).
            let mut best = dp[i][j - 1];
            let mut act = 2u8;

            // Option 2: match observed card `i - 1` to catalog task `j - 1`.
            let match_score =
                score_display_index(&cards[i - 1].digit_scores, tasks[j - 1].display_index);
            let cand_match = dp[i - 1][j - 1] + match_score;
            if cand_match > best {
                best = cand_match;
                act = 1;
            }

            // Option 3: skip a spurious observed card if matching it hurts alignment.
            let cand_skip_obs = dp[i - 1][j] - SKIP_OBS_PENALTY;
            if cand_skip_obs > best {
                best = cand_skip_obs;
                act = 3;
            }

            dp[i][j] = best;
            back[i][j] = act;
        }
    }

    let mut pairs = Vec::new();
    let (mut i, mut j) = (m, n);
    while i > 0 && j > 0 {
        match back[i][j] {
            1 => {
                pairs.push((i - 1, j - 1));
                i -= 1;
                j -= 1;
            }
            2 => j -= 1,
            _ => i -= 1,
        }
    }
    pairs.reverse();
    pairs
}

/// Partition observed cards across a theme's stories using detected story header boundaries
/// anchored above `#001/#002` story starts and supplemented by bounded `#NNN` resets when a
/// header falls across a scroll seam.
fn assign_cards_to_stories<'a>(
    cards: &'a [ObservedCourseCard],
    story_headers: &[(f64, f64)],
    stories: &[CourseStoryEntry],
) -> Vec<Vec<&'a ObservedCourseCard>> {
    let n_stories = stories.len();
    let mut buckets: Vec<Vec<&'a ObservedCourseCard>> = vec![Vec::new(); n_stories];
    if n_stories == 0 || cards.is_empty() {
        return buckets;
    }

    let mut sorted_cards: Vec<&ObservedCourseCard> = cards.iter().collect();
    sorted_cards.sort_by(|a, b| a.virtual_y.total_cmp(&b.virtual_y));
    if n_stories == 1 {
        buckets[0] = sorted_cards;
        return buckets;
    }

    let first_card_vy = sorted_cards[0].virtual_y;
    let last_card_vy = sorted_cards[sorted_cards.len() - 1].virtual_y;

    // Normalize detected story boundaries: story 0's own header always sits above `first_card_vy`
    // (around `vy ~= 395..470` inside the 0.9x scaled viewport at `design_h = 7680`) and must
    // never act as a split boundary before story 0's cards.
    let mut candidates: Vec<(f64, f64)> = story_headers
        .iter()
        .copied()
        .filter(|&(hy, _)| hy > first_card_vy + 24.0 && hy <= last_card_vy + 40.0)
        .collect();
    candidates.sort_by(|a, b| a.0.total_cmp(&b.0));

    let needed = n_stories - 1;
    if candidates.len() > needed {
        // Keep the `needed` strongest boundaries, boosting headers immediately followed by `#001/#002`.
        let mut scored: Vec<(f64, f64)> = candidates
            .into_iter()
            .map(|(hy, conf)| {
                let low_idx_bonus = sorted_cards
                    .iter()
                    .filter(|c| c.virtual_y >= hy && c.virtual_y <= hy + 380.0)
                    .take(2)
                    .map(|c| {
                        let s1 = score_display_index(&c.digit_scores, 1);
                        let s2 = score_display_index(&c.digit_scores, 2);
                        s1.max(s2).max(0.0) * 0.25
                    })
                    .sum::<f64>();
                (hy, conf + low_idx_bonus)
            })
            .collect();
        scored.sort_by(|a, b| b.1.total_cmp(&a.1));
        scored.truncate(needed);
        scored.sort_by(|a, b| a.0.total_cmp(&b.0));
        candidates = scored;
    }

    let mut boundaries: Vec<f64> = candidates.into_iter().map(|(hy, _)| hy).collect();

    // If any inter-story boundary was missed across a scroll seam, insert up to `needed - boundaries.len()`
    // splits at the strongest `#001/#002` index resets without cascading across already-anchored headers.
    while boundaries.len() < needed {
        let mut best_split_y: Option<(f64, f64)> = None;
        let mut seg_start = 0usize;
        for seg_idx in 0..=boundaries.len() {
            let seg_limit_y = boundaries.get(seg_idx).copied().unwrap_or(f64::INFINITY);
            let mut seg_end = seg_start;
            while seg_end < sorted_cards.len() && sorted_cards[seg_end].virtual_y < seg_limit_y {
                seg_end += 1;
            }
            let seg = &sorted_cards[seg_start..seg_end];
            let expected_cap = stories.get(seg_idx).map_or(2, |st| st.tasks.len().max(1));

            let mut max_idx_by_col = [0u16; 3];
            let mut last_vy_by_col = [f64::NEG_INFINITY; 3];
            for (k, &card) in seg.iter().enumerate() {
                let col = (card.column as usize).clamp(1, 2);
                let disp = card.best_display_index();
                if k >= 1 && card.virtual_y >= seg[0].virtual_y + 340.0 {
                    let prev_max = max_idx_by_col[col].max(max_idx_by_col[3 - col]);
                    let col_gap = if last_vy_by_col[col].is_finite() {
                        card.virtual_y - last_vy_by_col[col]
                    } else {
                        500.0
                    };
                    let s12 = score_display_index(&card.digit_scores, 1)
                        .max(score_display_index(&card.digit_scores, 2));
                    let reset_drop = if disp > 0 && disp < max_idx_by_col[col] {
                        (max_idx_by_col[col] - disp) as f64
                    } else if (disp == 1 || disp == 2) && prev_max >= 2 {
                        (prev_max - disp + 1) as f64 * 0.7
                    } else {
                        0.0
                    };
                    if reset_drop > 0.0 && col_gap >= 300.0 {
                        // Reject single-card digit misreads mid-story when the next card in the
                        // same column (or nearby in the other column) resumes above `prev_max`.
                        let next_same_col = seg[k + 1..]
                            .iter()
                            .take_while(|c| c.virtual_y <= card.virtual_y + 780.0)
                            .find(|c| c.column == card.column)
                            .map(|c| c.best_display_index());
                        let next_near_other = seg[k + 1..]
                            .iter()
                            .take_while(|c| c.virtual_y <= card.virtual_y + 420.0)
                            .find(|c| c.column != card.column)
                            .map(|c| c.best_display_index());
                        let is_transient_dip = next_same_col
                            .is_some_and(|nd| nd > max_idx_by_col[col] && nd > disp + 3)
                            || next_near_other.is_some_and(|nd| nd > prev_max && nd > disp + 3);
                        if !is_transient_dip {
                            let excess_bonus = if seg.len() > expected_cap { 0.8 } else { 0.0 };
                            let gap_bonus = ((col_gap - 360.0) / 400.0).clamp(0.0, 0.8);
                            let score = reset_drop * 0.6 + s12 * 0.35 + excess_bonus + gap_bonus;
                            let split_y = card.virtual_y - 24.0;
                            let too_close = boundaries.iter().any(|&b| (b - split_y).abs() < 320.0);
                            if !too_close && best_split_y.is_none_or(|(_, best_s)| score > best_s) {
                                best_split_y = Some((split_y, score));
                            }
                        }
                    }
                }
                if disp > max_idx_by_col[col] {
                    max_idx_by_col[col] = disp;
                }
                last_vy_by_col[col] = card.virtual_y;
            }

            seg_start = seg_end;
        }

        if let Some((split_y, _)) = best_split_y {
            boundaries.push(split_y);
            boundaries.sort_by(f64::total_cmp);
        } else {
            break;
        }
    }

    for card in sorted_cards {
        let s_idx = boundaries.partition_point(|&b| card.virtual_y >= b);
        buckets[s_idx.min(n_stories - 1)].push(card);
    }
    buckets
}

fn scroll_scrapbook_once(
    ctx: &mut ScanContext,
    ui: &UiTransform,
    prev_bgr: &BgrImage,
    notches: i32,
) -> Result<Option<(Frame, f64, f64)>, Error> {
    let target = ctx.target;
    let bounds = scrapbook_scroll_bounds(ui);
    let park_pt = ui.point(PARK_X, PARK_Y);

    let strip_x = ui.px(SCRAPBOOK_X0 + 80.0).round() as i32;
    let strip_w = ui.px(SCRAPBOOK_X1 - SCRAPBOOK_X0 - 160.0).round() as i32;
    let view_bot = VIEWPORT_BOTTOM_Y.min(ui.design_h - 120.0);
    // Keep all three correlation strips strictly inside the 0.9x list container (`339..7341`)
    // so after a ~4200 design-px scroll they land cleanly inside `1250..2950` (`>> 360`).
    let low_y = ui.py(view_bot - 1040.0).round() as i32;
    let low_h = ui.py(860.0).round() as i32;
    let primary_y = ui.py(view_bot - 1880.0).round() as i32;
    let primary_h = ui.py(950.0).round() as i32;
    let fb_y = ui.py(view_bot - 2780.0).round() as i32;
    let fb_h = ui.py(950.0).round() as i32;
    let min_y = ui.py(VIEWPORT_TOP_Y + 16.0).round() as i32;

    let measure_strips = |cand_bgr: &BgrImage| {
        let mut best = measure_vertical_shift(
            prev_bgr, cand_bgr, strip_x, primary_y, strip_w, primary_h, min_y, 180,
        );
        for (sy, sh) in [(low_y, low_h), (fb_y, fb_h)] {
            let alt =
                measure_vertical_shift(prev_bgr, cand_bgr, strip_x, sy, strip_w, sh, min_y, 180);
            if alt.disp_px > 3.0 && (best.disp_px <= 3.0 || alt.score > best.score) {
                best = alt;
            }
        }
        best
    };

    for attempt in 0..2 {
        if attempt > 0 {
            thread::sleep(Duration::from_millis(220));
        }
        let scroll_pt = window::scroll_point(&target, &bounds)?;
        window::scroll_with_hover(&*ctx.control, &target, scroll_pt, notches, park_pt)?;
        let after = capture::source_time();
        thread::sleep(Duration::from_millis(180));
        let Some(cand) = ctx.wait_frame(after, 1.6, false)? else {
            continue;
        };

        let shift = measure_strips(&cand.bgr);
        if shift.disp_px > 3.0 && shift.score >= 0.50 {
            return Ok(Some((cand, shift.disp_px, shift.score)));
        }

        let diff = region_diff_fraction(
            prev_bgr,
            &cand.bgr,
            ui,
            [
                SCRAPBOOK_X0 + 40.0,
                VIEWPORT_TOP_Y + 40.0,
                SCRAPBOOK_X1 - SCRAPBOOK_X0 - 80.0,
                view_bot - VIEWPORT_TOP_Y - 80.0,
            ],
            24,
        );
        if diff < 0.008 {
            return Ok(None);
        }
        // Never fire a second blind scroll against stale `prev_bgr` if the list already moved.
        if shift.disp_px > 3.0 || diff >= 0.025 {
            return Err(with_detail(
                error("error.scan.interrupted"),
                "courses unaligned theme scroll",
            ));
        }
    }
    Err(with_detail(
        error("error.scan.interrupted"),
        "courses theme scroll timeout",
    ))
}

pub(super) struct ThemeScanOutcome {
    pub entries: Vec<ScannedCourseTask>,
    pub unbound_progressed: usize,
}

/// Scroll a single theme scrapbook detail screen from top to bottom and return
/// scanned task stages for all tasks with `completed_stage > 0`, plus the count of any
/// unbound observed cards that visibly showed task progress.
pub(super) fn scan_theme(
    ctx: &mut ScanContext,
    ui: &UiTransform,
    catalog: &ScanCatalog,
    book: &CourseBookEntry,
    theme: &CourseThemeEntry,
    initial_frame: Frame,
) -> Result<ThemeScanOutcome, Error> {
    let mut frame = initial_frame;
    let mut virtual_y_offset = 0.0f64;
    let mut story_headers: Vec<(f64, f64)> = Vec::new();
    let mut observed: Vec<ObservedCourseCard> = Vec::new();
    let mut pixels_per_notch = 0.0f64;
    let mut last_disp_design = 0.0f64;
    // Defer cards near the bottom clip/fade zone (`y_banner > 6261`) while scrolling so tall
    // featured photo cards never lose their lower body inside the bottom fade mask; commit them
    // only once scrolling reaches the true bottom of the theme.
    let unclipped_banner_limit = if ui.design_h >= 4000.0 {
        (VIEWPORT_BOTTOM_Y - 1080.0).max(ui.design_h * 0.65)
    } else {
        (VIEWPORT_BOTTOM_Y - 260.0).max(ui.design_h * 0.72)
    };

    // Wait one extra frame if the initial view has not finished populating its cards yet.
    for scroll_idx in 0..=MAX_THEME_SCROLLS {
        ctx.check_window()?;

        let mut left_cards = detect_column_cards(&frame.bgr, ui, catalog, 1, book.digit_family);
        let mut right_cards = detect_column_cards(&frame.bgr, ui, catalog, 2, book.digit_family);
        if scroll_idx == 0
            && left_cards.is_empty()
            && right_cards.is_empty()
            && let Some(fresh) = ctx.capture_fresh_frame(380)?
        {
            frame = fresh;
            left_cards = detect_column_cards(&frame.bgr, ui, catalog, 1, book.digit_family);
            right_cards = detect_column_cards(&frame.bgr, ui, catalog, 2, book.digit_family);
        }

        let headers = detect_story_headers(&frame.bgr, ui);
        for (hy, hconf) in headers {
            let vy = virtual_y_offset + hy;
            if let Some(existing) = story_headers
                .iter_mut()
                .find(|(ey, _)| (*ey - vy).abs() <= 260.0)
            {
                if hconf > existing.1 {
                    *existing = (vy, hconf);
                }
            } else {
                story_headers.push((vy, hconf));
            }
        }

        // Skip cards sitting inside the scrolled top fade zone (`y < 860`) when already captured
        // cleanly below `unclipped_banner_limit` on the preceding page.
        let min_accept_y = if scroll_idx == 0 {
            0.0
        } else {
            (unclipped_banner_limit - last_disp_design - 120.0).clamp(0.0, 860.0)
        };
        let all_cards: Vec<DetectedCard> = left_cards.into_iter().chain(right_cards).collect();
        let mut merged_or_added = 0usize;
        let mut bottom_deferred = Vec::new();
        for card in all_cards {
            if card.y_banner < min_accept_y {
                continue;
            }
            if card.y_banner > unclipped_banner_limit {
                bottom_deferred.push(card);
                continue;
            }
            let vy = virtual_y_offset + card.y_banner;
            if let Some(existing) = observed
                .iter_mut()
                .find(|c| c.column == card.column && (c.virtual_y - vy).abs() <= 95.0)
            {
                existing.merge(card, vy);
            } else {
                observed.push(ObservedCourseCard::from_detected(card, vy));
                merged_or_added += 1;
            }
        }

        ctx.trace.log(format!(
            "  course ach={} theme={} p={scroll_idx} vy={virtual_y_offset:.0} headers={} obs={} (+{merged_or_added})",
            book.ach_id,
            theme.obfs_theme_id,
            story_headers.len(),
            observed.len(),
        ));

        let target_design_step = 4000.0f64.min((ui.design_h - 2400.0).max(2000.0));
        let notches = if pixels_per_notch > 0.0 {
            ((target_design_step * ui.scale) / pixels_per_notch)
                .floor()
                .clamp(1.0, window::MAX_WHEEL_NOTCHES as f64) as i32
        } else {
            6
        };

        let Some((next_frame, disp_px, shift_score)) =
            scroll_scrapbook_once(ctx, ui, &frame.bgr, notches)?
        else {
            // Reached list bottom: commit any cards sitting in the bottom band of the final view.
            for card in bottom_deferred {
                let vy = virtual_y_offset + card.y_banner;
                if let Some(existing) = observed
                    .iter_mut()
                    .find(|c| c.column == card.column && (c.virtual_y - vy).abs() <= 95.0)
                {
                    existing.merge(card, vy);
                } else {
                    observed.push(ObservedCourseCard::from_detected(card, vy));
                }
            }
            break;
        };
        if scroll_idx == MAX_THEME_SCROLLS {
            return Err(with_detail(
                error("error.scan.interrupted"),
                "courses theme scroll limit",
            ));
        }

        if disp_px >= 60.0 && shift_score >= 0.70 {
            let sample_ppn = disp_px / notches as f64;
            pixels_per_notch = if pixels_per_notch <= 0.0 {
                sample_ppn
            } else {
                pixels_per_notch * 0.7 + sample_ppn * 0.3
            };
        }

        last_disp_design = disp_px / ui.scale;
        virtual_y_offset += last_disp_design;
        frame = next_frame;
    }

    let buckets = assign_cards_to_stories(&observed, &story_headers, &theme.stories);
    let mut results: Vec<ScannedCourseTask> = Vec::new();
    let mut bound_cards = 0usize;
    let mut unbound_progressed = 0usize;

    for (story_idx, story) in theme.stories.iter().enumerate() {
        let story_cards = &buckets[story_idx];
        for col in [1u8, 2u8] {
            let mut col_cards: Vec<&ObservedCourseCard> = story_cards
                .iter()
                .copied()
                .filter(|c| c.column == col)
                .collect();
            col_cards.sort_by(|a, b| a.virtual_y.total_cmp(&b.virtual_y));

            let col_tasks: Vec<&CourseTaskEntry> =
                story.tasks.iter().filter(|t| t.column == col).collect();

            let pairs = align_column_tasks(&col_cards, &col_tasks);
            if col_cards.len() != col_tasks.len() || pairs.len() < col_tasks.len() {
                let obs_summary: Vec<String> = col_cards
                    .iter()
                    .map(|c| {
                        format!(
                            "#{:03}@{:.0}(f={},ck={},rw={},gp={},cp={})",
                            c.best_display_index(),
                            c.virtual_y,
                            c.frames,
                            c.checkmark_votes,
                            c.reward_votes,
                            c.green_pill_votes,
                            c.coral_pill_votes,
                        )
                    })
                    .collect();
                let exp_indices: Vec<u16> = col_tasks.iter().map(|t| t.display_index).collect();
                ctx.trace.log(format!(
                    "  course ach={} theme={} s={} c={} mismatch: obs={} exp={} bound={} cards=[{}] expected={exp_indices:?}",
                    book.ach_id,
                    theme.obfs_theme_id,
                    story_idx + 1,
                    col,
                    col_cards.len(),
                    col_tasks.len(),
                    pairs.len(),
                    obs_summary.join(","),
                ));
            }
            for (card_idx, card) in col_cards.iter().enumerate() {
                if pairs.iter().any(|&(ci, _)| ci == card_idx) {
                    continue;
                }
                let st = card.finalized_state();
                let claimable = st.has_unclaimed_reward();
                let multi_progressed = !st.has_checkmark
                    && !claimable
                    && (2..=5u8).all(|ts| resolve_completed_stage(&st, ts) > 0);
                if (st.has_checkmark && st.pill != Some(PillKind::InProgressCoral))
                    || claimable
                    || multi_progressed
                {
                    unbound_progressed += 1;
                }
            }
            bound_cards += pairs.len();
            for (ci, ti) in pairs {
                let state = col_cards[ci].finalized_state();
                let stage = resolve_completed_stage(&state, col_tasks[ti].total_stage);
                if stage > 0 {
                    let claimed = if state.has_unclaimed_reward() {
                        stage.saturating_sub(1)
                    } else {
                        stage
                    };
                    results.push(ScannedCourseTask {
                        obfs_task_id: col_tasks[ti].obfs_task_id,
                        completed_stage: stage,
                        claimed_stage: claimed,
                    });
                }
            }
        }
    }

    ctx.trace.log(format!(
        "course ach={} theme={} done: stories={}/{} observed={} bound={} progressed={} unbound_progressed={unbound_progressed}",
        book.ach_id,
        theme.obfs_theme_id,
        story_headers.len(),
        theme.stories.len(),
        observed.len(),
        bound_cards,
        results.len(),
    ));

    Ok(ThemeScanOutcome {
        entries: results,
        unbound_progressed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_card(col: u8, vy: f64, display_index: u16) -> ObservedCourseCard {
        let mut digit_scores = [[0.05f64; 10]; 3];
        digit_scores[0][((display_index / 100) % 10) as usize] = 0.90;
        digit_scores[1][((display_index / 10) % 10) as usize] = 0.90;
        digit_scores[2][(display_index % 10) as usize] = 0.90;
        ObservedCourseCard {
            column: col,
            virtual_y: vy,
            digit_scores,
            frames: 1,
            checkmark_votes: 1,
            reward_votes: 0,
            green_pill_votes: 0,
            coral_pill_votes: 0,
            dot_votes: Default::default(),
        }
    }

    fn mk_task(id: u32, display_index: u16, col: u8) -> CourseTaskEntry {
        CourseTaskEntry {
            obfs_task_id: id,
            display_index,
            total_stage: 1,
            column: col,
            is_full_hidden: false,
            stage_points: vec![1],
        }
    }

    #[test]
    fn monotonic_dp_skips_locked_and_hidden_tasks_without_shifting() {
        let tasks = [
            mk_task(10, 1, 1),
            mk_task(20, 3, 1), // locked/hidden on screen
            mk_task(30, 5, 1),
            mk_task(40, 7, 1),
        ];
        let c1 = mk_card(1, 200.0, 1);
        let c2 = mk_card(1, 700.0, 5);
        let c3 = mk_card(1, 1200.0, 7);

        let obs_refs = [&c1, &c2, &c3];
        let task_refs: Vec<&CourseTaskEntry> = tasks.iter().collect();
        let pairs = align_column_tasks(&obs_refs, &task_refs);
        assert_eq!(pairs, vec![(0, 0), (1, 2), (2, 3)]);
    }

    #[test]
    fn story_assignment_drops_7680_initial_header_and_recovers_missing_boundary() {
        let stories = vec![
            CourseStoryEntry {
                tasks: vec![mk_task(101, 1, 1), mk_task(102, 2, 2), mk_task(103, 3, 1)],
            },
            CourseStoryEntry {
                tasks: vec![mk_task(201, 1, 1), mk_task(202, 2, 2)],
            },
            CourseStoryEntry {
                tasks: vec![mk_task(301, 1, 1), mk_task(302, 2, 2)],
            },
        ];
        // At `design_h = 7680`, Story #1's own header sits at `vy ~= 405..467` (`> 420.0`),
        // above Story #1's first cards at `vy ~= 555`. Even if Story #2's header at `~1600`
        // was missed across a scroll seam while Story #3's header at `~2550` was detected,
        // Story #1 must NOT shift into Story #2 and Story #2's `#001` reset must split cleanly.
        let cards = vec![
            mk_card(1, 555.0, 1),
            mk_card(2, 560.0, 2),
            mk_card(1, 1020.0, 3),
            mk_card(1, 1740.0, 1),
            mk_card(2, 1750.0, 2),
            mk_card(1, 2700.0, 1),
            mk_card(2, 2710.0, 2),
        ];
        let buckets = assign_cards_to_stories(&cards, &[(466.8, 1.5), (2550.0, 1.6)], &stories);
        assert_eq!(buckets[0].len(), 3);
        assert_eq!(buckets[1].len(), 2);
        assert_eq!(buckets[2].len(), 2);
        assert_eq!(buckets[0][0].virtual_y, 555.0);
        assert_eq!(buckets[1][0].virtual_y, 1740.0);
        assert_eq!(buckets[2][0].virtual_y, 2700.0);
    }

    #[test]
    fn pill_voting_requires_majority_and_preserves_unanimous_checkmark() {
        // 2 clean completed frames + 1 noisy coral-pill frame must stay completed (`pill = None`).
        let mut c3 = mk_card(2, 1000.0, 7);
        c3.frames = 3;
        c3.checkmark_votes = 3;
        c3.coral_pill_votes = 1;
        let s3 = c3.finalized_state();
        assert!(s3.has_checkmark);
        assert_eq!(s3.pill, None);

        // 2 frames with unanimous checkmark + 1 spurious coral vote must keep `pill = None`.
        let mut c2_done = mk_card(2, 1000.0, 7);
        c2_done.frames = 2;
        c2_done.checkmark_votes = 2;
        c2_done.coral_pill_votes = 1;
        let s2_done = c2_done.finalized_state();
        assert!(s2_done.has_checkmark);
        assert_eq!(s2_done.pill, None);

        // 2 frames on a real in-progress card (0 checkmarks, 1 coral + 1 missed) keep coral pill.
        let mut c2_prog = mk_card(2, 1000.0, 7);
        c2_prog.frames = 2;
        c2_prog.checkmark_votes = 0;
        c2_prog.coral_pill_votes = 1;
        let s2_prog = c2_prog.finalized_state();
        assert!(!s2_prog.has_checkmark);
        assert_eq!(s2_prog.pill, Some(PillKind::InProgressCoral));
    }

    #[test]
    fn story_assignment_fallback_ignores_single_misread_digit_mid_story() {
        let stories = vec![
            CourseStoryEntry {
                tasks: vec![
                    mk_task(1, 1, 2),
                    mk_task(2, 2, 1),
                    mk_task(3, 3, 2),
                    mk_task(4, 4, 1),
                    mk_task(5, 5, 2),
                    mk_task(6, 6, 1),
                    mk_task(7, 7, 2),
                    mk_task(8, 8, 1),
                    mk_task(9, 9, 2),
                ],
            },
            CourseStoryEntry {
                tasks: vec![mk_task(10, 1, 1), mk_task(11, 2, 2)],
            },
        ];
        // `#007` misread as `#001` mid-story 1 (followed by `#008` and `#009`) must not hijack
        // the missing boundary from real story 2 starting at `vy = 3200`.
        let cards = vec![
            mk_card(2, 500.0, 1),
            mk_card(1, 940.0, 2),
            mk_card(2, 1130.0, 3),
            mk_card(1, 1380.0, 4),
            mk_card(2, 1570.0, 5),
            mk_card(1, 1820.0, 6),
            mk_card(2, 2010.0, 1), // misread `#007`
            mk_card(1, 2260.0, 8),
            mk_card(2, 2450.0, 9),
            mk_card(1, 3200.0, 1),
            mk_card(2, 3210.0, 2),
        ];
        let buckets = assign_cards_to_stories(&cards, &[(415.0, 1.5)], &stories);
        assert_eq!(buckets[0].len(), 9);
        assert_eq!(buckets[1].len(), 2);
        assert_eq!(buckets[1][0].virtual_y, 3200.0);
    }

    #[test]
    fn monotonic_dp_skips_spurious_card_and_binds_degraded_seventh_card() {
        // Extra spurious card in a 3-task right column is skipped cleanly without shifting.
        let tasks3 = [mk_task(1, 1, 2), mk_task(2, 3, 2), mk_task(3, 6, 2)];
        let mut spurious = mk_card(2, 1400.0, 0);
        spurious.digit_scores = [[0.10; 10]; 3];
        let c1 = mk_card(2, 500.0, 1);
        let c3 = mk_card(2, 950.0, 3);
        let c6 = mk_card(2, 1950.0, 6);
        let pairs3 = align_column_tasks(
            &[&c1, &c3, &spurious, &c6],
            &tasks3.iter().collect::<Vec<_>>(),
        );
        assert_eq!(pairs3, vec![(0, 0), (1, 1), (3, 2)]);

        // Right column of a 6-task story still binds `#007` even when its final digit confuses `7` with `1`.
        let tasks6 = [
            mk_task(1, 1, 2),
            mk_task(2, 3, 2),
            mk_task(3, 5, 2),
            mk_task(4, 7, 2),
            mk_task(5, 9, 2),
            mk_task(6, 11, 2),
        ];
        let r1 = mk_card(2, 4430.0, 1);
        let r3 = mk_card(2, 5060.0, 3);
        let r5 = mk_card(2, 5500.0, 5);
        let mut r7 = mk_card(2, 5940.0, 1);
        r7.digit_scores[2][7] = 0.35;
        let r9 = mk_card(2, 6380.0, 9);
        let r11 = mk_card(2, 6820.0, 11);
        let pairs6 = align_column_tasks(
            &[&r1, &r3, &r5, &r7, &r9, &r11],
            &tasks6.iter().collect::<Vec<_>>(),
        );
        assert_eq!(pairs6, vec![(0, 0), (1, 1), (2, 2), (3, 3), (4, 4), (5, 5)]);
    }
}
