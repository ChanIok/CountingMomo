use std::fs;

use serde::Serialize;

use crate::core::{Error, error, with_detail};
use crate::features::scan::catalog::UiTransform;
use crate::features::scan::state::WorkerContext;
use crate::features::scan::types::{CategorySummary, Outcome, Phase, Progress, ScanMode};
use crate::utils::string::path_utf8;
use crate::utils::{file, image};
use crate::vision::{BgrImage, Rect};

fn redact_uid(img: &mut BgrImage) {
    let w = img.width() as i32;
    let h = img.height() as i32;
    if w <= 0 || h <= 0 {
        return;
    }
    let scale = UiTransform::new(w, h).scale;
    let mask_w = ((320.0 * scale).ceil() as i32).max(160).min(w);
    let mask_h = ((64.0 * scale).ceil() as i32).max(32).min(h);
    img.fill_rect(Rect::new(0, h - mask_h, mask_w, mask_h), [0, 0, 0]);
}

#[derive(Serialize)]
struct Report<'a> {
    version: &'static str,
    build: &'static str,
    mode: ScanMode,
    created_at: &'a str,
    status: Phase,
    progress: &'a Progress,
    navigation_stage: &'a str,
    message: &'a Error,
    warning: &'a Error,
    elapsed_seconds: f64,
    summaries: &'a [CategorySummary],
    sanity_issues: &'a [String],
    snapshots: &'a [String],
    image_error: Option<&'a Error>,
}

pub fn save(ctx: &WorkerContext, outcome: &mut Outcome) -> Result<(), Error> {
    let trace = &ctx.session.trace;
    let should_save = outcome.status == Phase::Failed
        || !outcome.warning.is_empty()
        || trace.always_save
        || !trace.sanity_issues.is_empty();
    if !should_save {
        return Ok(());
    }

    let created_at = file::timestamp();
    let directory = ctx.request.diagnostic_root.join(&created_at);
    if let Err(err) = fs::create_dir_all(&directory) {
        return Err(with_detail(
            error("error.storage.write_failed"),
            format!("create_dir_all {}: {err}", path_utf8(&directory)),
        ));
    }
    outcome.diagnostic = directory.clone();

    let mut image_error: Option<Error> = None;
    let mut record_img_err = |err: Error| match &mut image_error {
        None => image_error = Some(err),
        Some(first) => first.related.push(err),
    };

    if outcome.status == Phase::Failed || !outcome.warning.is_empty() {
        let category = &ctx.session.pages.category;
        let menu = &ctx.session.menu;
        let selected_image = if let Some(frame) = ctx.session.last_frame.as_ref() {
            Some(frame)
        } else if !category.last_image.is_empty()
            && menu
                .last_frame
                .as_ref()
                .is_none_or(|frame| category.last_frame_source_time >= frame.source_time)
        {
            Some(&category.last_image)
        } else {
            menu.last_frame.as_ref().map(|frame| &frame.bgr)
        };

        if let Some(src) = selected_image
            && !src.is_empty()
        {
            let mut copy = src.clone();
            redact_uid(&mut copy);
            if let Err(err) = image::save_png(&directory.join("failure.png"), &copy) {
                record_img_err(err);
            }
        }
    }

    let mut saved_snapshots: Vec<String> = Vec::new();
    for (name, img) in &trace.snapshots {
        let filename = format!("{name}.png");
        let mut copy = img.clone();
        redact_uid(&mut copy);
        if let Err(err) = image::save_png(&directory.join(&filename), &copy) {
            record_img_err(err);
        } else {
            saved_snapshots.push(filename);
        }
    }

    if !trace.lines.is_empty() {
        let mut body = trace.lines.join("\n");
        body.push('\n');
        let _ = file::write(&directory.join("trace.log"), &body);
    }

    let summaries: &[CategorySummary] = if !outcome.summaries.is_empty() {
        &outcome.summaries
    } else {
        &ctx.session.summaries
    };

    let report = Report {
        version: env!("COUNTING_MOMO_VERSION"),
        build: env!("COUNTING_MOMO_BUILD"),
        mode: outcome.mode,
        created_at: &created_at,
        status: outcome.status,
        progress: &ctx.session.progress,
        navigation_stage: &ctx.session.menu.stage,
        message: &outcome.message,
        warning: &outcome.warning,
        elapsed_seconds: outcome.elapsed_seconds,
        summaries,
        sanity_issues: &trace.sanity_issues,
        snapshots: &saved_snapshots,
        image_error: image_error.as_ref(),
    };

    let saved = serde_json::to_string_pretty(&report)
        .map_err(|err| {
            with_detail(
                error("error.storage.write_failed"),
                format!("serialize report: {err}"),
            )
        })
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
