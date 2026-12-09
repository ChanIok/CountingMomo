pub mod vision;

use std::time::{Duration, Instant};

use crate::core::{Error, error, with_detail};
use crate::features::scan::capture::{self, Frame};
use crate::features::scan::layout;
use crate::features::scan::pages::vision::{
    detect_bottom, load_templates, locate_anchor, make_anchor, read_page,
};
use crate::features::scan::progress::publish_progress;
use crate::features::scan::runtime::{self, ScanInterrupt};
use crate::features::scan::state::WorkerContext;
use crate::features::scan::types::{Anchor, Page, Stage};
use crate::features::window;
use crate::vision::{BgrImage, GrayImage};

#[derive(Debug, Clone, Copy, Default)]
pub struct ScrollPlan {
    pub page_notches: i32,
    pub pixels_per_notch: f64,
}

#[derive(Default)]
pub struct CategoryState {
    pub values: Vec<i32>,
    pub last_image: BgrImage,
    pub last_frame_source_time: i64,
    pub previous: Page,
    pub accepted_rows: usize,
    pub previous_start: usize,
}

#[derive(Default)]
pub struct PageTemplates {
    pub hidden_question: GrayImage,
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
    ctx: &mut WorkerContext,
    previous: Option<&Page>,
    anchor: Option<&Anchor>,
    mut after_source_time: i64,
) -> Result<Observation, Error> {
    let layout = layout::get_layout();
    let target = ctx.session.resources.target;
    let deadline = Instant::now() + Duration::from_secs_f64(ctx.session.resources.frame_timeout);
    let mut initial = if previous.is_some() {
        None
    } else {
        ctx.session.pages.category_frame.clone()
    };
    let mut require_change = false;
    let mut stage: &'static str = if previous.is_some() {
        "waiting_scroll_response"
    } else {
        "waiting_first_frame"
    };
    let mut last_error: Option<Error> = None;

    while Instant::now() < deadline {
        window::check(&ctx.control, &target, true)?;

        let frame = if let Some(first) = initial.take() {
            Ok(Some(first))
        } else {
            let ctrl = &ctx.control;
            capture::wait_stable_frame(
                &mut ctx.capture,
                after_source_time,
                deadline,
                || window::check(ctrl, &target, true),
                require_change,
            )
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
        ctx.session.pages.category.last_image = frame.bgr.clone();
        ctx.session.pages.category.last_frame_source_time = frame.source_time;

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
            &ctx.session.pages.templates,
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

fn accept_page(ctx: &mut WorkerContext, page: &Page, first_new: usize) {
    append_page(&mut ctx.session.pages.category.values, page, first_new);
    let count = ctx.session.pages.category.values.len() as i32;
    let progress = &mut ctx.session.progress;
    progress.accepted_count += count - progress.category_count;
    progress.category_count = count;
    publish_progress(ctx);
}

fn collect_pages(ctx: &mut WorkerContext) -> Result<(), Error> {
    let layout = layout::get_layout();
    let target = ctx.session.resources.target;

    let initial_time = ctx
        .session
        .pages
        .category_frame
        .as_ref()
        .map_or(0, |f| f.source_time);
    let first = wait_page(ctx, None, None, initial_time)?;

    let first_rows = first.page.rows.len();
    accept_page(ctx, &first.page, 0);
    ctx.session.pages.category.previous = first.page;
    ctx.session.pages.category.accepted_rows = first_rows;
    ctx.session.pages.category.previous_start = 0;

    let target_pixels = layout.safe_y[1]
        - layout.scrolled_safe_top
        - layout.card_size[1]
        - (OVERLAP_ROWS as i32) * layout.row_step;

    for index in 1.. {
        let done = {
            let prev = &ctx.session.pages.category.previous;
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

        window::check(&ctx.control, &target, true)?;
        let anchor = make_anchor(&ctx.session.pages.category.previous, layout, OVERLAP_ROWS)?;
        let location = window::scroll_point(&target, &layout.scroll_rect)?;

        let calibrating = ctx.session.pages.scroll.page_notches == 0;
        let notches = if calibrating {
            CALIBRATION_NOTCHES
        } else {
            ctx.session.pages.scroll.page_notches
        };

        window::scroll(&ctx.control, &target, location, notches)?;
        let after_source_time = ctx
            .session
            .pages
            .category
            .last_frame_source_time
            .max(capture::source_time());

        let previous_snapshot = ctx.session.pages.category.previous.clone();
        let obs = wait_page(
            ctx,
            Some(&previous_snapshot),
            Some(&anchor),
            after_source_time,
        )?;

        let plan = &mut ctx.session.pages.scroll;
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

        let current_start = ctx.session.pages.category.previous_start + obs.advance as usize;
        let accepted_rows = ctx.session.pages.category.accepted_rows;
        if current_start > accepted_rows {
            return Err(with_detail(
                error("error.scan.interrupted"),
                format!("uncovered_rows: start={current_start} accepted={accepted_rows}"),
            ));
        }

        let first_new = accepted_rows.saturating_sub(current_start);
        accept_page(ctx, &obs.page, first_new);
        let new_rows = obs.page.rows.len();
        ctx.session.pages.category.accepted_rows = accepted_rows.max(current_start + new_rows);
        ctx.session.pages.category.previous = obs.page;
        ctx.session.pages.category.previous_start = current_start;
    }

    Ok(())
}

pub fn begin(ctx: &mut WorkerContext) -> Result<(), ScanInterrupt> {
    let templates = runtime::must(&ctx.control, load_templates())?;
    ctx.session.pages.templates = templates;
    Ok(())
}

pub fn read_all_pages(ctx: &mut WorkerContext) -> Result<Vec<i32>, ScanInterrupt> {
    ctx.session.pages.category_frame = ctx.session.menu.last_frame.clone();
    ctx.session.progress.stage = Stage::Collecting;
    publish_progress(ctx);
    ctx.session.pages.category = CategoryState::default();
    runtime::must(
        &ctx.control,
        window::check(&ctx.control, &ctx.session.resources.target, true),
    )?;
    let res = collect_pages(ctx);
    runtime::must(&ctx.control, res)?;
    Ok(std::mem::take(&mut ctx.session.pages.category.values))
}
