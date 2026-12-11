use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use crate::core::{AppVersion, Error, error, with_detail};
use crate::features::catalog::{self, CatalogStatus, ScanCatalog};
use crate::features::scan::capture::{self, CaptureState, Frame};
use crate::features::scan::control;
use crate::features::scan::diagnostics::DiagnosticTrace;
use crate::features::scan::state::{Request, ScanControl};
use crate::features::scan::types::{CategorySummary, Progress, Stage};
use crate::features::window::{self, SavedWindow, Target};
use crate::utils::file;
use crate::vision::BgrImage;

pub const FRAME_TIMEOUT: f64 = 8.0;
pub const STABLE_SECONDS: f64 = 0.25;
pub const VERTICAL_WIDTH: i32 = 960;
pub const VERTICAL_HEIGHT: i32 = 3840;

pub enum ScanInterrupt {
    Stop(Error),
    Abort(Error),
}

/// Mode-agnostic worker execution context shared across all scan modes.
pub struct ScanContext {
    pub control: Arc<ScanControl>,
    pub request: Request,
    pub original_window: Option<SavedWindow>,
    pub target: Target,
    pub capture: CaptureState,
    pub progress: Progress,
    pub summaries: Vec<CategorySummary>,
    pub last_frame: Option<BgrImage>,
    pub navigation_stage: String,
    pub trace: DiagnosticTrace,
}

impl ScanContext {
    pub fn new(
        control: Arc<ScanControl>,
        request: Request,
        original_window: Option<SavedWindow>,
    ) -> Self {
        let debug_diagnostics = request.debug_diagnostics;
        Self {
            control,
            request,
            original_window,
            target: Target::default(),
            capture: CaptureState::default(),
            progress: Progress::default(),
            summaries: Vec::new(),
            last_frame: None,
            navigation_stage: String::new(),
            trace: DiagnosticTrace::new(debug_diagnostics),
        }
    }

    pub fn fail(&self, err: Error) -> ScanInterrupt {
        if control::stop_requested(&self.control) {
            ScanInterrupt::Stop(err)
        } else {
            ScanInterrupt::Abort(err)
        }
    }

    pub fn must<T>(&self, result: Result<T, Error>) -> Result<T, ScanInterrupt> {
        result.map_err(|err| self.fail(err))
    }

    pub fn publish_progress(&self) {
        let notify = {
            let mut channel = self.control.channel.lock().unwrap();
            channel.latest = self.progress.clone();
            if !channel.notification_pending {
                channel.notification_pending = true;
                true
            } else {
                false
            }
        };
        if notify {
            self.control.post_update();
        }
    }

    pub fn set_stage(&mut self, stage: Stage) {
        self.progress.stage = stage;
        self.publish_progress();
    }

    pub fn set_navigation_stage(&mut self, stage: impl Into<String>) {
        self.navigation_stage = stage.into();
        self.trace.log(format!("nav: {}", self.navigation_stage));
    }

    pub fn finish_progress(&mut self) {
        self.progress.category.clear();
        self.progress.stage = Stage::Completed;
        self.publish_progress();
    }

    pub fn check_window(&self) -> Result<(), Error> {
        window::check(&*self.control, &self.target, true)
    }

    /// Load or automatically download `data/catalog.bin`, failing fast when a newer executable is required.
    pub fn load_catalog(&mut self) -> Result<ScanCatalog, ScanInterrupt> {
        let current_exe = AppVersion::current();
        if let Ok(data_dir) = file::data_directory()
            && let Some(req) = catalog::update::pending_exe_update(&data_dir, current_exe)
        {
            return Err(self.fail(catalog::exe_too_old_error(&req, current_exe)));
        }

        let loaded = match catalog::load() {
            Ok(cat) => cat,
            Err(load_err) => match catalog::inspect_metadata() {
                CatalogStatus::Missing
                | CatalogStatus::Invalid
                | CatalogStatus::CatalogTooOld { .. } => {
                    self.set_stage(Stage::DownloadingCatalog);
                    self.must(catalog::update::ensure_catalog_for_scan(&self.control.stop))?
                }
                CatalogStatus::Ready(_) | CatalogStatus::ExeTooOld(_) => {
                    return Err(self.fail(load_err));
                }
            },
        };

        self.trace.log(format!(
            "catalog loaded: game={} updated={} ({})",
            loaded.meta.game_version,
            catalog::format_local_timestamp(loaded.meta.generated_at),
            loaded.meta.generated_at,
        ));
        Ok(loaded)
    }

    /// Resize the game window to borderless `(width x height)` and bring it to foreground.
    pub fn prepare_window(&mut self, width: i32, height: i32) -> Result<Target, ScanInterrupt> {
        let explicit = if self.request.hwnd.0.is_null() {
            None
        } else {
            Some(self.request.hwnd)
        };
        let found = self.must(window::find(explicit, window::GAME_EXECUTABLE))?;

        self.set_stage(Stage::AdjustingWindow);
        let prepared = window::prepare(
            &*self.control,
            &mut self.original_window,
            found,
            width,
            height,
            FRAME_TIMEOUT,
        );
        let target = self.must(prepared)?;
        self.target = target;

        self.set_stage(Stage::WaitingForeground);
        self.must(window::activate(&*self.control, &target))?;
        Ok(target)
    }

    pub fn start_capture(&mut self, settings: capture::Settings) -> Result<(), ScanInterrupt> {
        let started = capture::start(&mut self.capture, &self.control, self.target.hwnd, settings);
        self.must(started)?;
        self.set_stage(Stage::WaitingLayout);
        Ok(())
    }

    pub fn wait_stable_frame(
        &mut self,
        after_source_time: i64,
        deadline: Instant,
        require_change: bool,
    ) -> Result<Option<Frame>, Error> {
        let target = self.target;
        let ctrl = &*self.control;
        let frame = capture::wait_stable_frame(
            &mut self.capture,
            after_source_time,
            deadline,
            || window::check(ctrl, &target, true),
            require_change,
        )?;
        if let Some(ref f) = frame {
            self.last_frame = Some(f.bgr.clone());
        }
        Ok(frame)
    }

    pub fn wait_frame(
        &mut self,
        after_source_time: i64,
        timeout_secs: f64,
        require_change: bool,
    ) -> Result<Option<Frame>, Error> {
        let deadline = Instant::now() + Duration::from_secs_f64(timeout_secs);
        self.wait_stable_frame(after_source_time, deadline, require_change)
    }

    pub fn settled_frame_after(
        &mut self,
        after_source_time: i64,
        timeout_secs: f64,
        require_change: bool,
        retry_without_change: bool,
        timeout_detail: &str,
    ) -> Result<Frame, Error> {
        if let Some(frame) = self.wait_frame(after_source_time, timeout_secs, require_change)? {
            return Ok(frame);
        }
        if require_change
            && retry_without_change
            && let Some(frame) = self.wait_frame(capture::source_time(), 0.8, false)?
        {
            return Ok(frame);
        }
        let target = self.target;
        let ctrl = &*self.control;
        let deadline = Instant::now() + Duration::from_secs(2);
        if let Some(frame) = capture::read_reference(&self.capture, deadline, &|| {
            window::check(ctrl, &target, true)
        })? {
            self.last_frame = Some(frame.bgr.clone());
            return Ok(frame);
        }
        Err(with_detail(error("error.scan.interrupted"), timeout_detail))
    }

    pub fn capture_fresh_frame(&mut self, delay_ms: u64) -> Result<Option<Frame>, Error> {
        if delay_ms > 0 {
            thread::sleep(Duration::from_millis(delay_ms));
        }
        self.wait_frame(capture::source_time(), 1.2, false)
    }
}
