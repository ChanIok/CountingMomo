use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

use windows::Win32::Foundation::{HANDLE, HWND};

use crate::core::Error;
use crate::features::result::Categories;
use crate::features::scan::capture::CaptureState;
use crate::features::scan::menu::MenuState;
use crate::features::scan::pages::PagesState;
use crate::features::scan::types::{CategorySummary, Outcome, Phase, Progress};
use crate::features::window::{SavedWindow, Target};

#[derive(Debug, Clone, Copy)]
pub struct SafeHandle(pub HANDLE);

unsafe impl Send for SafeHandle {}
unsafe impl Sync for SafeHandle {}

#[derive(Debug, Clone)]
pub struct Request {
    pub hwnd: HWND,
    pub diagnostic_root: PathBuf,
    pub stop_key: i32,
    pub hotkey_enabled: bool,
}

unsafe impl Send for Request {}

impl Default for Request {
    fn default() -> Self {
        Self {
            hwnd: HWND::default(),
            diagnostic_root: PathBuf::new(),
            stop_key: 10,
            hotkey_enabled: false,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Resources {
    pub target: Target,
    pub frame_timeout: f64,
}

#[derive(Default)]
pub struct Session {
    pub menu: MenuState,
    pub pages: PagesState,
    pub resources: Resources,
    pub progress: Progress,
    pub results: Categories,
    pub summaries: Vec<CategorySummary>,
}

#[derive(Default)]
pub struct ScanChannel {
    pub latest: Progress,
    pub pending: Option<(Outcome, Option<SavedWindow>)>,
    pub notification_pending: bool,
}

pub struct ScanControl {
    pub stop: AtomicBool,
    pub frame_ready: Mutex<Option<SafeHandle>>,
    pub channel: Mutex<ScanChannel>,
    pub notify_hwnd: AtomicIsize,
    pub stop_key: AtomicI32,
    pub hotkey_enabled: AtomicBool,
}

impl Default for ScanControl {
    fn default() -> Self {
        Self {
            stop: AtomicBool::new(false),
            frame_ready: Mutex::new(None),
            channel: Mutex::new(ScanChannel::default()),
            notify_hwnd: AtomicIsize::new(0),
            stop_key: AtomicI32::new(10),
            hotkey_enabled: AtomicBool::new(false),
        }
    }
}

/// Worker-thread-exclusive execution context.
pub struct WorkerContext {
    pub control: Arc<ScanControl>,
    pub request: Request,
    pub original_window: Option<SavedWindow>,
    pub capture: CaptureState,
    pub session: Session,
}

/// UI-thread scan state owned by `AppState`.
pub struct State {
    pub phase: Phase,
    pub progress: Progress,
    pub diagnostic: PathBuf,
    pub message: Error,
    pub started: Option<Instant>,
    pub worker: Option<JoinHandle<()>>,
    pub hotkey_available: bool,
    pub hotkey_registered: bool,
    pub request: Request,
    pub control: Arc<ScanControl>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            phase: Phase::Ready,
            progress: Progress::default(),
            diagnostic: PathBuf::new(),
            message: Error::default(),
            started: None,
            worker: None,
            hotkey_available: true,
            hotkey_registered: false,
            request: Request::default(),
            control: Arc::new(ScanControl::default()),
        }
    }
}
