use std::fs;

use serde::Serialize;

use crate::core::{Error, Message, arg, error, error_with, with_detail};
use crate::features::scan::state::WorkerContext;
use crate::features::scan::types::{Outcome, Phase, Progress};
use crate::utils::string::path_utf8;
use crate::utils::{file, image};
use crate::vision::Rect;

#[derive(Serialize)]
struct Report<'a> {
    version: &'static str,
    build: &'static str,
    created_at: &'a str,
    status: Phase,
    progress: &'a Progress,
    navigation_stage: &'a Message,
    message: &'a Error,
    warning: &'a Error,
    elapsed_seconds: f64,
    image_error: Option<&'a Error>,
}

pub fn save(ctx: &WorkerContext, outcome: &mut Outcome) -> Result<(), Error> {
    if outcome.status != Phase::Failed && outcome.warning.is_empty() {
        return Ok(());
    }

    let created_at = file::timestamp();
    let directory = ctx.request.diagnostic_root.join(&created_at);
    if let Err(err) = fs::create_dir_all(&directory) {
        return Err(with_detail(
            error_with(
                "error.scan.create_directory",
                vec![arg(path_utf8(&directory))],
            ),
            err.to_string(),
        ));
    }
    outcome.diagnostic = directory.clone();

    let category = &ctx.session.pages.category;
    let menu = &ctx.session.menu;
    let selected_image = if !category.last_image.is_empty()
        && menu
            .last_frame
            .as_ref()
            .is_none_or(|frame| category.last_frame_source_time >= frame.source_time)
    {
        Some(&category.last_image)
    } else {
        menu.last_frame.as_ref().map(|frame| &frame.bgr)
    };

    let mut image_error: Option<Error> = None;
    if let Some(src) = selected_image
        && !src.is_empty()
    {
        let mut copy = src.clone();
        if copy.width() >= 160 && copy.height() >= 3840 {
            copy.fill_rect(Rect::new(0, 3808, 160, 32), [0, 0, 0]);
        }
        if let Err(err) = image::save_png(&directory.join("failure.png"), &copy) {
            image_error = Some(err);
        }
    }

    let report = Report {
        version: env!("COUNTING_MOMO_VERSION"),
        build: env!("COUNTING_MOMO_BUILD"),
        created_at: &created_at,
        status: outcome.status,
        progress: &ctx.session.progress,
        navigation_stage: &menu.stage,
        message: &outcome.message,
        warning: &outcome.warning,
        elapsed_seconds: outcome.elapsed_seconds,
        image_error: image_error.as_ref(),
    };

    let saved = serde_json::to_string(&report)
        .map_err(|err| with_detail(error("error.diagnostics.save_failed"), err.to_string()))
        .and_then(|json| file::write(&directory.join("report.json"), &json));

    if let Err(mut save_err) = saved {
        if let Some(img_err) = image_error {
            save_err.related.push(img_err);
        }
        return Err(save_err);
    }
    if let Some(img_err) = image_error {
        return Err(img_err);
    }
    Ok(())
}
