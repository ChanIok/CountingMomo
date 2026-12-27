mod compendium;
mod courses;
mod readables;
mod records;
mod rejuvenate;
mod sketches;

use crate::features::result::ExportData;
use crate::features::scan::context::{ScanContext, ScanInterrupt};
use crate::features::scan::types::ScanMode;

pub fn run(ctx: &mut ScanContext) -> Result<ExportData, ScanInterrupt> {
    match ctx.request.mode {
        ScanMode::Compendium => compendium::run(ctx),
        ScanMode::Sketches => sketches::run(ctx),
        ScanMode::Rejuvenate => rejuvenate::run(ctx),
        ScanMode::Courses => courses::run(ctx),
        ScanMode::Readables => readables::run(ctx),
        ScanMode::Records => records::run(ctx),
    }
}
