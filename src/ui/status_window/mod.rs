mod layout;
pub mod painter;

use std::ffi::c_void;
use std::mem::size_of;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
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
use crate::features::result::ExportData;
use crate::features::scan::{Outcome, Phase, ScanMode, Stage};
use crate::features::{result, scan};
use crate::ui::backdrop;
use crate::ui::button::{self, Action};
use crate::ui::composition;
use crate::ui::main_window;
use crate::ui::theme;
use crate::utils::string::to_wide;

const CLASS_NAME: PCWSTR = w!("CountingMomoStatusWindow");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CategoryProgress {
    completed: i32,
    total: i32,
}

impl CategoryProgress {
    fn new(completed: i32, total: i32) -> Option<Self> {
        if total <= 0 {
            return None;
        }
        Some(Self {
            completed: completed.clamp(0, total),
            total,
        })
    }

    fn fraction(self) -> f32 {
        self.completed as f32 / self.total as f32
    }
}

fn progress_text(state: &AppState, progress: CategoryProgress) -> String {
    i18n::tr_with(
        state,
        "scan.overlay_progress",
        vec![arg(progress.completed), arg(progress.total)],
    )
}

#[derive(Default, PartialEq, Eq)]
struct View {
    phase: Phase,
    title: String,
    detail: String,
    hint: String,
    progress: Option<CategoryProgress>,
    warning: bool,
    copied: bool,
}

impl View {
    fn active(&self) -> bool {
        matches!(self.phase, Phase::Running | Phase::Stopping)
    }
}

pub struct State {
    pub hwnd: HWND,
    pub dpi: u32,
    pub visible: bool,
    pub graphics_failed: bool,
    pub redraw: bool,
    pub repaint_buttons: bool,
    pub mode: ScanMode,
    pub last_status: Phase,
    view: View,
    layout: layout::Layout,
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
            visible: false,
            graphics_failed: false,
            redraw: true,
            repaint_buttons: true,
            mode: ScanMode::Compendium,
            last_status: Phase::Ready,
            view: View::default(),
            layout: layout::Layout::default(),
            composition: composition::Host::default(),
            indicator: composition::Layer::default(),
            buttons: button::State::default(),
            expires: None,
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        if !self.hwnd.0.is_null() {
            // Detach GWLP_USERDATA before DestroyWindow so synchronous WM_DESTROY / WM_NCDESTROY
            // cannot re-enter &AppState while AppState is being dropped.
            unsafe { SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0) };
            self.visible = false;
            self.buttons = button::State::default();
            if unsafe { GetCapture() } == self.hwnd {
                let _ = unsafe { ReleaseCapture() };
            }
            self.indicator = composition::Layer::default();
            self.composition = composition::Host::default();
            let _ = unsafe { DestroyWindow(self.hwnd) };
            self.hwnd = HWND::default();
        }
    }
}

fn position(anchor: HWND, dpi: u32, height: i32) -> Option<RECT> {
    let mut monitor = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let hmon = unsafe { MonitorFromWindow(anchor, MONITOR_DEFAULTTONEAREST) };
    if !unsafe { GetMonitorInfoW(hmon, &mut monitor) }.as_bool() {
        return None;
    }
    let width = unsafe { MulDiv(layout::CARD_WIDTH as i32, dpi as i32, 96) };
    let height = unsafe { MulDiv(height, dpi as i32, 96) };
    let margin = unsafe { MulDiv(16, dpi as i32, 96) };
    let right = monitor.rcWork.right - margin;
    let bottom = monitor.rcWork.bottom - margin;
    Some(RECT {
        left: right - width,
        top: bottom - height,
        right,
        bottom,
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
    if message == WM_NCCREATE
        && let Some(create) = unsafe { (lparam.0 as *const CREATESTRUCTW).as_ref() }
    {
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
            backdrop::apply(hwnd, &colors, true);
            state.status_window.borrow_mut().dpi = dpi;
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
            let painted = {
                let _paint = composition::begin_paint(hwnd);
                let should_paint = {
                    let sw = state.status_window.borrow();
                    !sw.graphics_failed && (sw.redraw || sw.repaint_buttons)
                };
                if should_paint {
                    paint_with_recovery(state)
                } else {
                    Ok(())
                }
            };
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
                        error("error.unexpected")
                    } else {
                        with_detail(error("error.unexpected"), detail)
                    };
                    mw.notice_until = Some(Instant::now() + Duration::from_secs(10));
                }
            }
            LRESULT(0)
        }
    }
}

pub fn create(state: &AppState) -> Result<(), Error> {
    let instance = unsafe { GetModuleHandleW(None) }
        .map_err(|_| with_detail(error("error.unexpected"), "GetModuleHandleW(status)"))?;

    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(window_proc),
        hInstance: instance.into(),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(),
        lpszClassName: CLASS_NAME,
        ..Default::default()
    };
    if unsafe { RegisterClassExW(&wc) } == 0 {
        return Err(with_detail(
            error("error.unexpected"),
            "RegisterClassExW(status)",
        ));
    }

    let title = to_wide(&i18n::tr(state, "app.status_title"));
    let initial_height = layout::measure(state, &View::default()).height.ceil() as i32;
    unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            CLASS_NAME,
            PCWSTR(title.as_ptr()),
            WS_POPUP,
            0,
            0,
            layout::CARD_WIDTH as i32,
            initial_height,
            None,
            None,
            Some(instance.into()),
            Some(state as *const AppState as *const c_void),
        )
    }
    .map_err(|_| with_detail(error("error.unexpected"), "CreateWindowExW(status)"))?;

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

fn failure_reason(state: &AppState, err: &Error) -> String {
    let short_key = match err.message.key.as_str() {
        "error.catalog.exe_too_old" | "error.catalog.exe_too_old_version" => {
            "scan.overlay_error.exe_too_old"
        }
        "error.catalog.unavailable" => "scan.overlay_error.catalog_unavailable",
        "error.game.not_running" => "scan.overlay_error.game_not_running",
        "error.network.update_failed" => "scan.overlay_error.network_update_failed",
        "error.page.compendium_clothing_tab" => "scan.overlay_error.compendium_clothing_tab",
        "error.page.frame_timeout" => "scan.overlay_error.frame_timeout",
        "error.page.not_found" => "scan.overlay_error.page_not_found",
        "error.scan.interrupted" => "scan.overlay_error.interrupted",
        "error.storage.write_failed" => "scan.overlay_error.storage_write_failed",
        "error.unexpected" => "scan.overlay_error.unexpected",
        "error.window.control_failed" => "scan.overlay_error.window_control_failed",
        "error.window.obscured" => "scan.overlay_error.window_obscured",
        "error.window.restore_failed" => "scan.overlay_error.window_restore_failed",
        _ => return i18n::tr_user_error(state, err),
    };
    i18n::tr_with(state, short_key, err.message.args.clone())
}

fn completion_detail(state: &AppState, outcome: &Outcome) -> String {
    let warning = &outcome.warning;
    if !warning.is_empty() {
        return if warning
            .message
            .key
            .starts_with("error.scan.sanity_warning_")
        {
            i18n::tr(state, "scan.warning_overlay")
        } else {
            failure_reason(state, warning)
        };
    }

    match &outcome.export {
        ExportData::Compendium(_) => {
            let (owned, total) = outcome
                .summaries
                .iter()
                .fold((0, 0), |(owned, total), row| {
                    (owned + row.owned, total + row.count)
                });
            i18n::tr_with(
                state,
                "scan.overlay_result.compendium",
                vec![arg(owned), arg(total)],
            )
        }
        ExportData::Sketches(sketches) => i18n::tr_with(
            state,
            "scan.overlay_result.sketches",
            vec![arg(sketches.len())],
        ),
        ExportData::Levels(clothes) => i18n::tr_with(
            state,
            "scan.overlay_result.rejuvenate",
            vec![arg(clothes.len())],
        ),
        ExportData::Courses(courses) => i18n::tr_with(
            state,
            "scan.overlay_result.courses",
            vec![arg(courses.len())],
        ),
        ExportData::Readables(readables) => i18n::tr_with(
            state,
            "scan.overlay_result.readables",
            vec![arg(readables.len())],
        ),
        ExportData::Records(records) => i18n::tr_with(
            state,
            "scan.overlay_result.records",
            vec![arg(records.len())],
        ),
    }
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
    let (toast_mode, last_status) = {
        let sw = state.status_window.borrow();
        let mode = if active {
            state.scan.borrow().request.mode
        } else {
            sw.mode
        };
        (mode, sw.last_status)
    };
    if !active && last_status == Phase::Completed && state.result.borrow().get(toast_mode).is_none()
    {
        hide(state);
        return;
    }
    let (phase, progress, hotkey_registered, stop_key, session_error) = {
        let s = state.scan.borrow();
        let phase = if active { s.phase } else { last_status };
        (
            phase,
            s.progress.clone(),
            s.hotkey_registered,
            s.request.stop_key,
            s.sessions[toast_mode.index()].message.clone(),
        )
    };
    let copied = state.main_window.borrow().is_copied_for(toast_mode);

    let collecting = phase == Phase::Running
        && progress.stage == Stage::Collecting
        && !progress.category.is_empty();
    let title = match phase {
        Phase::Stopping => i18n::tr(state, "scan.stage.finishing"),
        Phase::Running if collecting => main_window::category_label(state, &progress.category),
        Phase::Running => stage_text(state, progress.stage),
        Phase::Completed => i18n::tr(state, "scan.completed"),
        Phase::Stopped => i18n::tr(state, "scan.stopped"),
        _ => i18n::tr(state, "scan.failed"),
    };

    let (detail, warning) = match phase {
        Phase::Running if collecting => (
            i18n::tr_with(
                state,
                "scan.overlay_category_count",
                vec![arg(progress.category_count)],
            ),
            false,
        ),
        Phase::Completed => state
            .result
            .borrow()
            .get(toast_mode)
            .map(|outcome| {
                (
                    completion_detail(state, outcome),
                    !outcome.warning.is_empty(),
                )
            })
            .unwrap_or_default(),
        Phase::Stopped => (i18n::tr(state, "scan.stopped_detail"), false),
        Phase::Failed => (failure_reason(state, &session_error), false),
        _ => (String::new(), false),
    };

    let hint = if phase != Phase::Running {
        String::new()
    } else if hotkey_registered {
        i18n::tr_with(
            state,
            "scan.overlay_stop",
            vec![arg(format!("F{stop_key}"))],
        )
    } else {
        i18n::tr(state, "scan.overlay_switch_stop")
    };

    let view = View {
        phase,
        title,
        detail,
        hint,
        progress: if phase == Phase::Running {
            CategoryProgress::new(progress.completed_categories, progress.planned_categories)
        } else {
            None
        },
        warning,
        copied,
    };
    let next_layout = layout::measure(state, &view);
    let height = next_layout.height.ceil() as i32;
    let Some(rect) = position(anchor, dpi, height) else {
        hide(state);
        return;
    };

    {
        let mut sw = state.status_window.borrow_mut();
        if sw.view != view || sw.layout != next_layout {
            sw.view = view;
            sw.layout = next_layout;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{error_with, text_key};
    use crate::features::scan::types::CategorySummary;

    #[test]
    fn progress_requires_known_total_and_starts_at_zero() {
        assert_eq!(CategoryProgress::new(0, 0), None);
        assert_eq!(CategoryProgress::new(0, 28).unwrap().fraction(), 0.0);
        assert_eq!(CategoryProgress::new(8, 28).unwrap().fraction(), 8.0 / 28.0);
        assert_eq!(CategoryProgress::new(30, 28).unwrap().fraction(), 1.0);
    }

    #[test]
    fn completion_describes_the_result_and_gives_warnings_priority() {
        let state = AppState::default();
        i18n::set_language(&state, i18n::Language::ZhCn);
        let mut outcome = Outcome {
            status: Phase::Completed,
            summaries: vec![
                CategorySummary {
                    count: 4,
                    owned: 2,
                    ..Default::default()
                },
                CategorySummary {
                    count: 3,
                    owned: 1,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert_eq!(completion_detail(&state, &outcome), "已拥有 3 / 7 项");

        outcome.export = ExportData::Sketches(vec![10, 20]);
        assert_eq!(completion_detail(&state, &outcome), "识别到 2 张设计图");

        outcome.export = ExportData::Levels([("10".into(), 0), ("20".into(), 11)].into());
        assert_eq!(
            completion_detail(&state, &outcome),
            "已记录 2 件服装的焕新等级"
        );

        outcome.export = ExportData::Courses([("101".into(), 2), ("102".into(), 1)].into());
        assert_eq!(completion_detail(&state, &outcome), "已记录 2 项搭配师课题");

        outcome.export = ExportData::Readables(vec!["a".into(), "b".into(), "c".into()]);
        assert_eq!(completion_detail(&state, &outcome), "识别到 3 份阅读物");

        outcome.export = ExportData::Records(vec![1, 2, 3, 4]);
        assert_eq!(completion_detail(&state, &outcome), "识别到 4 张唱片");

        outcome.warning = error("error.scan.sanity_warning_generic");
        assert_eq!(
            completion_detail(&state, &outcome),
            "有未确认项，结果可能不完整"
        );
        outcome.warning = error("error.window.restore_failed");
        assert_eq!(completion_detail(&state, &outcome), "未能恢复游戏窗口");
    }

    #[test]
    fn compendium_entry_errors_use_short_reasons_in_the_overlay() {
        let state = AppState::default();
        i18n::set_language(&state, i18n::Language::ZhCn);
        let err = error_with(
            "error.page.not_found",
            vec![text_key("scan.page.compendium_search")],
        );

        assert_eq!(failure_reason(&state, &err), "未识别到「检索」页面");
        assert_eq!(
            i18n::tr_user_error(&state, &err),
            "未识别到「检索」页面，请在游戏中打开该页面后重试。"
        );
        assert_eq!(
            failure_reason(&state, &error("error.page.compendium_clothing_tab")),
            "请切到「服装图鉴」"
        );
        assert_eq!(
            failure_reason(&state, &error("error.page.frame_timeout")),
            "等待游戏画面超时"
        );
    }

    #[test]
    fn dropping_state_detaches_and_destroys_live_window() {
        use crate::utils::apartment::Apartment;
        use windows::Win32::UI::WindowsAndMessaging::IsWindow;

        let _apartment = Apartment::init_sta().expect("WinRT STA init");
        let state = Box::new(AppState::default());
        create(&state).expect("status window create");
        let hwnd = state.status_window.borrow().hwnd;
        assert!(unsafe { IsWindow(Some(hwnd)) }.as_bool());

        // Drop AppState directly without calling destroy(&state); State::drop must detach
        // GWLP_USERDATA before DestroyWindow so no UAF or RefCell reentrancy occurs.
        drop(state);
        assert!(!unsafe { IsWindow(Some(hwnd)) }.as_bool());
    }
}
