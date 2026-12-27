use std::fs;
use std::time::Instant;

use serde::Serialize;

use crate::core::{Error, error, with_detail};
use crate::features::scan::context::ScanContext;
use crate::features::scan::shared::UiTransform;
use crate::features::scan::types::{CategorySummary, Outcome, Phase, Progress, ScanMode};
use crate::utils::string::path_utf8;
use crate::utils::{file, image};
use crate::vision::{BgrImage, Rect};

const MAX_TRACE_SNAPSHOTS: usize = 12;

pub struct DiagnosticTrace {
    pub started: Instant,
    pub always_save: bool,
    pub lines: Vec<String>,
    pub sanity_issues: Vec<String>,
    pub snapshots: Vec<(String, BgrImage)>,
}

impl Default for DiagnosticTrace {
    fn default() -> Self {
        Self {
            started: Instant::now(),
            always_save: false,
            lines: Vec::new(),
            sanity_issues: Vec::new(),
            snapshots: Vec::new(),
        }
    }
}

impl DiagnosticTrace {
    pub fn new(always_save: bool) -> Self {
        Self {
            started: Instant::now(),
            always_save,
            lines: Vec::new(),
            sanity_issues: Vec::new(),
            snapshots: Vec::new(),
        }
    }

    pub fn log(&mut self, msg: impl AsRef<str>) {
        let dt = self.started.elapsed().as_secs_f64();
        self.lines.push(format!("[+{dt:06.2}s] {}", msg.as_ref()));
    }

    pub fn issue(
        &mut self,
        msg: impl Into<String>,
        frame: Option<&BgrImage>,
        snap_name: Option<&str>,
    ) {
        let text = msg.into();
        let dt = self.started.elapsed().as_secs_f64();
        self.lines.push(format!("[+{dt:06.2}s] [SANITY] {text}"));
        self.sanity_issues.push(text);
        if let (Some(img), Some(name)) = (frame, snap_name) {
            self.snapshot(name, img);
        }
    }

    pub fn snapshot(&mut self, name: &str, img: &BgrImage) {
        if !img.is_empty()
            && self.snapshots.len() < MAX_TRACE_SNAPSHOTS
            && !self.snapshots.iter().any(|(n, _)| n == name)
        {
            self.snapshots.push((name.to_string(), img.clone()));
        }
    }
}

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

pub fn save(ctx: &ScanContext, outcome: &mut Outcome) -> Result<(), Error> {
    let trace = &ctx.trace;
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

    if (outcome.status == Phase::Failed || !outcome.warning.is_empty())
        && let Some(src) = ctx.last_frame.as_ref()
        && !src.is_empty()
    {
        let mut copy = src.clone();
        redact_uid(&mut copy);
        if let Err(err) = image::save_png(&directory.join("failure.png"), &copy) {
            record_img_err(err);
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
        &ctx.summaries
    };

    let report = Report {
        version: env!("COUNTING_MOMO_VERSION"),
        build: env!("COUNTING_MOMO_BUILD"),
        mode: outcome.mode,
        created_at: &created_at,
        status: outcome.status,
        progress: &ctx.progress,
        navigation_stage: &ctx.navigation_stage,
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
