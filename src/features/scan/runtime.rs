use std::sync::Arc;

use crate::core::Error;
use crate::features::catalog_update;
use crate::features::scan::capture;
use crate::features::scan::catalog::{self, AppVersion, CatalogStatus};
use crate::features::scan::control;
use crate::features::scan::layout;
use crate::features::scan::menu::{self, Catalog, Group, Icon};
use crate::features::scan::pages;
use crate::features::scan::progress::publish_progress;
use crate::features::scan::state::{ScanControl, Session, WorkerContext};
use crate::features::scan::types::{CategorySummary, Stage};
use crate::features::window;
use crate::utils::file;

const FRAME_TIMEOUT: f64 = 8.0;
const STABLE_SECONDS: f64 = 0.25;
const CATALOG_VERTICAL_WIDTH: i32 = 960;
const CATALOG_VERTICAL_HEIGHT: i32 = 3840;

pub enum ScanInterrupt {
    Stop(Error),
    Abort(Error),
}

pub fn fail(ctrl: &ScanControl, err: Error) -> ScanInterrupt {
    if control::stop_requested(ctrl) {
        ScanInterrupt::Stop(err)
    } else {
        ScanInterrupt::Abort(err)
    }
}

pub fn must<T>(ctrl: &ScanControl, result: Result<T, Error>) -> Result<T, ScanInterrupt> {
    result.map_err(|err| fail(ctrl, err))
}

pub fn release_run(ctx: &mut WorkerContext) {
    ctx.session = Session::default();
}

pub fn prepare_window(ctx: &mut WorkerContext) -> Result<(), ScanInterrupt> {
    menu::prepare(ctx, FRAME_TIMEOUT)?;
    ctx.session.resources.frame_timeout = FRAME_TIMEOUT;
    let planned: usize = ctx
        .session
        .menu
        .catalog
        .groups
        .iter()
        .map(|g| g.categories.len())
        .sum();
    ctx.session.progress.planned_categories = planned as i32;
    publish_progress(ctx);

    pages::begin(ctx)?;

    let explicit = if ctx.request.hwnd.0.is_null() {
        None
    } else {
        Some(ctx.request.hwnd)
    };
    let found = must(
        &ctx.control,
        window::find(explicit, window::GAME_EXECUTABLE),
    )?;
    let layout = layout::get_layout();

    ctx.session.progress.stage = Stage::AdjustingWindow;
    publish_progress(ctx);

    let target = must(
        &ctx.control,
        window::prepare(
            &ctx.control,
            &mut ctx.original_window,
            found,
            layout.reference_size[0],
            layout.reference_size[1],
            FRAME_TIMEOUT,
        ),
    )?;
    ctx.session.resources.target = target;

    ctx.session.progress.stage = Stage::WaitingForeground;
    publish_progress(ctx);
    must(&ctx.control, window::activate(&ctx.control, &target))?;
    Ok(())
}

/// Prepare game window for Sketches / Rejuvenate modes (tall borderless vertical layout).
pub fn prepare_catalog_window(ctx: &mut WorkerContext) -> Result<(), ScanInterrupt> {
    // Fail fast when a cached catalog check already established that the latest catalog requires a
    // newer executable, preventing scans against stale local data.
    let current_exe = AppVersion::current();
    if let Ok(data_dir) = file::data_directory()
        && let Some(req) = catalog_update::pending_exe_update(&data_dir, current_exe)
    {
        return Err(fail(
            &ctx.control,
            catalog::exe_too_old_error(&req, current_exe),
        ));
    }

    // Load or automatically download catalog before touching or activating the game window.
    let loaded = match catalog::load() {
        Ok(cat) => cat,
        Err(load_err) => match catalog::inspect_metadata() {
            CatalogStatus::Missing
            | CatalogStatus::Invalid
            | CatalogStatus::CatalogTooOld { .. } => {
                ctx.session.progress.stage = Stage::DownloadingCatalog;
                publish_progress(ctx);
                must(
                    &ctx.control,
                    catalog_update::ensure_catalog_for_scan(&ctx.control.stop),
                )?
            }
            CatalogStatus::Ready(_) | CatalogStatus::ExeTooOld(_) => {
                return Err(fail(&ctx.control, load_err));
            }
        },
    };
    ctx.session.trace.log(format!(
        "catalog loaded: game={} updated={} ({})",
        loaded.meta.game_version,
        catalog::format_local_timestamp(loaded.meta.generated_at),
        loaded.meta.generated_at,
    ));
    ctx.session.catalog = Some(loaded);
    ctx.session.resources.frame_timeout = FRAME_TIMEOUT;
    publish_progress(ctx);

    let explicit = if ctx.request.hwnd.0.is_null() {
        None
    } else {
        Some(ctx.request.hwnd)
    };
    let found = must(
        &ctx.control,
        window::find(explicit, window::GAME_EXECUTABLE),
    )?;

    ctx.session.progress.stage = Stage::AdjustingWindow;
    publish_progress(ctx);

    let target = must(
        &ctx.control,
        window::prepare(
            &ctx.control,
            &mut ctx.original_window,
            found,
            CATALOG_VERTICAL_WIDTH,
            CATALOG_VERTICAL_HEIGHT,
            FRAME_TIMEOUT,
        ),
    )?;
    ctx.session.resources.target = target;

    ctx.session.progress.stage = Stage::WaitingForeground;
    publish_progress(ctx);
    must(&ctx.control, window::activate(&ctx.control, &target))?;
    Ok(())
}

pub fn start_capture(ctx: &mut WorkerContext) -> Result<(), ScanInterrupt> {
    let target = ctx.session.resources.target;
    let layout = layout::get_layout();
    let started = capture::start(
        ctx,
        target.hwnd,
        capture::Settings {
            width: target.width,
            height: target.height,
            comparison_rect: layout.stability_rect,
            stable_seconds: STABLE_SECONDS,
            channel_tolerance: 0,
            max_diff_fraction: 0.0,
        },
    );
    must(&ctx.control, started)?;
    ctx.session.progress.stage = Stage::WaitingLayout;
    publish_progress(ctx);
    Ok(())
}

pub fn catalog(ctx: &WorkerContext) -> Arc<Catalog> {
    ctx.session.menu.catalog.clone()
}

pub fn enter_menu(ctx: &mut WorkerContext) -> Result<(), ScanInterrupt> {
    let res = menu::begin(ctx);
    must(&ctx.control, res)
}

pub fn expand(ctx: &mut WorkerContext, group: &Group) -> Result<(), ScanInterrupt> {
    let res = menu::open_group(ctx, group);
    must(&ctx.control, res)
}

pub fn select(ctx: &mut WorkerContext, group: &Group, icon: &Icon) -> Result<(), ScanInterrupt> {
    {
        let progress = &mut ctx.session.progress;
        progress.category = icon.definition.id.to_string();
        progress.category_count = 0;
        progress.stage = Stage::SwitchingCategory;
    }
    publish_progress(ctx);
    let res = menu::visit(ctx, group, icon);
    must(&ctx.control, res)
}

pub fn accept(ctx: &mut WorkerContext, id: &str, values: Vec<i32>) {
    let owned = values.iter().filter(|&&v| v == 1).count() as i32;
    let count = values.len() as i32;
    ctx.session.summaries.push(CategorySummary {
        id: id.to_string(),
        count,
        owned,
    });
    ctx.session.results.insert(id.to_string(), values);
    ctx.session.progress.completed_categories += 1;
    ctx.session.progress.category_count = 0;
    publish_progress(ctx);
}

pub fn publish(ctx: &mut WorkerContext) {
    ctx.session.progress.category.clear();
    ctx.session.progress.stage = Stage::Completed;
    publish_progress(ctx);
}
