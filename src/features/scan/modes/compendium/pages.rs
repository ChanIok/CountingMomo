use std::time::{Duration, Instant};

use crate::core::{Error, error, with_detail};
use crate::features::scan::capture::{self, Frame};
use crate::features::scan::context::{FRAME_TIMEOUT, ScanContext, ScanInterrupt};
use crate::features::scan::modes::compendium::layout;
use crate::features::scan::modes::compendium::pages_vision::{
    Anchor, Page, PageTemplates, detect_bottom, load_templates, locate_anchor, make_anchor,
    read_page,
};
use crate::features::scan::types::Stage;
use crate::features::window;

#[derive(Debug, Clone, Copy, Default)]
pub struct ScrollPlan {
    pub page_notches: i32,
    pub pixels_per_notch: f64,
}

#[derive(Default)]
pub struct CategoryState {
    pub values: Vec<i32>,
    pub last_frame_source_time: i64,
    pub previous: Page,
    pub accepted_rows: usize,
    pub previous_start: usize,
}

#[derive(Default)]
pub struct PagesState {
    pub templates: PageTemplates,
    pub scroll: ScrollPlan,
    pub category_frame: Option<Frame>,
    pub category: CategoryState,
}

const OVERLAP_ROWS: usize = 4;
const MAX_SCROLLS: i32 = 1000;
const CALIBRATION_NOTCHES: i32 = 6;
const GRID_ROW_TOLERANCE: f64 = 0.02;

struct Observation {
    page: Page,
    displacement: i32,
    advance: i32,
}

fn wait_page(
    ctx: &mut ScanContext,
    pages: &mut PagesState,
    previous: Option<&Page>,
    anchor: Option<&Anchor>,
    mut after_source_time: i64,
) -> Result<Observation, Error> {
    let layout = layout::get_layout();
    let deadline = Instant::now() + Duration::from_secs_f64(FRAME_TIMEOUT);
    let mut initial = if previous.is_some() {
        None
    } else {
        pages.category_frame.clone()
    };
    let mut require_change = false;
    let mut stage: &'static str = if previous.is_some() {
        "waiting_scroll_response"
    } else {
        "waiting_first_frame"
    };
    let mut last_error: Option<Error> = None;

    while Instant::now() < deadline {
        ctx.check_window()?;

        let frame = if let Some(first) = initial.take() {
            Ok(Some(first))
        } else {
            ctx.wait_stable_frame(after_source_time, deadline, require_change)
        };

        let frame = match frame {
            Ok(frame) => frame,
            Err(mut err) => {
                if err.detail.is_empty() {
                    err.detail = stage.to_string();
                } else {
                    err.detail = format!("{} ({stage})", err.detail);
                }
                if let Some(last) = last_error {
                    err.related.push(last);
                }
                return Err(err);
            }
        };

        let Some(frame) = frame else {
            break;
        };

        after_source_time = frame.source_time;
        require_change = true;
        pages.category.last_frame_source_time = frame.source_time;

        let bottom = detect_bottom(&frame.bgr);
        let mut displacement = 0;

        if let Some(anchor) = anchor {
            let matched = locate_anchor(&frame.bgr, anchor, layout, bottom.at_bottom);
            if !matched.valid {
                last_error = None;
                stage = "waiting_anchor";
                continue;
            }
            if matched.displacement < -1 {
                return Err(with_detail(
                    error("error.scan.interrupted"),
                    format!("anchor_wrong_direction: {}", matched.displacement),
                ));
            }
            displacement = matched.displacement.max(0);
            if displacement <= 1 && !bottom.at_bottom {
                last_error = None;
                stage = "waiting_scroll_response";
                continue;
            }
        }

        let phase = match previous {
            Some(prev) => prev.phase - displacement,
            None => layout.first_row_y,
        };
        let page = match read_page(
            &frame.bgr,
            layout,
            &pages.templates,
            phase,
            previous.is_none(),
            bottom,
        ) {
            Ok(page) => page,
            Err(err) => {
                stage = "waiting_readable_cards";
                last_error = Some(err);
                continue;
            }
        };

        let mut advance = 0;
        if let Some(prev) = previous {
            let value =
                (page.rows[0].y - prev.rows[0].y + displacement) as f64 / layout.row_step as f64;
            advance = value.round() as i32;
            if advance < 0 || (value - advance as f64).abs() > GRID_ROW_TOLERANCE {
                return Err(with_detail(
                    error("error.scan.interrupted"),
                    format!("grid_displacement_mismatch: value={value:.3} advance={advance}"),
                ));
            }
        }

        return Ok(Observation {
            page,
            displacement,
            advance,
        });
    }

    let mut err = with_detail(
        error("error.scan.interrupted"),
        format!("sample_timeout ({stage})"),
    );
    if let Some(last) = last_error {
        err.related.push(last);
    }
    Err(err)
}

fn append_page(values: &mut Vec<i32>, page: &Page, first_new: usize) {
    for row in &page.rows[first_new..] {
        for card in &row.cards {
            values.push(card.owned);
        }
    }
}

fn accept_page(ctx: &mut ScanContext, pages: &mut PagesState, page: &Page, first_new: usize) {
    append_page(&mut pages.category.values, page, first_new);
    let count = pages.category.values.len() as i32;
    ctx.progress.accepted_count += count - ctx.progress.category_count;
    ctx.progress.category_count = count;
    ctx.publish_progress();
}

fn collect_pages(ctx: &mut ScanContext, pages: &mut PagesState) -> Result<(), Error> {
    let layout = layout::get_layout();
    let target = ctx.target;

    let initial_time = pages.category_frame.as_ref().map_or(0, |f| f.source_time);
    let first = wait_page(ctx, pages, None, None, initial_time)?;

    let first_rows = first.page.rows.len();
    accept_page(ctx, pages, &first.page, 0);
    pages.category.previous = first.page;
    pages.category.accepted_rows = first_rows;
    pages.category.previous_start = 0;

    let target_pixels = layout.safe_y[1]
        - layout.scrolled_safe_top
        - layout.card_size[1]
        - (OVERLAP_ROWS as i32) * layout.row_step;

    for index in 1.. {
        let done = {
            let prev = &pages.category.previous;
            prev.bottom.at_bottom || prev.single_page
        };
        if done {
            break;
        }
        if target_pixels <= 0 {
            return Err(with_detail(
                error("error.scan.interrupted"),
                "insufficient_overlap",
            ));
        }
        if index > MAX_SCROLLS {
            return Err(with_detail(error("error.scan.interrupted"), "scroll_limit"));
        }

        ctx.check_window()?;
        let anchor = make_anchor(&pages.category.previous, layout, OVERLAP_ROWS)?;
        let location = window::scroll_point(&target, &layout.scroll_rect)?;

        let calibrating = pages.scroll.page_notches == 0;
        let notches = if calibrating {
            CALIBRATION_NOTCHES
        } else {
            pages.scroll.page_notches
        };

        window::scroll(&*ctx.control, &target, location, notches)?;
        let after_source_time = pages
            .category
            .last_frame_source_time
            .max(capture::source_time());

        let previous_snapshot = pages.category.previous.clone();
        let obs = wait_page(
            ctx,
            pages,
            Some(&previous_snapshot),
            Some(&anchor),
            after_source_time,
        )?;

        let plan = &mut pages.scroll;
        if plan.pixels_per_notch > 0.0
            && !obs.page.bottom.at_bottom
            && ((obs.displacement as f64) - (notches as f64) * plan.pixels_per_notch).abs()
                > layout.row_step as f64
        {
            return Err(with_detail(
                error("error.scan.interrupted"),
                "calibration_mismatch",
            ));
        }
        if calibrating && !obs.page.bottom.at_bottom {
            if obs.displacement <= 1 {
                return Err(with_detail(
                    error("error.scan.interrupted"),
                    "insufficient_calibration",
                ));
            }
            plan.pixels_per_notch = obs.displacement as f64 / notches as f64;
            plan.page_notches = ((target_pixels as f64 / plan.pixels_per_notch).floor() as i32)
                .clamp(1, window::MAX_WHEEL_NOTCHES);
        }

        let current_start = pages.category.previous_start + obs.advance as usize;
        let accepted_rows = pages.category.accepted_rows;
        if current_start > accepted_rows {
            return Err(with_detail(
                error("error.scan.interrupted"),
                format!("uncovered_rows: start={current_start} accepted={accepted_rows}"),
            ));
        }

        let first_new = accepted_rows.saturating_sub(current_start);
        accept_page(ctx, pages, &obs.page, first_new);
        let new_rows = obs.page.rows.len();
        pages.category.accepted_rows = accepted_rows.max(current_start + new_rows);
        pages.category.previous = obs.page;
        pages.category.previous_start = current_start;
    }

    Ok(())
}

pub fn prepare(ctx: &ScanContext) -> Result<PagesState, ScanInterrupt> {
    let templates = ctx.must(load_templates())?;
    Ok(PagesState {
        templates,
        ..Default::default()
    })
}

pub fn read_all_pages(
    ctx: &mut ScanContext,
    pages: &mut PagesState,
    initial_frame: Option<Frame>,
) -> Result<Vec<i32>, ScanInterrupt> {
    pages.category_frame = initial_frame;
    ctx.set_stage(Stage::Collecting);
    pages.category = CategoryState::default();
    ctx.must(ctx.check_window())?;
    let res = collect_pages(ctx, pages);
    ctx.must(res)?;
    Ok(std::mem::take(&mut pages.category.values))
}
