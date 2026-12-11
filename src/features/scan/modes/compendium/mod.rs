mod layout;
mod menu;
mod menu_vision;
mod pages;
mod pages_vision;

use crate::features::result::{Categories, ExportData};
use crate::features::scan::capture;
use crate::features::scan::context::{STABLE_SECONDS, ScanContext, ScanInterrupt};
use crate::features::scan::types::{CategorySummary, Stage};

pub fn run(ctx: &mut ScanContext) -> Result<ExportData, ScanInterrupt> {
    let mut menu_state = menu::prepare(ctx)?;
    let planned: usize = menu_state
        .catalog
        .groups
        .iter()
        .map(|g| g.categories.len())
        .sum();
    ctx.progress.planned_categories = planned as i32;
    ctx.publish_progress();

    let mut pages_state = pages::prepare(ctx)?;

    let layout = layout::get_layout();
    let target = ctx.prepare_window(layout.reference_size[0], layout.reference_size[1])?;
    ctx.trace.log(format!(
        "compendium start: target={}x{} planned={planned} debug={}",
        target.width, target.height, ctx.request.debug_diagnostics
    ));
    ctx.start_capture(capture::Settings {
        width: target.width,
        height: target.height,
        comparison_rect: layout.stability_rect,
        stable_seconds: STABLE_SECONDS,
        channel_tolerance: 0,
        max_diff_fraction: 0.0,
    })?;

    let begun = menu::begin(ctx, &mut menu_state);
    ctx.must(begun)?;

    let mut results = Categories::new();
    let catalog = menu_state.catalog.clone();
    for group in &catalog.groups {
        let opened = menu::open_group(ctx, &mut menu_state, group);
        ctx.must(opened)?;
        for icon in &group.categories {
            ctx.progress.category = icon.definition.id.to_string();
            ctx.progress.category_count = 0;
            ctx.set_stage(Stage::SwitchingCategory);

            let visited = menu::visit(ctx, &mut menu_state, group, icon);
            ctx.must(visited)?;
            let values =
                pages::read_all_pages(ctx, &mut pages_state, menu_state.last_frame.clone())?;

            let owned = values.iter().filter(|&&v| v == 1).count() as i32;
            let count = values.len() as i32;
            ctx.trace.log(format!(
                "compendium category={}: count={count} owned={owned}",
                icon.definition.id
            ));
            ctx.summaries.push(CategorySummary {
                id: icon.definition.id.to_string(),
                count,
                owned,
            });
            results.insert(icon.definition.id.to_string(), values);
            ctx.progress.completed_categories += 1;
            ctx.progress.category_count = 0;
            ctx.publish_progress();
        }
    }

    ctx.trace.log(format!(
        "compendium finished: categories={} accepted={}",
        ctx.summaries.len(),
        ctx.progress.accepted_count
    ));
    ctx.finish_progress();
    Ok(ExportData::Compendium(results))
}
