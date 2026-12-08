use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::core::Error;
use crate::features::result::ExportData;
use crate::vision::GrayImage;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanMode {
    #[default]
    Compendium,
    Sketches,
    Rejuvenate,
}

impl ScanMode {
    pub const COUNT: usize = 3;

    pub const fn index(self) -> usize {
        match self {
            Self::Compendium => 0,
            Self::Sketches => 1,
            Self::Rejuvenate => 2,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Compendium => "compendium",
            Self::Sketches => "sketches",
            Self::Rejuvenate => "rejuvenate",
        }
    }

    pub fn from_str_opt(value: &str) -> Option<Self> {
        match value {
            "compendium" => Some(Self::Compendium),
            "sketches" => Some(Self::Sketches),
            "rejuvenate" => Some(Self::Rejuvenate),
            _ => None,
        }
    }
}

/// `[left, top, right, bottom]` in native pixels, half-open on right/bottom.
pub type BoxRect = [i32; 4];

#[derive(Debug, Clone, Copy)]
pub struct Layout {
    pub reference_size: [i32; 2],
    pub stability_rect: BoxRect,
    pub columns: [i32; 3],
    pub columns_without_scrollbar: [i32; 3],
    pub first_row_y: i32,
    pub row_step: i32,
    pub card_size: [i32; 2],
    pub safe_y: [i32; 2],
    pub scrolled_safe_top: i32,
    pub bottom_safe_y: i32,
    pub scroll_rect: BoxRect,
    pub name_tracking_rect: BoxRect,
}

#[derive(Debug, Clone, Default)]
pub struct Sample {
    pub column: i32,
    pub owned: i32,
    pub hidden: bool,
    pub name: GrayImage,
}

#[derive(Debug, Clone, Default)]
pub struct Row {
    pub y: i32,
    pub cards: Vec<Sample>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct BottomResult {
    pub at_bottom: bool,
    #[allow(dead_code)]
    pub clear_fraction: f64,
    #[allow(dead_code)]
    pub contrast_median: f64,
}

#[derive(Debug, Clone, Default)]
pub struct Page {
    pub rows: Vec<Row>,
    pub phase: i32,
    pub bottom: BottomResult,
    pub single_page: bool,
}

#[derive(Debug, Clone, Default)]
pub struct AnchorTemplate {
    pub row: i32,
    pub column: i32,
    pub pixels: GrayImage,
}

#[derive(Debug, Clone, Default)]
pub struct Anchor {
    pub y: i32,
    pub span_rows: i32,
    pub templates: Vec<AnchorTemplate>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct AnchorMatch {
    pub valid: bool,
    pub displacement: i32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    #[default]
    Ready,
    Running,
    Stopping,
    Completed,
    Stopped,
    Failed,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    #[default]
    Preparing,
    DownloadingCatalog,
    AdjustingWindow,
    WaitingForeground,
    WaitingLayout,
    SwitchingCategory,
    Collecting,
    Completed,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    pub stage: Stage,
    pub category: String,
    pub completed_categories: i32,
    pub planned_categories: i32,
    pub category_count: i32,
    pub accepted_count: i32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CategorySummary {
    pub id: String,
    pub count: i32,
    pub owned: i32,
}

#[derive(Debug, Clone, Default)]
pub struct Outcome {
    pub mode: ScanMode,
    pub status: Phase,
    pub message: Error,
    pub warning: Error,
    pub export: ExportData,
    pub summaries: Vec<CategorySummary>,
    pub diagnostic: PathBuf,
    pub elapsed_seconds: f64,
}
