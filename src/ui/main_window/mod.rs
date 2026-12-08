pub mod layout;
pub mod painter;

use std::cell::Cell;
use std::ffi::c_void;
use std::mem::size_of;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, GetMonitorInfoW, InvalidateRect, MONITOR_DEFAULTTONEAREST,
    MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint, MonitorFromWindow, PAINTSTRUCT,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::WindowsProgramming::MulDiv;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, GetKeyState, ReleaseCapture, VK_CONTROL, VK_ESCAPE, VK_F1, VK_F10, VK_F11, VK_LWIN,
    VK_MENU, VK_RETURN, VK_RWIN, VK_SHIFT, VK_SPACE, VK_TAB,
};
use windows::Win32::UI::Shell::{
    ITaskbarList3, TBPF_INDETERMINATE, TBPF_NOPROGRESS, TBPFLAG, TaskbarList,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CREATESTRUCTW, CW_USEDEFAULT, ChangeWindowMessageFilterEx,
    CreateWindowExW, DefWindowProcW, DestroyWindow, FindWindowW, GWLP_USERDATA, GetWindowLongPtrW,
    GetWindowThreadProcessId, IDC_ARROW, IsIconic, IsWindow, KillTimer, LoadCursorW, LoadIconW,
    MB_ICONERROR, MB_OK, MINMAXINFO, MSGFLT_ALLOW, MessageBoxW, PostMessageW, PostQuitMessage,
    RegisterClassExW, RegisterWindowMessageW, SIZE_MINIMIZED, SW_RESTORE, SW_SHOW, SWP_NOACTIVATE,
    SWP_NOZORDER, SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, SetWindowTextW,
    ShowWindow, WA_INACTIVE, WHEEL_DELTA, WM_ACTIVATE, WM_APP, WM_CANCELMODE, WM_CAPTURECHANGED,
    WM_CLOSE, WM_CREATE, WM_DESTROY, WM_DPICHANGED, WM_DWMCOMPOSITIONCHANGED, WM_ENTERMENULOOP,
    WM_ERASEBKGND, WM_GETMINMAXINFO, WM_HOTKEY, WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCREATE, WM_NCDESTROY,
    WM_NCLBUTTONDOWN, WM_NCRBUTTONDOWN, WM_PAINT, WM_RBUTTONDOWN, WM_SETTINGCHANGE, WM_SIZE,
    WM_SYSKEYDOWN, WM_SYSKEYUP, WM_THEMECHANGED, WM_TIMER, WNDCLASSEXW, WS_EX_LEFT,
    WS_OVERLAPPEDWINDOW,
};
use windows::core::{PCWSTR, w};

use crate::core::i18n::{self, Language};
use crate::core::{AppState, Error, arg, error, error_with, with_detail};
use crate::features::{result, scan, settings, window};
use crate::ui::backdrop;
use crate::ui::button::{self, Action};
use crate::ui::composition;
use crate::ui::main_window::layout::Layout;
use crate::ui::status_window;
use crate::ui::theme;
use crate::utils::string::to_wide;

pub const CLASS_NAME: PCWSTR = w!("CountingMomoMainWindow");
pub const SCAN_UPDATE: u32 = WM_APP + 1;
pub const THEME_UPDATE: u32 = WM_APP + 2;
pub const ACTIVATE_INSTANCE: u32 = WM_APP + 3;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Main,
    Settings,
    Details,
    Windows,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct View {
    pub page: Page,
    pub mode: scan::ScanMode,
    pub result_mode: scan::ScanMode,
    pub phase: scan::Phase,
    pub category: String,
    pub message: String,
    pub notice: String,
    pub warning: String,
    pub warning_summary: String,
    pub theme_label: String,
    pub repository_label: String,
    pub language_label: String,
    pub stop_key_label: String,
    pub stop_key_value: String,
    pub recording_stop_key: bool,
    pub debug_diagnostics: bool,
    pub hotkey_warning: String,
    pub hotkey_available: bool,
    pub focused: Action,
    pub summary_count: i32,
    pub category_count: i32,
    pub total: i32,
    pub owned: i32,
    pub elapsed: i64,
    pub completed_seconds: f64,
    pub has_success: bool,
    pub diagnostic: bool,
    pub copied: bool,
    pub target_selected: bool,
    pub target_valid: bool,
    pub target_label: String,
    pub selected_hwnd: isize,
    pub window_count: i32,
    pub window_list_revision: u64,
    pub catalog_status: scan::catalog::CatalogStatus,
}

pub struct State {
    pub notice: Error,
    pub notice_until: Option<Instant>,
    pub copied_mode: Option<scan::ScanMode>,
    pub closing: bool,
    pub hwnd: HWND,
    pub taskbar_message: u32,
    pub taskbar: Option<ITaskbarList3>,
    pub taskbar_progress: TBPFLAG,
    pub dpi: u32,
    pub width: u32,
    pub height: u32,
    pub scroll_y: f32,
    pub wheel_delta: i32,
    pub material: bool,
    pub page: Page,
    pub graphics_failed: bool,
    pub redraw: bool,
    pub repaint_buttons: bool,
    pub view: View,
    pub layout: Layout,
    pub composition: composition::Host,
    pub buttons: button::State,
    pub focused: Action,
    pub recording_stop_key: bool,
    pub stop_key_candidate: i32,
    pub window_candidates: Vec<window::WindowInfo>,
    pub window_list_revision: u64,
    pub last_auto_probe: Option<Instant>,
    pub catalog_status: scan::catalog::CatalogStatus,
}

impl Default for State {
    fn default() -> Self {
        Self {
            notice: Error::default(),
            notice_until: None,
            copied_mode: None,
            closing: false,
            hwnd: HWND::default(),
            taskbar_message: 0,
            taskbar: None,
            taskbar_progress: TBPF_NOPROGRESS,
            dpi: 96,
            width: 0,
            height: 0,
            scroll_y: 0.0,
            wheel_delta: 0,
            material: false,
            page: Page::Main,
            graphics_failed: false,
            redraw: true,
            repaint_buttons: true,
            view: View {
                hotkey_available: true,
                ..Default::default()
            },
            layout: Layout::default(),
            composition: composition::Host::default(),
            buttons: button::State::default(),
            focused: Action::None,
            recording_stop_key: false,
            stop_key_candidate: 0,
            window_candidates: Vec::new(),
            window_list_revision: 0,
            last_auto_probe: None,
            catalog_status: scan::catalog::CatalogStatus::Missing,
        }
    }
}

fn outer_rect(width: i32, height: i32, dpi: u32) -> RECT {
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: unsafe { MulDiv(width, dpi as i32, 96) },
        bottom: unsafe { MulDiv(height, dpi as i32, 96) },
    };
    let _ =
        unsafe { AdjustWindowRectExForDpi(&mut rect, WS_OVERLAPPEDWINDOW, false, WS_EX_LEFT, dpi) };
    rect
}

fn cancel_stop_key_recording(state: &AppState) {
    let changed = {
        let mut mw = state.main_window.borrow_mut();
        if !mw.recording_stop_key {
            false
        } else {
            mw.recording_stop_key = false;
            mw.stop_key_candidate = 0;
            true
        }
    };
    if changed {
        refresh(state);
    }
}

fn record_stop_key(state: &AppState, message: u32, key: WPARAM, flags: LPARAM) -> bool {
    let down = message == WM_KEYDOWN || message == WM_SYSKEYDOWN;
    let up = message == WM_KEYUP || message == WM_SYSKEYUP;
    if !down && !up {
        return false;
    }
    {
        let mw = state.main_window.borrow();
        if !mw.recording_stop_key || mw.closing {
            return false;
        }
    }

    let vk = key.0 as u16;
    let system_shortcut = (message == WM_SYSKEYDOWN || message == WM_SYSKEYUP)
        && (vk != VK_F10.0 || (flags.0 & (1isize << 29)) != 0);

    if down {
        if (flags.0 & (1isize << 30)) != 0 {
            return !system_shortcut;
        }
        if vk == VK_ESCAPE.0 || vk == VK_TAB.0 {
            cancel_stop_key_recording(state);
            return vk == VK_ESCAPE.0;
        }
    }

    let modifiers = unsafe {
        GetKeyState(VK_SHIFT.0 as i32)
            | GetKeyState(VK_CONTROL.0 as i32)
            | GetKeyState(VK_MENU.0 as i32)
            | GetKeyState(VK_LWIN.0 as i32)
            | GetKeyState(VK_RWIN.0 as i32)
    };
    let mut commit_key: Option<i32> = None;

    {
        let mut mw = state.main_window.borrow_mut();
        if down {
            let valid = (VK_F1.0..=VK_F11.0).contains(&vk)
                && (modifiers as u16 & 0x8000) == 0
                && !system_shortcut;
            mw.stop_key_candidate = if valid && mw.stop_key_candidate == 0 {
                (vk - VK_F1.0 + 1) as i32
            } else {
                0
            };
        } else if mw.stop_key_candidate != 0 && vk == VK_F1.0 + (mw.stop_key_candidate - 1) as u16 {
            let candidate = std::mem::replace(&mut mw.stop_key_candidate, 0);
            if (modifiers as u16 & 0x8000) == 0 && !system_shortcut {
                mw.recording_stop_key = false;
                mw.focused = Action::None;
                commit_key = Some(candidate);
            }
        }
    }

    if let Some(candidate) = commit_key {
        settings::set_stop_key(state, candidate);
    }
    refresh(state);
    !system_shortcut
}

fn expire_feedback(state: &AppState) {
    let mut mw = state.main_window.borrow_mut();
    if (!mw.notice.is_empty() || mw.copied_mode.is_some())
        && mw.notice_until.is_some_and(|until| Instant::now() >= until)
    {
        mw.notice = Error::default();
        mw.copied_mode = None;
    }
}

fn build_view(state: &AppState) -> View {
    let mw = state.main_window.borrow();
    let scan = state.scan.borrow();
    let settings = state.settings.borrow();
    let res = state.result.borrow();
    let (target_selected, target_valid, target_label, selected_hwnd) = {
        let win = state.window.borrow();
        if let Some(selected) = &win.selected {
            (
                true,
                window::is_valid_selection(selected),
                selected.title.clone(),
                selected.hwnd.0 as isize,
            )
        } else {
            (
                false,
                win.game
                    .is_some_and(|h| unsafe { IsWindow(Some(h)) }.as_bool()),
                String::new(),
                0,
            )
        }
    };

    let stop_key = settings.values.stop_key;
    let stop_key_text = format!("F{stop_key}");
    let mode_outcome = res.get(scan.mode);

    let mut view = View {
        page: mw.page,
        mode: scan.mode,
        result_mode: mode_outcome.map_or(scan.mode, |last| last.mode),
        phase: scan.phase,
        category: if scan.progress.category.is_empty() {
            String::new()
        } else {
            i18n::tr(state, &format!("category.{}", scan.progress.category))
        },
        message: if scan.phase == scan::Phase::Stopped {
            String::new()
        } else {
            i18n::tr_error(state, &scan.message)
        },
        notice: i18n::tr_error(state, &mw.notice),
        warning: String::new(),
        warning_summary: String::new(),
        theme_label: match settings.values.theme.as_str() {
            "system" => i18n::tr(state, "settings.theme_system"),
            "light" => i18n::tr(state, "settings.theme_light"),
            _ => i18n::tr(state, "settings.theme_dark"),
        },
        repository_label: i18n::tr(state, "action.repository"),
        language_label: if i18n::current(state) == Language::ZhCn {
            i18n::tr(state, "settings.language_chinese")
        } else {
            i18n::tr(state, "settings.language_english")
        },
        stop_key_label: stop_key_text.clone(),
        stop_key_value: if mw.recording_stop_key {
            if mw.stop_key_candidate != 0 {
                i18n::tr_with(
                    state,
                    "settings.stop_key_release",
                    vec![arg(format!("F{}", mw.stop_key_candidate))],
                )
            } else {
                i18n::tr(state, "settings.stop_key_press")
            }
        } else {
            stop_key_text.clone()
        },
        recording_stop_key: mw.recording_stop_key,
        debug_diagnostics: settings.values.debug_diagnostics,
        hotkey_warning: i18n::tr_with(state, "scan.hotkey_unavailable", vec![arg(&stop_key_text)]),
        hotkey_available: scan.hotkey_available,
        focused: mw.focused,
        summary_count: 0,
        category_count: scan.progress.category_count,
        total: 0,
        owned: 0,
        elapsed: 0,
        completed_seconds: 0.0,
        has_success: mode_outcome.is_some(),
        diagnostic: !scan.diagnostic.as_os_str().is_empty(),
        copied: mw.copied_mode == Some(scan.mode),
        target_selected,
        target_valid,
        target_label,
        selected_hwnd,
        window_count: mw.window_candidates.len() as i32,
        window_list_revision: mw.window_list_revision,
        catalog_status: mw.catalog_status.clone(),
    };

    if matches!(scan.phase, scan::Phase::Running | scan::Phase::Stopping)
        && let Some(started) = scan.started
    {
        view.elapsed = started.elapsed().as_secs() as i64;
    }

    if let Some(last) = mode_outcome {
        view.warning = i18n::tr_error(state, &last.warning);
        if !last.warning.is_empty() {
            let mut parts = Vec::new();
            let head = i18n::text_message(i18n::current(state), &last.warning.message);
            if !head.is_empty() {
                parts.push(head);
            }
            for rel in &last.warning.related {
                let text = i18n::text_message(i18n::current(state), &rel.message);
                if !text.is_empty() {
                    parts.push(text);
                }
            }
            view.warning_summary = parts.join("\n");
        }
        view.completed_seconds = last.elapsed_seconds;
        view.summary_count = last.summaries.len() as i32;
        for summary in &last.summaries {
            view.total += summary.count;
            view.owned += summary.owned;
        }
    }

    view
}

fn failed(state: &AppState, err: Error) {
    let hwnd = {
        let mut mw = state.main_window.borrow_mut();
        if mw.graphics_failed {
            return;
        }
        mw.graphics_failed = true;
        mw.hwnd
    };
    let text = to_wide(&i18n::tr_error(state, &err));
    let title = to_wide(&i18n::tr(state, "error.ui.update_title"));
    unsafe {
        MessageBoxW(
            Some(hwnd),
            PCWSTR(text.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
    close(state);
}

fn command(state: &AppState, id: Action) {
    if state.main_window.borrow().closing {
        return;
    }
    if id != Action::StopKey {
        cancel_stop_key_recording(state);
    }

    match id {
        Action::Primary => {
            let phase = state.scan.borrow().phase;
            if scan::running(state) {
                scan::stop(state);
            } else if phase == scan::Phase::Completed {
                result::copy(state);
            } else {
                scan::start(state);
            }
        }
        Action::Secondary => {
            if state.scan.borrow().phase == scan::Phase::Completed {
                scan::start(state);
            } else {
                result::copy(state);
            }
        }
        Action::Settings => {
            state.main_window.borrow_mut().page = Page::Settings;
        }
        Action::WindowPicker if !scan::running(state) => {
            let candidates = window::list_selectable();
            let mut mw = state.main_window.borrow_mut();
            mw.window_candidates = candidates;
            mw.window_list_revision = mw.window_list_revision.wrapping_add(1);
            mw.page = Page::Windows;
        }
        Action::RefreshWindows => {
            let candidates = window::list_selectable();
            let mut mw = state.main_window.borrow_mut();
            mw.window_candidates = candidates;
            mw.window_list_revision = mw.window_list_revision.wrapping_add(1);
            mw.redraw = true;
            mw.repaint_buttons = true;
        }
        Action::SelectAutoWindow => {
            let auto_hwnd = window::find(None, window::GAME_EXECUTABLE).ok();
            {
                let mut win = state.window.borrow_mut();
                win.selected = None;
                win.game = auto_hwnd;
            }
            let mut mw = state.main_window.borrow_mut();
            mw.page = Page::Main;
            mw.focused = Action::None;
            mw.scroll_y = 0.0;
            mw.wheel_delta = 0;
            mw.last_auto_probe = Some(Instant::now());
        }
        Action::SelectWindow(idx) => {
            let chosen = state
                .main_window
                .borrow()
                .window_candidates
                .get(idx)
                .cloned();
            if let Some(info) = chosen
                && window::is_valid_selection(&info)
            {
                {
                    let mut win = state.window.borrow_mut();
                    win.selected = Some(info.clone());
                    win.game = Some(info.hwnd);
                }
                let mut mw = state.main_window.borrow_mut();
                mw.page = Page::Main;
                mw.focused = Action::None;
                mw.scroll_y = 0.0;
                mw.wheel_delta = 0;
            } else {
                let candidates = window::list_selectable();
                {
                    let mut mw = state.main_window.borrow_mut();
                    mw.window_candidates = candidates;
                    mw.window_list_revision = mw.window_list_revision.wrapping_add(1);
                    mw.redraw = true;
                    mw.repaint_buttons = true;
                }
                notify(state, error("error.window.invalid_handle"));
                return;
            }
        }
        Action::SelectMode(new_mode) if !scan::running(state) => {
            let changed = state.scan.borrow_mut().switch_mode(new_mode);
            if changed {
                settings::set_mode(state, new_mode);
                let mut mw = state.main_window.borrow_mut();
                mw.scroll_y = 0.0;
                mw.wheel_delta = 0;
            }
        }
        Action::Back => {
            state.main_window.borrow_mut().page = Page::Main;
        }
        Action::Details => {
            if state.scan.borrow().phase == scan::Phase::Completed {
                state.main_window.borrow_mut().page = Page::Details;
            }
        }
        Action::Diagnostic => {
            scan::open_diagnostic(state);
        }
        Action::Save => {
            result::save(state);
        }
        Action::Theme => {
            if let Err(err) = settings::cycle_theme(state) {
                failed(state, err);
                return;
            }
        }
        Action::Language => {
            settings::toggle_language(state);
        }
        Action::Repository => {
            settings::open_repository(state);
        }
        Action::StopKey if !scan::running(state) => {
            let mut mw = state.main_window.borrow_mut();
            mw.recording_stop_key = true;
            mw.stop_key_candidate = 0;
        }
        Action::DebugDiagnostics => {
            settings::toggle_debug_diagnostics(state);
        }
        _ => {}
    }

    if matches!(
        id,
        Action::Settings | Action::Details | Action::WindowPicker | Action::Back
    ) {
        let mut mw = state.main_window.borrow_mut();
        mw.focused = Action::None;
        mw.scroll_y = 0.0;
        mw.wheel_delta = 0;
    }
    refresh(state);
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
            state.main_window.borrow_mut().hwnd = hwnd;
        }
    }
    if state_ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
    }
    let state = unsafe { &*state_ptr };

    let cancel_recording = matches!(
        message,
        WM_LBUTTONDOWN
            | WM_RBUTTONDOWN
            | WM_MBUTTONDOWN
            | WM_NCLBUTTONDOWN
            | WM_NCRBUTTONDOWN
            | WM_KILLFOCUS
            | WM_CANCELMODE
            | WM_ENTERMENULOOP
            | WM_CLOSE
    ) || (message == WM_ACTIVATE
        && (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE);
    if cancel_recording {
        cancel_stop_key_recording(state);
    }
    if record_stop_key(state, message, wparam, lparam) {
        return LRESULT(0);
    }

    if message >= 0xC000 {
        let taskbar_msg = state.main_window.borrow().taskbar_message;
        if taskbar_msg != 0 && message == taskbar_msg {
            let taskbar: Option<ITaskbarList3> =
                unsafe { CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER) }.ok();
            let active = scan::running(state);
            if let Some(tb) = taskbar
                && unsafe { tb.HrInit() }.is_ok()
            {
                let progress = if active {
                    let _ = unsafe { tb.SetProgressState(hwnd, TBPF_INDETERMINATE) };
                    TBPF_INDETERMINATE
                } else {
                    TBPF_NOPROGRESS
                };
                let mut mw = state.main_window.borrow_mut();
                mw.taskbar = Some(tb);
                mw.taskbar_progress = progress;
                return LRESULT(0);
            }
            state.main_window.borrow_mut().taskbar = None;
            return LRESULT(0);
        }
    }

    match message {
        WM_CREATE => {
            let msg = unsafe { RegisterWindowMessageW(w!("TaskbarButtonCreated")) };
            let dpi = unsafe { GetDpiForWindow(hwnd) };
            {
                let mut mw = state.main_window.borrow_mut();
                mw.taskbar_message = msg;
                mw.dpi = dpi;
            }
            if unsafe { SetTimer(Some(hwnd), 1, 250, None) } == 0 {
                return LRESULT(-1);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE | WM_MOUSELEAVE | WM_LBUTTONDOWN | WM_LBUTTONUP => {
            if state.main_window.borrow().closing {
                return LRESULT(0);
            }
            if message == WM_LBUTTONDOWN && state.main_window.borrow().focused != Action::None {
                state.main_window.borrow_mut().focused = Action::None;
                refresh(state);
            }
            let needs_paint = {
                let mw = state.main_window.borrow();
                mw.redraw || mw.repaint_buttons
            };
            if needs_paint && let Err(err) = paint_with_recovery(state) {
                failed(state, err);
                return LRESULT(0);
            }

            let (prev_hovered, prev_pressed, res, new_hovered, new_pressed) = {
                let mut mw = state.main_window.borrow_mut();
                let dpi = mw.dpi;
                let ph = mw.buttons.hovered;
                let pp = mw.buttons.pressed;
                let res = button::pointer(state, &mut mw.buttons, hwnd, message, lparam, dpi);
                let nh = mw.buttons.hovered;
                let np = mw.buttons.pressed;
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
                    let mut mw = state.main_window.borrow_mut();
                    mw.buttons.pressed = Action::None;
                    button::animate(state, &mut mw.buttons)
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
            if pointer_result.action != Action::None {
                command(state, pointer_result.action);
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED | WM_CANCELMODE => {
            if message == WM_CAPTURECHANGED
                && state.main_window.borrow().buttons.pressed == Action::None
            {
                return LRESULT(0);
            }
            if state.main_window.borrow().closing {
                return LRESULT(0);
            }
            let (cancelled, has_target) = {
                let mut mw = state.main_window.borrow_mut();
                let c = button::cancel(state, &mut mw.buttons, hwnd);
                (c, mw.composition.target.is_some())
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
        WM_ACTIVATE => {
            let active_state = (wparam.0 & 0xFFFF) as u32;
            let should_cancel = {
                let mw = state.main_window.borrow();
                !mw.closing && active_state == WA_INACTIVE && mw.composition.target.is_some()
            };
            if should_cancel {
                let cancelled = {
                    let mut mw = state.main_window.borrow_mut();
                    button::cancel(state, &mut mw.buttons, hwnd)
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
                if let Err(err) = composition::commit(state) {
                    failed(state, err);
                    return LRESULT(0);
                }
            } else if active_state != WA_INACTIVE && !state.main_window.borrow().closing {
                refresh_catalog_status(state);
            }
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            if (vk == VK_RETURN.0 || vk == VK_SPACE.0 || vk == VK_ESCAPE.0)
                && (lparam.0 & (1isize << 30)) != 0
            {
                return LRESULT(0);
            }
            if state.main_window.borrow().closing {
                return LRESULT(0);
            }
            let needs_paint = {
                let mw = state.main_window.borrow();
                mw.redraw || mw.repaint_buttons
            };
            if needs_paint && let Err(err) = paint_with_recovery(state) {
                failed(state, err);
                return LRESULT(0);
            }

            if vk == VK_TAB.0 {
                let changed = {
                    let mut mw = state.main_window.borrow_mut();
                    let available: Vec<(Action, f32, f32)> = mw
                        .buttons
                        .buttons
                        .iter()
                        .filter(|b| b.spec.enabled)
                        .map(|b| (b.spec.action, b.spec.bounds.top, b.spec.bounds.bottom))
                        .collect();
                    if available.is_empty() {
                        false
                    } else {
                        let current_idx = available.iter().position(|&(a, _, _)| a == mw.focused);
                        let backwards =
                            (unsafe { GetKeyState(VK_SHIFT.0 as i32) } as u16 & 0x8000) != 0;
                        let count = available.len();
                        let next_idx = match current_idx {
                            None => {
                                if backwards {
                                    count - 1
                                } else {
                                    0
                                }
                            }
                            Some(idx) => (idx + if backwards { count - 1 } else { 1 }) % count,
                        };
                        let (action, top, bottom) = available[next_idx];
                        mw.focused = action;
                        if matches!(
                            action,
                            Action::Theme
                                | Action::Language
                                | Action::StopKey
                                | Action::DebugDiagnostics
                                | Action::Primary
                                | Action::SelectAutoWindow
                                | Action::SelectWindow(_)
                                | Action::SelectMode(_)
                        ) {
                            let vp = mw.layout.scroll_viewport;
                            if top < vp.top {
                                mw.scroll_y = (mw.scroll_y + top - vp.top).max(0.0);
                            }
                            if bottom > vp.bottom {
                                mw.scroll_y =
                                    (mw.scroll_y + bottom - vp.bottom).min(mw.layout.max_scroll());
                            }
                            mw.redraw = true;
                        }
                        true
                    }
                };
                if changed {
                    refresh(state);
                }
                return LRESULT(0);
            }

            if vk == VK_RETURN.0 || vk == VK_SPACE.0 {
                let (has_focus, target) = {
                    let mw = state.main_window.borrow();
                    let enabled = mw.focused != Action::None
                        && mw
                            .buttons
                            .buttons
                            .iter()
                            .any(|b| b.spec.action == mw.focused && b.spec.enabled);
                    (
                        mw.focused != Action::None,
                        if enabled { Some(mw.focused) } else { None },
                    )
                };
                if has_focus {
                    if let Some(action) = target {
                        command(state, action);
                    }
                    return LRESULT(0);
                }
            }

            if vk == VK_ESCAPE.0 {
                if scan::running(state) {
                    scan::stop(state);
                } else if state.main_window.borrow().page != Page::Main {
                    command(state, Action::Back);
                }
                return LRESULT(0);
            }

            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
            composition::clear_backing(hwnd, hdc);
            let should_paint = {
                let mw = state.main_window.borrow();
                !mw.graphics_failed && (mw.redraw || mw.repaint_buttons)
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
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let scrolled = {
                let mut mw = state.main_window.borrow_mut();
                mw.wheel_delta += delta;
                let steps = mw.wheel_delta / WHEEL_DELTA as i32;
                mw.wheel_delta %= WHEEL_DELTA as i32;
                let previous = mw.scroll_y;
                let max_scroll = mw.layout.max_scroll();
                mw.scroll_y = (previous - steps as f32 * 56.0).clamp(0.0, max_scroll);
                if mw.scroll_y != previous {
                    mw.redraw = true;
                    true
                } else {
                    false
                }
            };
            if scrolled {
                let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
            }
            LRESULT(0)
        }
        WM_SIZE => {
            if wparam.0 as u32 != SIZE_MINIMIZED {
                {
                    let mut mw = state.main_window.borrow_mut();
                    mw.width = (lparam.0 & 0xFFFF) as u32;
                    mw.height = ((lparam.0 >> 16) & 0xFFFF) as u32;
                    mw.redraw = true;
                }
                refresh(state);
                layout::update(state);
            }
            LRESULT(0)
        }
        WM_GETMINMAXINFO => {
            let dpi = state.main_window.borrow().dpi;
            let info = unsafe { &mut *(lparam.0 as *mut MINMAXINFO) };
            let minimum = outer_rect(520, 408, dpi);
            info.ptMinTrackSize.x = minimum.right - minimum.left;
            info.ptMinTrackSize.y = minimum.bottom - minimum.top;
            let mut monitor = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
            if unsafe { GetMonitorInfoW(hmon, &mut monitor) }.as_bool() {
                info.ptMinTrackSize.x = info
                    .ptMinTrackSize
                    .x
                    .min(monitor.rcWork.right - monitor.rcWork.left);
                info.ptMinTrackSize.y = info
                    .ptMinTrackSize
                    .y
                    .min(monitor.rcWork.bottom - monitor.rcWork.top);
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let new_dpi = ((wparam.0 >> 16) & 0xFFFF) as u32;
            state.main_window.borrow_mut().dpi = new_dpi;
            let suggested = unsafe { &*(lparam.0 as *const RECT) };
            let _ = unsafe {
                SetWindowPos(
                    hwnd,
                    None,
                    suggested.left,
                    suggested.top,
                    suggested.right - suggested.left,
                    suggested.bottom - suggested.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                )
            };
            layout::update(state);
            {
                let mut mw = state.main_window.borrow_mut();
                mw.redraw = true;
                mw.repaint_buttons = true;
            }
            refresh(state);
            LRESULT(0)
        }
        WM_THEMECHANGED | WM_SETTINGCHANGE | WM_DWMCOMPOSITIONCHANGED | THEME_UPDATE => {
            if let Err(err) = update_theme(state) {
                failed(state, err);
            }
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
        WM_HOTKEY => {
            let matches_hotkey = {
                let scan = state.scan.borrow();
                wparam.0 as i32 == scan::STOP_HOTKEY_ID
                    && scan.hotkey_registered
                    && ((lparam.0 >> 16) & 0xFFFF) as u16
                        == VK_F1.0 + (scan.request.stop_key - 1) as u16
            };
            if matches_hotkey {
                scan::stop(state);
            }
            LRESULT(0)
        }
        ACTIVATE_INSTANCE => {
            show(state);
            LRESULT(0)
        }
        SCAN_UPDATE => {
            scan::consume_updates(state);
            LRESULT(0)
        }
        WM_TIMER => {
            expire_feedback(state);
            let active_or_joining = scan::running(state) || state.scan.borrow().worker.is_some();
            if active_or_joining {
                scan::consume_updates(state);
            } else {
                let should_probe = {
                    let mw = state.main_window.borrow();
                    let win = state.window.borrow();
                    let phase = state.scan.borrow().phase;
                    mw.page == Page::Main
                        && phase == scan::Phase::Ready
                        && win.selected.is_none()
                        && !win
                            .game
                            .is_some_and(|h| unsafe { IsWindow(Some(h)) }.as_bool())
                        && mw
                            .last_auto_probe
                            .is_none_or(|last| last.elapsed() >= Duration::from_secs(2))
                };
                if should_probe {
                    let found = window::find(None, window::GAME_EXECUTABLE).ok();
                    state.window.borrow_mut().game = found;
                    state.main_window.borrow_mut().last_auto_probe = Some(Instant::now());
                }
                status_window::refresh(state, false);
                refresh(state);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            close(state);
            LRESULT(0)
        }
        WM_DESTROY => {
            // Clear buttons before ReleaseCapture so synchronous WM_CAPTURECHANGED is a no-op.
            state.main_window.borrow_mut().buttons = button::State::default();
            if unsafe { GetCapture() } == hwnd {
                let _ = unsafe { ReleaseCapture() };
            }
            state.main_window.borrow_mut().composition = composition::Host::default();
            LRESULT(0)
        }
        WM_NCDESTROY => {
            state.main_window.borrow_mut().hwnd = HWND::default();
            unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

thread_local! {
    static HANDLING_PANIC: Cell<bool> = const { Cell::new(false) };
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
            if HANDLING_PANIC.replace(true) {
                return LRESULT(0);
            }
            struct PanicGuard;
            impl Drop for PanicGuard {
                fn drop(&mut self) {
                    HANDLING_PANIC.set(false);
                }
            }
            let _guard = PanicGuard;

            let detail = if let Some(s) = payload.downcast_ref::<&str>() {
                (*s).to_string()
            } else if let Some(s) = payload.downcast_ref::<String>() {
                s.clone()
            } else {
                String::new()
            };
            let state_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const AppState;
            let (language, owner) = if !state_ptr.is_null() {
                let state = unsafe { &*state_ptr };
                scan::request_stop_state(state);
                let lang = state
                    .i18n
                    .try_borrow()
                    .map(|s| s.language)
                    .unwrap_or_else(|_| i18n::system_language());
                let owner = if state.main_window.try_borrow().is_ok() {
                    Some(hwnd)
                } else {
                    None
                };
                (lang, owner)
            } else {
                (i18n::system_language(), Some(hwnd))
            };
            let err = if detail.is_empty() {
                error("error.ui.exception")
            } else {
                with_detail(error("error.ui.exception"), detail)
            };
            let text = to_wide(&i18n::text_error(language, &err));
            unsafe {
                MessageBoxW(
                    owner,
                    PCWSTR(text.as_ptr()),
                    w!("CountingMomo"),
                    MB_OK | MB_ICONERROR,
                );
            }
            if !state_ptr.is_null() && message != WM_CLOSE {
                let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
            }
            LRESULT(0)
        }
    }
}

pub fn refresh_catalog_status(state: &AppState) {
    let status = scan::catalog::inspect_metadata();
    let changed = {
        let mut mw = state.main_window.borrow_mut();
        if mw.catalog_status != status {
            mw.catalog_status = status;
            true
        } else {
            false
        }
    };
    if changed {
        refresh(state);
    }
}

pub fn update_theme(state: &AppState) -> Result<(), Error> {
    theme::refresh(state)?;
    let colors = theme::resolve(state);

    let main_hwnd = state.main_window.borrow().hwnd;
    let main_material = backdrop::apply(main_hwnd, &colors, false);

    let status_hwnd = state.status_window.borrow().hwnd;
    let status_material = if !status_hwnd.0.is_null() {
        Some(backdrop::apply(status_hwnd, &colors, true))
    } else {
        None
    };

    {
        let mut mw = state.main_window.borrow_mut();
        mw.material = main_material;
        mw.redraw = true;
        mw.repaint_buttons = true;
    }
    {
        let mut sw = state.status_window.borrow_mut();
        if let Some(m) = status_material {
            sw.material = m;
        }
        sw.redraw = true;
        sw.repaint_buttons = true;
    }

    refresh(state);
    status_window::refresh(state, false);
    Ok(())
}

pub fn refresh(state: &AppState) {
    let hwnd = state.main_window.borrow().hwnd;
    if hwnd.0.is_null() {
        return;
    }

    let active = scan::running(state);
    let taskbar_progress = if active {
        TBPF_INDETERMINATE
    } else {
        TBPF_NOPROGRESS
    };
    let taskbar_update = {
        let mw = state.main_window.borrow();
        if taskbar_progress != mw.taskbar_progress {
            mw.taskbar.clone()
        } else {
            None
        }
    };
    if let Some(tb) = taskbar_update {
        let _ = unsafe { tb.SetProgressState(hwnd, taskbar_progress) };
        state.main_window.borrow_mut().taskbar_progress = taskbar_progress;
    }

    if unsafe { IsIconic(hwnd) }.as_bool() {
        return;
    }

    let next = build_view(state);
    let (relayout, should_invalidate) = {
        let mut mw = state.main_window.borrow_mut();
        let mut relayout = false;
        if mw.view != next {
            relayout = mw.view.page != next.page
                || mw.view.mode != next.mode
                || mw.view.phase != next.phase
                || mw.view.hotkey_available != next.hotkey_available
                || mw.view.has_success != next.has_success
                || mw.view.diagnostic != next.diagnostic
                || mw.view.warning.is_empty() != next.warning.is_empty()
                || mw.view.summary_count != next.summary_count
                || mw.view.window_count != next.window_count
                || mw.view.language_label != next.language_label;
            mw.view = next;
            mw.redraw = true;
        }
        (relayout, mw.redraw || mw.repaint_buttons)
    };

    if relayout {
        layout::update(state);
    }
    if should_invalidate {
        let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
    }
}

pub fn create(state: &AppState) -> Result<(), Error> {
    let instance =
        unsafe { GetModuleHandleW(None) }.map_err(|_| error("error.ui.register_main"))?;

    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(window_proc),
        hInstance: instance.into(),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(),
        hIcon: unsafe { LoadIconW(Some(instance.into()), PCWSTR(101 as *const u16)) }
            .unwrap_or_default(),
        lpszClassName: CLASS_NAME,
        ..Default::default()
    };
    if unsafe { RegisterClassExW(&wc) } == 0 {
        return Err(error("error.ui.register_main"));
    }

    let dpi = unsafe { GetDpiForSystem() };
    let rect = outer_rect(560, 456, dpi);
    let mut width = rect.right - rect.left;
    let mut height = rect.bottom - rect.top;

    let mut monitor = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let hmon = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
    if unsafe { GetMonitorInfoW(hmon, &mut monitor) }.as_bool() {
        width = width.min(monitor.rcWork.right - monitor.rcWork.left - 32);
        height = height.min(monitor.rcWork.bottom - monitor.rcWork.top - 32);
    }

    let title = to_wide(&i18n::tr(state, "app.window_title"));
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_LEFT,
            CLASS_NAME,
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            width,
            height,
            None,
            None,
            Some(instance.into()),
            Some(state as *const AppState as *const c_void),
        )
    }
    .map_err(|_| {
        let code = unsafe { GetLastError().0 };
        error_with("error.ui.create_main", vec![arg(code)])
    })?;

    if unsafe { ChangeWindowMessageFilterEx(hwnd, ACTIVATE_INSTANCE, MSGFLT_ALLOW, None) }.is_err()
    {
        let code = unsafe { GetLastError().0 };
        return Err(with_detail(
            error("error.ui.allow_activation"),
            format!("ChangeWindowMessageFilterEx: {code}"),
        ));
    }

    state.main_window.borrow_mut().catalog_status = scan::catalog::inspect_metadata();
    update_theme(state)?;
    refresh(state);
    Ok(())
}

pub fn activate_existing() -> Result<(), Error> {
    let Ok(hwnd) = (unsafe { FindWindowW(CLASS_NAME, PCWSTR::null()) }) else {
        return Ok(());
    };
    if hwnd.0.is_null() {
        return Ok(());
    }
    let mut process = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut process)) };
    let _ = unsafe { AllowSetForegroundWindow(process) };
    if unsafe { PostMessageW(Some(hwnd), ACTIVATE_INSTANCE, WPARAM(0), LPARAM(0)) }.is_err() {
        let code = unsafe { GetLastError().0 };
        return Err(with_detail(
            error("error.startup.activate_existing"),
            format!("PostMessageW: {code}"),
        ));
    }
    Ok(())
}

pub fn show(state: &AppState) {
    let hwnd = state.main_window.borrow().hwnd;
    let cmd = if unsafe { IsIconic(hwnd) }.as_bool() {
        SW_RESTORE
    } else {
        SW_SHOW
    };
    let _ = unsafe { ShowWindow(hwnd, cmd) };
    let _ = unsafe { SetForegroundWindow(hwnd) };
    refresh(state);
}

pub fn update_language(state: &AppState) {
    let main_hwnd = state.main_window.borrow().hwnd;
    let status_hwnd = state.status_window.borrow().hwnd;

    let main_title = to_wide(&i18n::tr(state, "app.window_title"));
    let status_title = to_wide(&i18n::tr(state, "app.status_title"));
    let _ = unsafe { SetWindowTextW(main_hwnd, PCWSTR(main_title.as_ptr())) };
    if !status_hwnd.0.is_null() {
        let _ = unsafe { SetWindowTextW(status_hwnd, PCWSTR(status_title.as_ptr())) };
    }

    {
        let mut mw = state.main_window.borrow_mut();
        mw.redraw = true;
        mw.repaint_buttons = true;
    }
    {
        let mut sw = state.status_window.borrow_mut();
        sw.redraw = true;
        sw.repaint_buttons = true;
    }
    status_window::refresh(state, false);
    refresh(state);
}

pub fn notify(state: &AppState, msg: Error) {
    {
        let mut mw = state.main_window.borrow_mut();
        mw.copied_mode = None;
        mw.notice = msg;
        mw.notice_until = Some(Instant::now() + Duration::from_secs(6));
    }
    refresh(state);
}

pub fn close(state: &AppState) {
    cancel_stop_key_recording(state);
    state.main_window.borrow_mut().closing = true;
    if scan::running(state) {
        scan::stop(state);
        let hwnd = state.main_window.borrow().hwnd;
        let title = to_wide(&i18n::tr(state, "app.closing"));
        let _ = unsafe { SetWindowTextW(hwnd, PCWSTR(title.as_ptr())) };
    } else {
        unsafe { PostQuitMessage(0) };
    }
}

pub fn prepare_shutdown(state: &AppState) {
    let hwnd = {
        let mut mw = state.main_window.borrow_mut();
        mw.closing = true;
        mw.hwnd
    };
    if !hwnd.0.is_null() {
        let _ = unsafe { KillTimer(Some(hwnd), 1) };
        scan::release_hotkey(state);
    }
}

pub fn destroy(state: &AppState) {
    let hwnd = state.main_window.borrow().hwnd;
    if !hwnd.0.is_null() {
        let _ = unsafe { DestroyWindow(hwnd) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::WinRT::{RO_INIT_SINGLETHREADED, RoInitialize, RoUninitialize};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowRect, SW_SHOWNOACTIVATE, SendMessageW, WM_NCHITTEST, WindowFromPoint,
    };

    fn pack_point(x: i32, y: i32) -> LPARAM {
        LPARAM(((y as u16 as usize) << 16 | (x as u16 as usize)) as isize)
    }

    #[test]
    fn settings_click_and_repaint_do_not_panic_on_reentrancy() {
        let _ = unsafe { RoInitialize(RO_INIT_SINGLETHREADED) };
        let state = Box::new(AppState::default());
        i18n::set_language(&state, Language::ZhCn);
        theme::initialize(&state).expect("theme init");
        composition::initialize(&state).expect("comp init");
        create(&state).expect("main window create");

        let hwnd = state.main_window.borrow().hwnd;
        let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };

        // Initial paint via real WM_PAINT path.
        unsafe { SendMessageW(hwnd, WM_PAINT, Some(WPARAM(0)), Some(LPARAM(0))) };
        assert_eq!(state.main_window.borrow().page, Page::Main);
        assert!(!state.main_window.borrow().graphics_failed);

        // WindowFromPoint on the visible window synchronously sends WM_NCHITTEST.
        let mut rect = RECT::default();
        assert!(unsafe { GetWindowRect(hwnd, &mut rect) }.is_ok());
        let center = POINT {
            x: (rect.left + rect.right) / 2,
            y: (rect.top + rect.bottom) / 2,
        };
        let _ = unsafe { WindowFromPoint(center) };
        unsafe {
            SendMessageW(
                hwnd,
                WM_NCHITTEST,
                Some(WPARAM(0)),
                Some(pack_point(center.x, center.y)),
            )
        };

        // Click the Settings button via real pointer messages.
        let (sx, sy) = {
            let mw = state.main_window.borrow();
            let scale = mw.dpi as f32 / 96.0;
            let b = mw.layout.settings;
            (
                ((b.left + b.right) * 0.5 * scale) as i32,
                ((b.top + b.bottom) * 0.5 * scale) as i32,
            )
        };
        let lparam = pack_point(sx, sy);
        unsafe {
            SendMessageW(hwnd, WM_MOUSEMOVE, Some(WPARAM(0)), Some(lparam));
            SendMessageW(hwnd, WM_LBUTTONDOWN, Some(WPARAM(0)), Some(lparam));
            SendMessageW(hwnd, WM_LBUTTONUP, Some(WPARAM(0)), Some(lparam));
        }
        assert_eq!(state.main_window.borrow().page, Page::Settings);

        // Repaint Settings page via WM_MOUSEMOVE (needs_paint path) and WM_PAINT.
        unsafe {
            SendMessageW(hwnd, WM_MOUSEMOVE, Some(WPARAM(0)), Some(lparam));
            SendMessageW(hwnd, WM_PAINT, Some(WPARAM(0)), Some(LPARAM(0)));
        }
        assert!(!state.main_window.borrow().graphics_failed);
        assert!(!state.main_window.borrow().closing);

        // Click Back button to return to Main page and repaint.
        unsafe {
            SendMessageW(hwnd, WM_LBUTTONDOWN, Some(WPARAM(0)), Some(lparam));
            SendMessageW(hwnd, WM_LBUTTONUP, Some(WPARAM(0)), Some(lparam));
            SendMessageW(hwnd, WM_PAINT, Some(WPARAM(0)), Some(LPARAM(0)));
        }
        assert_eq!(state.main_window.borrow().page, Page::Main);
        assert!(!state.main_window.borrow().graphics_failed);
        assert!(!state.main_window.borrow().closing);

        // Open the Window Picker page from the Main header and paint it.
        let (wx, wy) = {
            let mw = state.main_window.borrow();
            let scale = mw.dpi as f32 / 96.0;
            let b = mw.layout.window_picker;
            (
                ((b.left + b.right) * 0.5 * scale) as i32,
                ((b.top + b.bottom) * 0.5 * scale) as i32,
            )
        };
        let wp_lparam = pack_point(wx, wy);
        unsafe {
            SendMessageW(hwnd, WM_MOUSEMOVE, Some(WPARAM(0)), Some(wp_lparam));
            SendMessageW(hwnd, WM_LBUTTONDOWN, Some(WPARAM(0)), Some(wp_lparam));
            SendMessageW(hwnd, WM_LBUTTONUP, Some(WPARAM(0)), Some(wp_lparam));
            SendMessageW(hwnd, WM_PAINT, Some(WPARAM(0)), Some(LPARAM(0)));
        }
        assert_eq!(state.main_window.borrow().page, Page::Windows);
        assert!(!state.main_window.borrow().graphics_failed);

        // Click Auto-detect option to return to Main page cleanly.
        let (ax, ay) = {
            let mw = state.main_window.borrow();
            let scale = mw.dpi as f32 / 96.0;
            let b = mw.layout.auto_window;
            (
                ((b.left + b.right) * 0.5 * scale) as i32,
                ((b.top + b.bottom) * 0.5 * scale) as i32,
            )
        };
        let auto_lparam = pack_point(ax, ay);
        unsafe {
            SendMessageW(hwnd, WM_MOUSEMOVE, Some(WPARAM(0)), Some(auto_lparam));
            SendMessageW(hwnd, WM_LBUTTONDOWN, Some(WPARAM(0)), Some(auto_lparam));
            SendMessageW(hwnd, WM_LBUTTONUP, Some(WPARAM(0)), Some(auto_lparam));
            SendMessageW(hwnd, WM_PAINT, Some(WPARAM(0)), Some(LPARAM(0)));
        }
        assert_eq!(state.main_window.borrow().page, Page::Main);
        assert!(state.window.borrow().selected.is_none());
        assert!(!state.main_window.borrow().graphics_failed);
        assert!(!state.main_window.borrow().closing);

        // Test switching scan modes cleanly on the Main page.
        for idx in [1usize, 2, 0] {
            let (mx, my) = {
                let mw = state.main_window.borrow();
                let scale = mw.dpi as f32 / 96.0;
                let b = mw.layout.mode_buttons[idx];
                (
                    ((b.left + b.right) * 0.5 * scale) as i32,
                    ((b.top + b.bottom) * 0.5 * scale) as i32,
                )
            };
            let m_lparam = pack_point(mx, my);
            unsafe {
                SendMessageW(hwnd, WM_MOUSEMOVE, Some(WPARAM(0)), Some(m_lparam));
                SendMessageW(hwnd, WM_LBUTTONDOWN, Some(WPARAM(0)), Some(m_lparam));
                SendMessageW(hwnd, WM_LBUTTONUP, Some(WPARAM(0)), Some(m_lparam));
                SendMessageW(hwnd, WM_PAINT, Some(WPARAM(0)), Some(LPARAM(0)));
            }
            let expected = match idx {
                1 => scan::ScanMode::Sketches,
                2 => scan::ScanMode::Rejuvenate,
                _ => scan::ScanMode::Compendium,
            };
            assert_eq!(state.scan.borrow().mode, expected);
            assert!(!state.main_window.borrow().graphics_failed);
        }

        // Verify per-tab state persistence across tab switches.
        {
            let mut s = state.scan.borrow_mut();
            s.switch_mode(scan::ScanMode::Rejuvenate);
            s.phase = scan::Phase::Completed;
            s.save_current_session();
        }
        state.result.borrow_mut().set(scan::Outcome {
            mode: scan::ScanMode::Rejuvenate,
            status: scan::Phase::Completed,
            summaries: vec![scan::types::CategorySummary {
                id: "hair".to_string(),
                count: 4214,
                owned: 500,
            }],
            ..Default::default()
        });
        refresh(&state);
        assert_eq!(
            state.main_window.borrow().view.phase,
            scan::Phase::Completed
        );
        assert!(state.main_window.borrow().view.has_success);

        command(&state, Action::SelectMode(scan::ScanMode::Sketches));
        assert_eq!(
            state.main_window.borrow().view.mode,
            scan::ScanMode::Sketches
        );
        assert_eq!(state.main_window.borrow().view.phase, scan::Phase::Ready);
        assert!(!state.main_window.borrow().view.has_success);

        command(&state, Action::SelectMode(scan::ScanMode::Rejuvenate));
        assert_eq!(
            state.main_window.borrow().view.mode,
            scan::ScanMode::Rejuvenate
        );
        assert_eq!(
            state.main_window.borrow().view.phase,
            scan::Phase::Completed
        );
        assert!(state.main_window.borrow().view.has_success);
        assert_eq!(state.main_window.borrow().view.total, 4214);
        assert_eq!(state.main_window.borrow().view.owned, 500);

        // Verify Ready catalog badge renders cleanly in both locales.
        state.main_window.borrow_mut().catalog_status =
            scan::catalog::CatalogStatus::Ready(scan::catalog::CatalogMetadata {
                game_version: "3.0.1".to_string(),
                generated_at: 1_796_701_500,
            });
        refresh(&state);
        unsafe { SendMessageW(hwnd, WM_PAINT, Some(WPARAM(0)), Some(LPARAM(0))) };
        assert!(!state.main_window.borrow().graphics_failed);

        i18n::set_language(&state, Language::EnUs);
        update_language(&state);
        unsafe { SendMessageW(hwnd, WM_PAINT, Some(WPARAM(0)), Some(LPARAM(0))) };
        assert!(!state.main_window.borrow().graphics_failed);

        destroy(&state);
        drop(state);
        unsafe { RoUninitialize() };
    }
}
