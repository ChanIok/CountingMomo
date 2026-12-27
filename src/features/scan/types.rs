use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::core::Error;
use crate::features::result::ExportData;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanMode {
    #[default]
    Compendium,
    Readables,
    Rejuvenate,
    Sketches,
    Courses,
    Records,
}

impl ScanMode {
    pub const COUNT: usize = 6;

    pub const ALL: [Self; Self::COUNT] = [
        Self::Compendium,
        Self::Readables,
        Self::Rejuvenate,
        Self::Sketches,
        Self::Courses,
        Self::Records,
    ];

    pub const fn index(self) -> usize {
        match self {
            Self::Compendium => 0,
            Self::Readables => 1,
            Self::Rejuvenate => 2,
            Self::Sketches => 3,
            Self::Courses => 4,
            Self::Records => 5,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Compendium => "compendium",
            Self::Readables => "readables",
            Self::Rejuvenate => "rejuvenate",
            Self::Sketches => "sketches",
            Self::Courses => "courses",
            Self::Records => "records",
        }
    }

    pub fn from_str_opt(value: &str) -> Option<Self> {
        match value {
            "compendium" => Some(Self::Compendium),
            "readables" => Some(Self::Readables),
            "rejuvenate" => Some(Self::Rejuvenate),
            "sketches" => Some(Self::Sketches),
            "courses" => Some(Self::Courses),
            "records" => Some(Self::Records),
            _ => None,
        }
    }
}

/// `[left, top, right, bottom]` in native pixels, half-open on right/bottom.
pub type BoxRect = [i32; 4];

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
