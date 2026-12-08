pub mod painter;

use std::ffi::c_void;
use std::mem::size_of;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, GetMonitorInfoW, InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromWindow, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::WindowsProgramming::MulDiv;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetCapture, ReleaseCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA,
    GetWindowLongPtrW, GetWindowRect, HWND_TOPMOST, IDC_ARROW, LoadCursorW, MA_NOACTIVATE,
    RegisterClassExW, SW_HIDE, SWP_NOACTIVATE, SWP_SHOWWINDOW, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, WM_CANCELMODE, WM_CAPTURECHANGED, WM_CREATE, WM_DESTROY, WM_DPICHANGED,
    WM_ERASEBKGND, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCCREATE,
    WM_NCDESTROY, WM_PAINT, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP,
};
use windows::core::{PCWSTR, w};

use crate::core::i18n;
use crate::core::{AppState, Error, arg, error, with_detail};
use crate::features::scan::{Phase, ScanMode, Stage};
use crate::features::{result, scan};
use crate::ui::backdrop;
use crate::ui::button::{self, Action};
use crate::ui::composition;
use crate::ui::main_window;
use crate::ui::theme;
use crate::utils::string::to_wide;

const CLASS_NAME: PCWSTR = w!("CountingMomoStatusWindow");

pub struct State {
    pub hwnd: HWND,
    pub dpi: u32,
    pub material: bool,
    pub visible: bool,
    pub graphics_failed: bool,
    pub redraw: bool,
    pub repaint_buttons: bool,
    pub active: bool,
    pub success: bool,
    pub copied: bool,
    pub failed: bool,
    pub mode: ScanMode,
    pub title: String,
    pub detail: String,
    pub hint: String,
    pub composition: composition::Host,
    pub indicator: composition::Layer,
    pub buttons: button::State,
    pub expires: Option<Instant>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            hwnd: HWND::default(),
            dpi: 96,
            material: false,
            visible: false,
            graphics_failed: false,
            redraw: true,
            repaint_buttons: true,
            active: false,
            success: false,
            copied: false,
            failed: false,
            mode: ScanMode::Compendium,
            title: String::new(),
            detail: String::new(),
            hint: String::new(),
            composition: composition::Host::default(),
            indicator: composition::Layer::default(),
            buttons: button::State::default(),
            expires: None,
        }
    }
}

fn position(anchor: HWND, dpi: u32, top_right: bool) -> Option<RECT> {
    let mut monitor = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let hmon = unsafe { MonitorFromWindow(anchor, MONITOR_DEFAULTTONEAREST) };
    if !unsafe { GetMonitorInfoW(hmon, &mut monitor) }.as_bool() {
        return None;
    }
    let width = unsafe { MulDiv(380, dpi as i32, 96) };
    let height = unsafe { MulDiv(140, dpi as i32, 96) };
    let margin = unsafe { MulDiv(16, dpi as i32, 96) };
    let top = if top_right {
        monitor.rcWork.top + margin
    } else {
        monitor.rcWork.bottom - height - margin
    };
    Some(RECT {
        left: monitor.rcWork.right - width - margin,
        top,
        right: monitor.rcWork.right - margin,
        bottom: top + height,
    })
}

fn failed(state: &AppState, err: Error) {
    state.status_window.borrow_mut().graphics_failed = true;
    hide(state);
    {
        let mut mw = state.main_window.borrow_mut();
        mw.notice = err;
        mw.notice_until = Some(Instant::now() + Duration::from_secs(10));
    }
    main_window::refresh(state);
}

fn paint_with_recovery(state: &AppState) -> Result<(), Error> {
    match painter::paint(state) {
        Ok(()) => Ok(()),
        Err(err) => {
            if composition::recover(state)? {
                painter::paint(state)
            } else {
                Err(err)
            }
        }
    }
}

fn procedure(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let mut state_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const AppState;
    if message == WM_NCCREATE {
        let create = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
        state_ptr = create.lpCreateParams as *const AppState;
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize) };
        if !state_ptr.is_null() {
            let state = unsafe { &*state_ptr };
            state.status_window.borrow_mut().hwnd = hwnd;
        }
    }
    if state_ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
    }
    let state = unsafe { &*state_ptr };

    match message {
        WM_CREATE => {
            let dpi = unsafe { GetDpiForWindow(hwnd) };
            let colors = theme::resolve(state);
            let material = backdrop::apply(hwnd, &colors, true);
            let mut sw = state.status_window.borrow_mut();
            sw.dpi = dpi;
            sw.material = material;
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE | WM_MOUSELEAVE | WM_LBUTTONDOWN | WM_LBUTTONUP => {
            if state.main_window.borrow().closing {
                return LRESULT(0);
            }
            let needs_paint = {
                let sw = state.status_window.borrow();
                sw.redraw || sw.repaint_buttons
            };
            if needs_paint && let Err(err) = paint_with_recovery(state) {
                failed(state, err);
                return LRESULT(0);
            }

            let (prev_hovered, prev_pressed, res, new_hovered, new_pressed) = {
                let mut sw = state.status_window.borrow_mut();
                let dpi = sw.dpi;
                let ph = sw.buttons.hovered;
                let pp = sw.buttons.pressed;
                let res = button::pointer(state, &mut sw.buttons, hwnd, message, lparam, dpi);
                let nh = sw.buttons.hovered;
                let np = sw.buttons.pressed;
                (ph, pp, res, nh, np)
            };

            let pointer_result = match res {
                Ok(r) => r,
                Err(err) => {
                    failed(state, err);
                    return LRESULT(0);
                }
            };

            let capture_ok = button::apply_capture_op(hwnd, pointer_result.capture);
            if !capture_ok {
                let reverted = {
                    let mut sw = state.status_window.borrow_mut();
                    sw.buttons.pressed = Action::None;
                    button::animate(state, &mut sw.buttons)
                };
                if let Err(err) = reverted {
                    failed(state, err);
                    return LRESULT(0);
                }
            }

            if (prev_hovered != new_hovered || prev_pressed != new_pressed || !capture_ok)
                && let Err(err) = composition::commit(state)
            {
                failed(state, err);
                return LRESULT(0);
            }

            if pointer_result.action == Action::Copy {
                let mode = state.status_window.borrow().mode;
                result::copy_mode(state, mode);
            } else if pointer_result.action == Action::View {
                let mode = state.status_window.borrow().mode;
                if !scan::running(state) {
                    state.scan.borrow_mut().switch_mode(mode);
                }
                main_window::show(state);
                hide(state);
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED | WM_CANCELMODE => {
            if message == WM_CAPTURECHANGED
                && state.status_window.borrow().buttons.pressed == Action::None
            {
                return LRESULT(0);
            }
            let (cancelled, has_target) = {
                let mut sw = state.status_window.borrow_mut();
                let c = button::cancel(state, &mut sw.buttons, hwnd);
                (c, sw.composition.target.is_some())
            };
            match cancelled {
                Ok(op) => {
                    button::apply_capture_op(hwnd, op);
                }
                Err(err) => {
                    failed(state, err);
                    return LRESULT(0);
                }
            }
            if has_target && let Err(err) = composition::commit(state) {
                failed(state, err);
                return LRESULT(0);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
            composition::clear_backing(hwnd, hdc);
            let should_paint = {
                let sw = state.status_window.borrow();
                !sw.graphics_failed && (sw.redraw || sw.repaint_buttons)
            };
            let painted = if should_paint {
                paint_with_recovery(state)
            } else {
                Ok(())
            };
            let _ = unsafe { EndPaint(hwnd, &ps) };
            if let Err(err) = painted {
                failed(state, err);
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_DPICHANGED => {
            let new_dpi = ((wparam.0 >> 16) & 0xFFFF) as u32;
            {
                let mut sw = state.status_window.borrow_mut();
                sw.dpi = new_dpi;
                sw.redraw = true;
                sw.repaint_buttons = true;
            }
            refresh(state, false);
            LRESULT(0)
        }
        WM_DESTROY => {
            {
                let mut sw = state.status_window.borrow_mut();
                sw.visible = false;
                sw.buttons = button::State::default();
            }
            if unsafe { GetCapture() } == hwnd {
                let _ = unsafe { ReleaseCapture() };
            }
            {
                let mut sw = state.status_window.borrow_mut();
                sw.indicator = composition::Layer::default();
                sw.composition = composition::Host::default();
            }
            LRESULT(0)
        }
        WM_NCDESTROY => {
            state.status_window.borrow_mut().hwnd = HWND::default();
            unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match catch_unwind(AssertUnwindSafe(|| {
        procedure(hwnd, message, wparam, lparam)
    })) {
        Ok(res) => res,
        Err(payload) => {
            let detail = if let Some(s) = payload.downcast_ref::<&str>() {
                (*s).to_string()
            } else if let Some(s) = payload.downcast_ref::<String>() {
                s.clone()
            } else {
                String::new()
            };
            let state_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const AppState;
            if !state_ptr.is_null() {
                let state = unsafe { &*state_ptr };
                let can_hide = if let Ok(mut sw) = state.status_window.try_borrow_mut() {
                    sw.graphics_failed = true;
                    true
                } else {
                    false
                };
                if can_hide {
                    hide(state);
                }
                if let Ok(mut mw) = state.main_window.try_borrow_mut() {
                    mw.notice = if detail.is_empty() {
                        error("error.ui.exception")
                    } else {
                        with_detail(error("error.ui.exception"), detail)
                    };
                    mw.notice_until = Some(Instant::now() + Duration::from_secs(10));
                }
            }
            LRESULT(0)
        }
    }
}

pub fn create(state: &AppState) -> Result<(), Error> {
    let instance =
        unsafe { GetModuleHandleW(None) }.map_err(|_| error("error.ui.register_status"))?;

    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(window_proc),
        hInstance: instance.into(),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(),
        lpszClassName: CLASS_NAME,
        ..Default::default()
    };
    if unsafe { RegisterClassExW(&wc) } == 0 {
        return Err(error("error.ui.register_status"));
    }

    let title = to_wide(&i18n::tr(state, "app.status_title"));
    unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            CLASS_NAME,
            PCWSTR(title.as_ptr()),
            WS_POPUP,
            0,
            0,
            380,
            140,
            None,
            None,
            Some(instance.into()),
            Some(state as *const AppState as *const c_void),
        )
    }
    .map_err(|_| error("error.ui.create_status"))?;

    Ok(())
}

pub fn destroy(state: &AppState) {
    let hwnd = state.status_window.borrow().hwnd;
    if !hwnd.0.is_null() {
        let _ = unsafe { DestroyWindow(hwnd) };
    }
}

pub fn hide(state: &AppState) {
    let (hwnd, was_visible) = {
        let mut sw = state.status_window.borrow_mut();
        sw.expires = None;
        (sw.hwnd, !sw.hwnd.0.is_null() && sw.visible)
    };

    if was_visible {
        let cancelled = {
            let mut sw = state.status_window.borrow_mut();
            button::cancel(state, &mut sw.buttons, hwnd)
        };
        match cancelled {
            Ok(op) => {
                button::apply_capture_op(hwnd, op);
            }
            Err(err) => {
                let mut mw = state.main_window.borrow_mut();
                mw.notice = err;
                mw.notice_until = Some(Instant::now() + Duration::from_secs(10));
            }
        }

        let pulse_result = {
            let mut sw = state.status_window.borrow_mut();
            if sw.indicator.node.visual.is_some() {
                Some(composition::pulse(state, &mut sw.indicator.node, false))
            } else {
                None
            }
        };
        if let Some(res) = pulse_result {
            let committed = res.and_then(|()| composition::commit(state));
            if let Err(err) = committed {
                let mut mw = state.main_window.borrow_mut();
                mw.notice = err;
                mw.notice_until = Some(Instant::now() + Duration::from_secs(10));
            }
        }

        let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
    }
    state.status_window.borrow_mut().visible = false;
}

fn stage_text(state: &AppState, stage: Stage) -> String {
    let key = match stage {
        Stage::Preparing => "scan.stage.preparing",
        Stage::DownloadingCatalog => "scan.stage.downloading_catalog",
        Stage::AdjustingWindow => "scan.stage.adjusting_window",
        Stage::WaitingForeground => "scan.stage.waiting_foreground",
        Stage::WaitingLayout => "scan.stage.waiting_layout",
        Stage::SwitchingCategory => "scan.stage.switching_category",
        Stage::Collecting => "scan.stage.collecting",
        Stage::Completed => "scan.stage.completed",
    };
    i18n::tr(state, key)
}

pub fn refresh(state: &AppState, finished: bool) {
    let (hwnd, dpi, was_visible, expires) = {
        let mut sw = state.status_window.borrow_mut();
        if sw.hwnd.0.is_null() || sw.graphics_failed {
            return;
        }
        if finished {
            sw.expires = Some(Instant::now() + Duration::from_secs(12));
        }
        (sw.hwnd, sw.dpi, sw.visible, sw.expires)
    };

    let active = scan::running(state);
    let now = Instant::now();
    if !active && !was_visible && !finished {
        return;
    }
    if state.main_window.borrow().closing || (!active && expires.is_some_and(|e| now >= e)) {
        hide(state);
        return;
    }

    let anchor = if active || !was_visible {
        state.window.borrow().game.unwrap_or_default()
    } else {
        hwnd
    };
    let top_right = active && state.scan.borrow().request.mode == ScanMode::Sketches;
    let Some(rect) = position(anchor, dpi, top_right) else {
        hide(state);
        return;
    };

    let toast_mode = if active {
        state.scan.borrow().request.mode
    } else {
        state.status_window.borrow().mode
    };
    let (phase, progress, hotkey_registered, stop_key) = {
        let s = state.scan.borrow();
        let phase = if active {
            s.phase
        } else {
            s.sessions[toast_mode.index()].phase
        };
        (
            phase,
            s.progress.clone(),
            s.hotkey_registered,
            s.request.stop_key,
        )
    };
    let success = !active && phase == Phase::Completed;
    let has_warning = success
        && state
            .result
            .borrow()
            .get(toast_mode)
            .is_some_and(|last| !last.warning.is_empty());
    let is_failed = phase == Phase::Failed || has_warning;
    let copied = state.main_window.borrow().copied_mode == Some(toast_mode);

    let mut title = if active {
        if phase == Phase::Stopping {
            i18n::tr(state, "scan.stopping_cleanup")
        } else {
            i18n::tr(state, "scan.running")
        }
    } else if has_warning {
        i18n::tr(state, "scan.completed_warning")
    } else if success {
        i18n::tr(state, "scan.completed")
    } else if phase == Phase::Stopped {
        i18n::tr(state, "scan.stopped")
    } else {
        i18n::tr(state, "scan.failed")
    };
    if active && !progress.category.is_empty() {
        title.push_str(" · ");
        title.push_str(&i18n::tr(state, &format!("category.{}", progress.category)));
    }

    let detail = if active {
        if progress.category.is_empty() {
            stage_text(state, progress.stage)
        } else {
            i18n::tr_with(
                state,
                "scan.progress",
                vec![
                    arg(progress.completed_categories),
                    arg(progress.planned_categories),
                    arg(progress.category_count),
                ],
            )
        }
    } else if has_warning {
        i18n::tr(state, "scan.warning_toast_detail")
    } else if success {
        if let Some(last) = state.result.borrow().get(toast_mode) {
            i18n::tr_with(state, "scan.results_ready", vec![arg(last.summaries.len())])
        } else {
            i18n::tr(state, "scan.open_for_details")
        }
    } else if phase == Phase::Stopped {
        i18n::tr(state, "scan.stopped_detail")
    } else {
        i18n::tr(state, "scan.open_for_details")
    };

    let hint = if hotkey_registered {
        i18n::tr_with(
            state,
            "scan.foreground_hint",
            vec![arg(format!("F{stop_key}"))],
        )
    } else {
        i18n::tr(state, "scan.keep_foreground")
    };

    {
        let mut sw = state.status_window.borrow_mut();
        if sw.title != title
            || sw.detail != detail
            || sw.active != active
            || sw.success != success
            || sw.copied != copied
            || sw.failed != is_failed
            || sw.hint != hint
        {
            sw.title = title;
            sw.detail = detail;
            sw.active = active;
            sw.success = success;
            sw.copied = copied;
            sw.failed = is_failed;
            sw.hint = hint;
            sw.redraw = true;
        }
    }

    let mut current = RECT::default();
    let _ = unsafe { GetWindowRect(hwnd, &mut current) };
    if !was_visible
        || current.left != rect.left
        || current.top != rect.top
        || current.right != rect.right
        || current.bottom != rect.bottom
    {
        let _ = unsafe {
            SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )
        };
    }

    let should_invalidate = {
        let mut sw = state.status_window.borrow_mut();
        if !was_visible {
            sw.redraw = true;
        }
        sw.visible = true;
        sw.redraw || sw.repaint_buttons
    };
    if should_invalidate {
        let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
    }
}
