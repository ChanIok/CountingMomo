use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::Ordering;
use std::thread;
use std::time::Instant;

use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};

use crate::core::{AppState, Error, arg, error, error_with, with_detail};
use crate::features::scan::capture::{self, CaptureState};
use crate::features::scan::control;
use crate::features::scan::diagnostics;
use crate::features::scan::pages;
use crate::features::scan::progress::post_scan_update;
use crate::features::scan::runtime::{self, ScanInterrupt};
use crate::features::scan::state::{Request, Session, WorkerContext};
use crate::features::scan::types::{Outcome, Phase, Progress};
use crate::features::window;

pub fn execute(ctx: &mut WorkerContext) -> Outcome {
    let mut outcome = Outcome {
        status: Phase::Failed,
        ..Default::default()
    };

    let mut pre_failure: Option<Error> = None;
    if ctx.original_window.is_some()
        && let Err(restored_err) = window::restore(&mut ctx.original_window)
    {
        let mut err = error("error.window.restore_failed");
        err.related.push(restored_err);
        pre_failure = Some(err);
    }

    let mut completed = false;
    if let Some(err) = pre_failure {
        outcome.status = Phase::Failed;
        outcome.message = err;
    } else {
        let run = (|| -> Result<(), ScanInterrupt> {
            runtime::prepare_window(ctx)?;
            runtime::start_capture(ctx)?;
            runtime::enter_menu(ctx)?;
            let catalog = runtime::catalog(ctx);
            for group in &catalog.groups {
                runtime::expand(ctx, group)?;
                for icon in &group.categories {
                    runtime::select(ctx, group, icon)?;
                    let values = pages::read_all_pages(ctx)?;
                    runtime::accept(ctx, icon.definition.id, values);
                }
            }
            runtime::publish(ctx);
            Ok(())
        })();

        match run {
            Ok(()) => completed = true,
            Err(ScanInterrupt::Stop(err)) => {
                outcome.status = Phase::Stopped;
                outcome.message = err;
            }
            Err(ScanInterrupt::Abort(err)) => {
                outcome.status = Phase::Failed;
                outcome.message = err;
            }
        }
    }

    let mut add_cleanup_error = |err: Error| {
        if outcome.warning.is_empty() {
            outcome.warning = err;
        } else {
            outcome.warning.related.push(err);
        }
    };

    if let Err(stop_err) = capture::stop(&mut ctx.capture, &ctx.control) {
        add_cleanup_error(stop_err);
    }

    if let Err(restore_err) = window::restore(&mut ctx.original_window) {
        let mut warning = error("error.window.restore_failed");
        warning.related.push(restore_err);
        if !outcome.warning.is_empty() {
            warning.related.push(std::mem::take(&mut outcome.warning));
        }
        outcome.warning = warning;
    }

    if completed {
        outcome.status = Phase::Completed;
        outcome.categories = std::mem::take(&mut ctx.session.results);
        outcome.summaries = std::mem::take(&mut ctx.session.summaries);
    }

    outcome
}

fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        String::new()
    }
}

pub fn start(state: &AppState, request: Request) -> Result<(), Error> {
    let original_window = state.window.borrow_mut().original.take();
    let main_hwnd = state.main_window.borrow().hwnd;

    let mut scan = state.scan.borrow_mut();
    if scan.worker.is_some() {
        state.window.borrow_mut().original = original_window;
        return Err(error("error.scan.worker_not_joined"));
    }

    let ctrl = scan.control.clone();
    ctrl.stop.store(false, Ordering::Release);
    ctrl.notify_hwnd
        .store(main_hwnd.0 as isize, Ordering::Release);
    ctrl.stop_key.store(request.stop_key, Ordering::Relaxed);
    ctrl.hotkey_enabled
        .store(request.hotkey_enabled, Ordering::Relaxed);
    {
        let mut channel = ctrl.channel.lock().unwrap();
        channel.latest = Progress::default();
        channel.pending = None;
        channel.notification_pending = false;
    }
    scan.request = request.clone();

    let worker = thread::Builder::new()
        .name("scan-worker".to_string())
        .spawn(move || {
            let started = Instant::now();
            let mut ctx = WorkerContext {
                control: ctrl.clone(),
                request,
                original_window,
                capture: CaptureState::default(),
                session: Session::default(),
            };

            let apartment = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
            let mut outcome = if let Err(ref err) = apartment {
                Outcome {
                    status: Phase::Failed,
                    message: error_with(
                        "error.scan.com_initialize",
                        vec![arg(format!("{:08X}", err.code().0 as u32))],
                    ),
                    ..Default::default()
                }
            } else {
                match catch_unwind(AssertUnwindSafe(|| execute(&mut ctx))) {
                    Ok(out) => out,
                    Err(payload) => {
                        let detail = panic_message(payload);
                        let msg = if detail.is_empty() {
                            error("error.scan.exception")
                        } else {
                            with_detail(error("error.scan.exception"), detail)
                        };
                        let _ = capture::stop(&mut ctx.capture, &ctx.control);
                        let _ = window::restore(&mut ctx.original_window);
                        Outcome {
                            status: Phase::Failed,
                            message: msg,
                            ..Default::default()
                        }
                    }
                }
            };

            outcome.elapsed_seconds = started.elapsed().as_secs_f64();

            if let Err(diag_err) = diagnostics::save(&ctx, &mut outcome) {
                let mut warning = error("error.diagnostics.save_failed");
                warning.related.push(diag_err);
                if outcome.warning.is_empty() {
                    outcome.warning = warning;
                } else {
                    outcome.warning.related.push(warning);
                }
            }

            runtime::release_run(&mut ctx);
            if apartment.is_ok() {
                unsafe { RoUninitialize() };
            }

            let notify = {
                let mut channel = ctrl.channel.lock().unwrap();
                channel.pending = Some((outcome, ctx.original_window));
                if !channel.notification_pending {
                    channel.notification_pending = true;
                    true
                } else {
                    false
                }
            };
            if notify {
                post_scan_update(&ctrl);
            }
        });

    match worker {
        Ok(handle) => {
            scan.worker = Some(handle);
            Ok(())
        }
        Err(err) => {
            state.window.borrow_mut().original = original_window;
            Err(with_detail(
                error("error.scan.start_worker"),
                err.to_string(),
            ))
        }
    }
}

pub fn consume(state: &AppState) -> Option<Outcome> {
    let (result, worker_to_join, restored_original) = {
        let mut scan = state.scan.borrow_mut();
        let (latest, pending) = {
            let mut channel = scan.control.channel.lock().unwrap();
            channel.notification_pending = false;
            (channel.latest.clone(), channel.pending.take())
        };
        scan.progress = latest;
        match pending {
            Some((outcome, original)) => (Some(outcome), scan.worker.take(), Some(original)),
            None => (None, None, None),
        }
    };

    if let Some(handle) = worker_to_join {
        let _ = handle.join();
    }
    if let Some(original) = restored_original {
        state.window.borrow_mut().original = original;
    }
    result
}

pub fn shutdown(state: &AppState) {
    control::request_stop_state(state);
    let worker = state.scan.borrow_mut().worker.take();
    if let Some(handle) = worker {
        let _ = handle.join();
    }
    let pending_original = {
        let scan = state.scan.borrow();
        let mut channel = scan.control.channel.lock().unwrap();
        channel.pending.take().map(|(_, original)| original)
    };
    if let Some(original) = pending_original {
        state.window.borrow_mut().original = original;
    }
}
