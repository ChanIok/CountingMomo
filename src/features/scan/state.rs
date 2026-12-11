use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::{CreateEventW, SetEvent};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows::core::Owned;

use crate::core::Error;
use crate::features::scan::types::{Outcome, Phase, Progress, ScanMode};
use crate::features::window::SavedWindow;
use crate::ui::main_window;

/// Thread-safe RAII wrapper for a Win32 kernel event handle.
///
/// Shared via `Arc<EventHandle>` across the capture worker, `ScanControl`, and the WGC
/// `FrameArrived` callback so `CloseHandle` runs only after every waiter and signaler drops.
pub struct EventHandle(Owned<HANDLE>);

unsafe impl Send for EventHandle {}
unsafe impl Sync for EventHandle {}

impl EventHandle {
    pub fn create_auto_reset() -> windows::core::Result<Self> {
        let handle = unsafe { CreateEventW(None, false, false, None) }?;
        Ok(Self(unsafe { Owned::new(handle) }))
    }

    pub fn signal(&self) {
        let _ = unsafe { SetEvent(*self.0) };
    }

    pub fn raw(&self) -> HANDLE {
        *self.0
    }
}

#[derive(Debug, Clone)]
pub struct Request {
    pub mode: ScanMode,
    pub hwnd: HWND,
    pub diagnostic_root: PathBuf,
    pub debug_diagnostics: bool,
    pub stop_key: i32,
    pub hotkey_enabled: bool,
}

unsafe impl Send for Request {}

impl Default for Request {
    fn default() -> Self {
        Self {
            mode: ScanMode::Compendium,
            hwnd: HWND::default(),
            diagnostic_root: PathBuf::new(),
            debug_diagnostics: false,
            stop_key: 10,
            hotkey_enabled: false,
        }
    }
}

#[derive(Default)]
pub struct ScanChannel {
    pub latest: Progress,
    pub pending: Option<(Outcome, Option<SavedWindow>)>,
    pub notification_pending: bool,
}

pub struct ScanControl {
    pub stop: AtomicBool,
    pub frame_ready: Mutex<Option<Arc<EventHandle>>>,
    pub channel: Mutex<ScanChannel>,
    pub notify_hwnd: AtomicIsize,
    pub stop_key: AtomicI32,
    pub hotkey_enabled: AtomicBool,
}

impl ScanControl {
    pub fn post_update(&self) {
        let raw = self.notify_hwnd.load(Ordering::Acquire);
        if raw != 0 {
            let hwnd = HWND(raw as *mut c_void);
            let _ =
                unsafe { PostMessageW(Some(hwnd), main_window::SCAN_UPDATE, WPARAM(0), LPARAM(0)) };
        }
    }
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

/// Per-tab persisted scan status so switching tabs preserves each mode's phase, message, and diagnostics.
#[derive(Debug, Clone, Default)]
pub struct ModeSession {
    pub phase: Phase,
    pub diagnostic: PathBuf,
    pub message: Error,
}

/// UI-thread scan state owned by `AppState`.
pub struct State {
    pub mode: ScanMode,
    pub phase: Phase,
    pub progress: Progress,
    pub diagnostic: PathBuf,
    pub message: Error,
    pub sessions: [ModeSession; ScanMode::COUNT],
    pub started: Option<Instant>,
    pub worker: Option<JoinHandle<()>>,
    pub hotkey_available: bool,
    pub hotkey_registered: bool,
    pub request: Request,
    pub control: Arc<ScanControl>,
}

impl State {
    pub fn save_current_session(&mut self) {
        if matches!(self.phase, Phase::Running | Phase::Stopping) {
            return;
        }
        let slot = &mut self.sessions[self.mode.index()];
        slot.phase = self.phase;
        slot.diagnostic = self.diagnostic.clone();
        slot.message = self.message.clone();
    }

    pub fn switch_mode(&mut self, next: ScanMode) -> bool {
        if self.mode == next {
            return false;
        }
        self.save_current_session();
        self.mode = next;
        let slot = &self.sessions[next.index()];
        self.phase = slot.phase;
        self.diagnostic = slot.diagnostic.clone();
        self.message = slot.message.clone();
        true
    }
}

impl Default for State {
    fn default() -> Self {
        Self {
            mode: ScanMode::Compendium,
            phase: Phase::Ready,
            progress: Progress::default(),
            diagnostic: PathBuf::new(),
            message: Error::default(),
            sessions: std::array::from_fn(|_| ModeSession::default()),
            started: None,
            worker: None,
            hotkey_available: true,
            hotkey_registered: false,
            request: Request::default(),
            control: Arc::new(ScanControl::default()),
        }
    }
}
