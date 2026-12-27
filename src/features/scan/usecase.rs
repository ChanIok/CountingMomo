use std::time::{Duration, Instant};

use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{SW_MINIMIZE, SW_SHOWNORMAL, ShowWindow};
use windows::core::{PCWSTR, w};

use crate::core::{AppState, AppVersion, Error, error};
use crate::features::catalog::{self, CatalogStatus};
use crate::features::scan::control;
use crate::features::scan::job;
use crate::features::scan::state::Request;
use crate::features::scan::types::{Phase, Progress, ScanMode};
use crate::features::{app_update, window};
use crate::ui::{button, composition, main_window, status_window};
use crate::utils::file;
use crate::utils::string::to_wide_os;

pub fn running(state: &AppState) -> bool {
    matches!(state.scan.borrow().phase, Phase::Running | Phase::Stopping)
}

pub fn start(state: &AppState) {
    if running(state) || app_update::is_updating(state) || state.main_window.borrow().closing {
        return;
    }

    state.scan.borrow_mut().diagnostic.clear();
    let mode = state.scan.borrow().mode;
    if mode != ScanMode::Compendium {
        let current_exe = AppVersion::current();
        let known_req = state
            .catalog_update
            .borrow()
            .pending_exe_update
            .clone()
            .or_else(|| match &state.main_window.borrow().catalog_status {
                CatalogStatus::ExeTooOld(req) => Some(req.clone()),
                _ => None,
            })
            .or_else(|| {
                file::data_directory()
                    .ok()
                    .and_then(|dir| catalog::update::pending_exe_update(&dir, current_exe))
            });
        if let Some(req) = known_req {
            {
                let mut scan = state.scan.borrow_mut();
                scan.phase = Phase::Failed;
                scan.message = catalog::exe_too_old_error(&req, current_exe);
                scan.save_current_session();
            }
            main_window::refresh(state);
            if state.app_update.borrow().available.is_none() {
                app_update::start_auto(state);
            }
            return;
        }
    }

    let root = match file::executable_directory() {
        Ok(dir) => dir,
        Err(err) => {
            {
                let mut scan = state.scan.borrow_mut();
                scan.phase = Phase::Failed;
                scan.message = err;
            }
            main_window::refresh(state);
            return;
        }
    };

    let game = match window::find(None, window::GAME_EXECUTABLE) {
        Ok(hwnd) => hwnd,
        Err(err) => {
            {
                let mut scan = state.scan.borrow_mut();
                scan.phase = Phase::Failed;
                scan.message = err;
            }
            main_window::refresh(state);
            return;
        }
    };
    state.window.borrow_mut().game = Some(game);

    control::register_hotkey(state);

    let request = Request {
        mode,
        hwnd: game,
        diagnostic_root: root.join("data/diagnostics"),
        debug_diagnostics: state.settings.borrow().values.debug_diagnostics,
        stop_key: state.settings.borrow().values.stop_key,
        hotkey_enabled: state.scan.borrow().hotkey_registered,
    };

    {
        let mut scan = state.scan.borrow_mut();
        scan.phase = Phase::Running;
        scan.progress = Progress::default();
        scan.message = Error::default();
        scan.started = Some(Instant::now());
    }
    {
        let mut mw = state.main_window.borrow_mut();
        mw.notice = Error::default();
        mw.copied = main_window::CopiedTarget::None;
        mw.page = main_window::Page::Main;
        mw.scroll_y = 0.0;
        mw.wheel_delta = 0;
    }
    {
        let mut sw = state.status_window.borrow_mut();
        if sw.graphics_failed {
            sw.buttons = button::State::default();
            sw.indicator = composition::Layer::default();
            sw.composition = composition::Host::default();
            sw.redraw = true;
            sw.repaint_buttons = true;
        }
        sw.graphics_failed = false;
    }

    if let Err(err) = job::start(state, request) {
        control::release_hotkey(state);
        let mut scan = state.scan.borrow_mut();
        scan.phase = Phase::Failed;
        scan.message = err;
        scan.save_current_session();
    } else {
        let hwnd = state.main_window.borrow().hwnd;
        let _ = unsafe { ShowWindow(hwnd, SW_MINIMIZE) };
    }
    main_window::refresh(state);
}

pub fn stop(state: &AppState) {
    if !running(state) {
        return;
    }
    control::request_stop_state(state);
    state.scan.borrow_mut().phase = Phase::Stopping;
    main_window::refresh(state);
    status_window::refresh(state, false);
}

pub fn consume_updates(state: &AppState) {
    let result = job::consume(state);
    if let Some(outcome) = result {
        control::release_hotkey(state);
        let outcome_mode = outcome.mode;
        let outcome_status = outcome.status;
        let has_prev = state.result.borrow().get(outcome_mode).is_some();
        let next_phase = match outcome_status {
            Phase::Completed => Phase::Completed,
            Phase::Stopped => {
                if has_prev {
                    Phase::Completed
                } else {
                    Phase::Ready
                }
            }
            _ => Phase::Failed,
        };
        {
            let mut scan = state.scan.borrow_mut();
            let (slot_diagnostic, slot_message) = {
                let slot = &mut scan.sessions[outcome_mode.index()];
                slot.phase = next_phase;
                if outcome_status != Phase::Stopped || !outcome.diagnostic.as_os_str().is_empty() {
                    slot.diagnostic = outcome.diagnostic.clone();
                }
                slot.message = if outcome_status == Phase::Failed {
                    outcome.message.clone()
                } else {
                    Error::default()
                };
                (slot.diagnostic.clone(), slot.message.clone())
            };
            if scan.mode == outcome_mode {
                scan.phase = next_phase;
                scan.diagnostic = slot_diagnostic;
                scan.message = slot_message;
            }
        }
        if outcome_status == Phase::Stopped {
            let mut mw = state.main_window.borrow_mut();
            mw.notice = error("scan.stopped");
            mw.notice_until = Some(Instant::now() + Duration::from_secs(4));
        } else if !outcome.warning.is_empty() && outcome_status != Phase::Completed {
            let mut mw = state.main_window.borrow_mut();
            mw.notice = outcome.warning.clone();
            mw.notice_until = Some(Instant::now() + Duration::from_secs(12));
        }
        if outcome_status == Phase::Completed {
            state.result.borrow_mut().set(outcome);
        }
        {
            let mut sw = state.status_window.borrow_mut();
            sw.mode = outcome_mode;
            sw.last_status = outcome_status;
        }

        if state.main_window.borrow().closing {
            main_window::close(state);
            return;
        }
        status_window::hide(state);
        if outcome_mode != ScanMode::Compendium {
            main_window::refresh_catalog_status(state);
            catalog::update::sync_pending_from_disk(state);
        }
        main_window::show(state);
        return;
    } else if running(state) {
        status_window::refresh(state, false);
    }
    main_window::refresh(state);
}

pub fn open_diagnostic(state: &AppState) {
    if running(state) {
        return;
    }
    let diagnostic = state.scan.borrow().diagnostic.clone();
    if diagnostic.as_os_str().is_empty() || !diagnostic.is_dir() {
        main_window::notify(state, error("error.open_failed"));
        return;
    }
    let hwnd = state.main_window.borrow().hwnd;
    let wide = to_wide_os(diagnostic.as_os_str());
    let res = unsafe {
        ShellExecuteW(
            Some(hwnd),
            w!("open"),
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (res.0 as isize) <= 32 {
        main_window::notify(state, error("error.open_failed"));
    }
}
