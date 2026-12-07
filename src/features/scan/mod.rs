pub mod capture;
pub mod control;
pub mod diagnostics;
pub mod job;
pub mod layout;
pub mod menu;
pub mod pages;
pub mod progress;
pub mod runtime;
pub mod state;
pub mod types;
pub mod usecase;

pub use control::{STOP_HOTKEY_ID, check_hotkey, release_hotkey, request_stop_state};
pub use state::{ScanControl, State};
pub use types::{BoxRect, Outcome, Phase, Stage};
pub use usecase::{consume_updates, open_diagnostic, running, start, stop};
