pub mod layout;
pub mod painter;

use std::cell::Cell;
use std::ffi::c_void;
use std::mem::size_of;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY,
    MONITORINFO, MonitorFromPoint, MonitorFromWindow, ScreenToClient,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::WindowsProgramming::MulDiv;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, GetKeyState, ReleaseCapture, VK_CONTROL, VK_ESCAPE, VK_F1, VK_F10, VK_F11, VK_LWIN,
    VK_MENU, VK_RETURN, VK_RWIN, VK_SHIFT, VK_SPACE, VK_TAB,
};
use windows::Win32::UI::Shell::{
    ITaskbarList3, TBPF_INDETERMINATE, TBPF_NOPROGRESS, TBPF_NORMAL, TBPFLAG, TaskbarList,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CREATESTRUCTW, CW_USEDEFAULT, ChangeWindowMessageFilterEx,
    CreateWindowExW, DefWindowProcW, DestroyWindow, FindWindowW, GWLP_USERDATA, GetWindowLongPtrW,
    GetWindowThreadProcessId, HTCAPTION, HTCLIENT, HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW,
    IsIconic, IsWindow, KillTimer, LoadCursorW, LoadIconW, MB_ICONERROR, MB_OK, MINMAXINFO,
    MSGFLT_ALLOW, MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassExW,
    RegisterWindowMessageW, SIZE_MINIMIZED, SW_MINIMIZE, SW_RESTORE, SW_SHOW, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetForegroundWindow,
    SetTimer, SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, WA_INACTIVE,
    WHEEL_DELTA, WINDOW_STYLE, WM_ACTIVATE, WM_APP, WM_CANCELMODE, WM_CAPTURECHANGED, WM_CLOSE,
    WM_CREATE, WM_DESTROY, WM_DPICHANGED, WM_DWMCOMPOSITIONCHANGED, WM_ENTERMENULOOP,
    WM_ERASEBKGND, WM_GETMINMAXINFO, WM_HOTKEY, WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCALCSIZE, WM_NCCREATE,
    WM_NCDESTROY, WM_NCHITTEST, WM_NCLBUTTONDOWN, WM_NCRBUTTONDOWN, WM_PAINT, WM_RBUTTONDOWN,
    WM_SETTINGCHANGE, WM_SIZE, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_THEMECHANGED, WM_TIMER, WNDCLASSEXW,
    WS_CAPTION, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOPMOST, WS_MINIMIZEBOX, WS_OVERLAPPED,
    WS_SYSMENU,
};
use windows::core::{PCWSTR, w};

use crate::core::i18n::{self, Language};
use crate::core::{AppState, AppVersion, Error, arg, error, with_detail};
use crate::features::{app_update, catalog, result, scan, settings, window};
use crate::ui::backdrop;
use crate::ui::button::{self, Action};
use crate::ui::composition;
use crate::ui::main_window::layout::{Layout, TITLEBAR_HEIGHT, WINDOW_HEIGHT, WINDOW_WIDTH};
use crate::ui::status_window;
use crate::ui::theme;
use crate::utils::string::to_wide;

pub const CLASS_NAME: PCWSTR = w!("CountingMomoMainWindow");
pub const SCAN_UPDATE: u32 = WM_APP + 1;
pub const THEME_UPDATE: u32 = WM_APP + 2;
pub const ACTIVATE_INSTANCE: u32 = WM_APP + 3;
pub const CATALOG_UPDATE: u32 = WM_APP + 4;
pub const APP_UPDATE: u32 = WM_APP + 5;

const FIXED_WINDOW_STYLE: WINDOW_STYLE =
    WINDOW_STYLE(WS_OVERLAPPED.0 | WS_CAPTION.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Page {
    #[default]
    Main,
    Settings,
    Details,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CopiedTarget {
    #[default]
    None,
    Bundle,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct View {
    pub page: Page,
    pub mode: scan::ScanMode,
    pub result_mode: scan::ScanMode,
    pub phase: scan::Phase,
    pub stage: scan::Stage,
    pub category: String,
    pub completed_categories: i32,
    pub planned_categories: i32,
    pub category_count: i32,
    pub message: String,
    pub notice: String,
    pub warning: String,
    pub theme: String,
    pub language_label: String,
    pub stop_key_label: String,
    pub stop_key_value: String,
    pub recording_stop_key: bool,
    pub debug_diagnostics: bool,
    pub always_on_top: bool,
    pub hotkey_available: bool,
    pub focused: Action,
    pub summary_count: i32,
    pub total: i32,
    pub owned: i32,
    pub courses_stages: i32,
    pub elapsed: i64,
    pub completed_seconds: f64,
    pub has_success: bool,
    pub diagnostic: bool,
    pub mode_ready: [bool; scan::ScanMode::COUNT],
    pub ready_collection_count: usize,
    pub copied_bundle: bool,
    pub game_running: bool,
    pub catalog_status: catalog::CatalogStatus,
    pub catalog_checking: bool,
    pub catalog_status_note: String,
    pub catalog_action_label: String,
    pub exe_update_required: Option<catalog::ExeUpdateRequirement>,
    pub app_update_available: Option<AppVersion>,
    pub app_update_checking: bool,
    pub app_updating: bool,
    pub app_update_percent: u8,
    pub app_update_note: String,
    pub app_update_note_warn: bool,
}

pub struct State {
    pub notice: Error,
    pub notice_until: Option<Instant>,
    pub copied: CopiedTarget,
    pub closing: bool,
    pub hwnd: HWND,
    active: bool,
    pub taskbar_message: u32,
    pub taskbar: Option<ITaskbarList3>,
    pub taskbar_progress: TBPFLAG,
    pub taskbar_progress_value: Option<u8>,
    pub dpi: u32,
    pub width: u32,
    pub height: u32,
    pub scroll_y: f32,
    pub wheel_delta: i32,
    pub page: Page,
    pub graphics_failed: bool,
    pub redraw: bool,
    pub repaint_buttons: bool,
    pub view: View,
    pub layout: Layout,
    pub composition: composition::Host,
    acrylic: backdrop::Acrylic,
    pub buttons: button::State,
    pub focused: Action,
    pub recording_stop_key: bool,
    pub stop_key_candidate: i32,
    pub last_auto_probe: Option<Instant>,
    pub catalog_status: catalog::CatalogStatus,
}

impl State {
    pub fn is_copied_for(&self, _mode: scan::ScanMode) -> bool {
        self.copied == CopiedTarget::Bundle
    }
}

impl Default for State {
    fn default() -> Self {
        Self {
            notice: Error::default(),
            notice_until: None,
            copied: CopiedTarget::None,
            closing: false,
            hwnd: HWND::default(),
            active: false,
            taskbar_message: 0,
            taskbar: None,
            taskbar_progress: TBPF_NOPROGRESS,
            taskbar_progress_value: None,
            dpi: 96,
            width: 0,
            height: 0,
            scroll_y: 0.0,
            wheel_delta: 0,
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
            acrylic: backdrop::Acrylic::default(),
            buttons: button::State::default(),
            focused: Action::None,
            recording_stop_key: false,
            stop_key_candidate: 0,
            last_auto_probe: None,
            catalog_status: catalog::CatalogStatus::Missing,
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        if !self.hwnd.0.is_null() {
            // Detach GWLP_USERDATA before DestroyWindow so synchronous WM_DESTROY / WM_NCDESTROY
            // cannot re-enter &AppState while AppState is being dropped.
            unsafe { SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0) };
            self.buttons = button::State::default();
            if unsafe { GetCapture() } == self.hwnd {
                let _ = unsafe { ReleaseCapture() };
            }
            self.composition = composition::Host::default();
            self.acrylic.detach();
            let _ = unsafe { KillTimer(Some(self.hwnd), 1) };
            let _ = unsafe { DestroyWindow(self.hwnd) };
            self.hwnd = HWND::default();
        }
        std::mem::take(&mut self.acrylic).shutdown();
    }
}

fn window_size_for_dpi(dpi: u32) -> (i32, i32) {
    let w = unsafe { MulDiv(WINDOW_WIDTH as i32, dpi as i32, 96) };
    let h = unsafe { MulDiv(WINDOW_HEIGHT as i32, dpi as i32, 96) };
    (w, h)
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
    if (!mw.notice.is_empty() || mw.copied != CopiedTarget::None)
        && mw.notice_until.is_some_and(|until| Instant::now() >= until)
    {
        mw.notice = Error::default();
        mw.copied = CopiedTarget::None;
    }
}

pub fn category_label(state: &AppState, id: &str) -> String {
    let key = format!("category.{id}");
    if i18n::has_key(&key) {
        return i18n::tr(state, &key);
    }
    if let Some(num) = id.strip_prefix("course_ach_") {
        return i18n::tr_with(state, "category.course_fallback", vec![arg(num)]);
    }
    if let Some(num) = id.strip_prefix("readable_prov_") {
        return i18n::tr_with(state, "category.readable_fallback", vec![arg(num)]);
    }
    if id.strip_prefix("record_album_").is_some() {
        return i18n::tr(state, "category.record_fallback");
    }
    id.to_string()
}

fn build_view(state: &AppState) -> View {
    let mw = state.main_window.borrow();
    let scan = state.scan.borrow();
    let settings = state.settings.borrow();
    let app_updater = state.app_update.borrow();
    let updater = state.catalog_update.borrow();
    let res = state.result.borrow();
    let game_running = state
        .window
        .borrow()
        .game
        .is_some_and(|h| unsafe { IsWindow(Some(h)) }.as_bool());

    let stop_key = settings.values.stop_key;
    let stop_key_text = format!("F{stop_key}");
    let mode_outcome = res.get(scan.mode);
    let exe_update_required = match &mw.catalog_status {
        catalog::CatalogStatus::ExeTooOld(req) => Some(req.clone()),
        _ => updater.pending_exe_update.clone(),
    };
    let catalog_action_label = if updater.checking {
        i18n::tr(state, "settings.catalog_checking")
    } else if matches!(
        mw.catalog_status,
        catalog::CatalogStatus::Missing
            | catalog::CatalogStatus::Invalid
            | catalog::CatalogStatus::CatalogTooOld { .. }
    ) {
        i18n::tr(state, "settings.catalog_download")
    } else {
        i18n::tr(state, "settings.catalog_check")
    };
    let catalog_status_note = if updater.checking {
        String::new()
    } else if let Some(req) = &exe_update_required {
        if req.min_version.is_unbounded() {
            i18n::tr(state, "catalog.exe_too_old_generic")
        } else {
            i18n::tr_with(state, "catalog.exe_too_old", vec![arg(req.min_version)])
        }
    } else {
        match &updater.feedback {
            catalog::update::Feedback::UpToDate { game_version } if !game_version.is_empty() => {
                i18n::tr_with(state, "catalog.up_to_date", vec![arg(game_version)])
            }
            catalog::update::Feedback::Updated { game_version } => {
                i18n::tr_with(state, "catalog.updated_notice", vec![arg(game_version)])
            }
            catalog::update::Feedback::Failed(_) => i18n::tr(state, "catalog.update_failed"),
            _ => match &mw.catalog_status {
                catalog::CatalogStatus::Ready(meta) => i18n::tr_with(
                    state,
                    "catalog.ready",
                    vec![
                        arg(&meta.game_version),
                        arg(catalog::format_local_timestamp(meta.generated_at)),
                    ],
                ),
                catalog::CatalogStatus::Missing
                | catalog::CatalogStatus::Invalid
                | catalog::CatalogStatus::CatalogTooOld { .. } => {
                    i18n::tr(state, "catalog.missing")
                }
                catalog::CatalogStatus::ExeTooOld(_) => String::new(),
            },
        }
    };

    let (app_update_note, app_update_note_warn) =
        if !matches!(app_updater.activity, app_update::Activity::Idle) {
            (String::new(), false)
        } else {
            match app_updater.feedback {
                app_update::Feedback::None => (String::new(), false),
                app_update::Feedback::UpToDate => (i18n::tr(state, "app_update.up_to_date"), false),
                app_update::Feedback::Available(latest) => (
                    i18n::tr_with(state, "app_update.available", vec![arg(latest)]),
                    false,
                ),
                app_update::Feedback::CheckFailed => {
                    (i18n::tr(state, "app_update.check_failed"), true)
                }
                app_update::Feedback::InstallFailed => {
                    (i18n::tr(state, "app_update.install_failed"), true)
                }
            }
        };

    let mut view = View {
        page: mw.page,
        mode: scan.mode,
        result_mode: mode_outcome.map_or(scan.mode, |last| last.mode),
        phase: scan.phase,
        stage: scan.progress.stage,
        category: if scan.progress.category.is_empty() {
            String::new()
        } else {
            category_label(state, &scan.progress.category)
        },
        completed_categories: scan.progress.completed_categories,
        planned_categories: scan.progress.planned_categories,
        category_count: scan.progress.category_count,
        message: if scan.phase == scan::Phase::Failed {
            i18n::tr_user_error(state, &scan.message)
        } else {
            String::new()
        },
        notice: i18n::tr_user_error(state, &mw.notice),
        warning: String::new(),
        theme: settings.values.theme.clone(),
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
            stop_key_text
        },
        recording_stop_key: mw.recording_stop_key,
        debug_diagnostics: settings.values.debug_diagnostics,
        always_on_top: settings.values.always_on_top,
        hotkey_available: scan.hotkey_available,
        focused: mw.focused,
        summary_count: 0,
        total: 0,
        owned: 0,
        courses_stages: 0,
        elapsed: 0,
        completed_seconds: 0.0,
        has_success: mode_outcome.is_some(),
        diagnostic: !scan.diagnostic.as_os_str().is_empty(),
        mode_ready: res.ready_flags(),
        ready_collection_count: res.ready_collection_count(),
        copied_bundle: mw.copied == CopiedTarget::Bundle,
        game_running,
        catalog_status: mw.catalog_status.clone(),
        catalog_checking: updater.checking,
        catalog_status_note,
        catalog_action_label,
        exe_update_required,
        app_update_available: app_updater.available,
        app_update_checking: matches!(app_updater.activity, app_update::Activity::Checking { .. }),
        app_updating: matches!(app_updater.activity, app_update::Activity::Updating { .. }),
        app_update_percent: match app_updater.activity {
            app_update::Activity::Updating { percent } => percent,
            _ => 0,
        },
        app_update_note,
        app_update_note_warn,
    };

    if matches!(scan.phase, scan::Phase::Running | scan::Phase::Stopping)
        && let Some(started) = scan.started
    {
        view.elapsed = started.elapsed().as_secs() as i64;
    }

    if let Some(last) = mode_outcome {
        view.warning = i18n::tr_user_error(state, &last.warning);
        view.completed_seconds = last.elapsed_seconds;
        view.summary_count = last.summaries.len() as i32;
        for summary in &last.summaries {
            view.total += summary.count;
            view.owned += summary.owned;
        }
        if view.total == 0 {
            match &last.export {
                result::ExportData::Sketches(items) => {
                    view.owned = items.len() as i32;
                    view.total = items.len() as i32;
                }
                result::ExportData::Levels(map) => {
                    view.owned = map.values().filter(|&&lvl| lvl > 0).count() as i32;
                    view.total = map.len() as i32;
                }
                result::ExportData::Courses(map) => {
                    view.owned = map.len() as i32;
                    view.courses_stages = map.values().map(|&v| i32::from(v)).sum();
                }
                result::ExportData::Readables(items) => {
                    view.owned = items.len() as i32;
                    view.total = items.len() as i32;
                }
                result::ExportData::Records(items) => {
                    view.owned = items.len() as i32;
                    view.total = items.len() as i32;
                }
                _ => {}
            }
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
    let title = to_wide(&i18n::tr(state, "app.name"));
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
    {
        let mw = state.main_window.borrow();
        if mw.closing || (id == Action::Settings && mw.page == Page::Settings) {
            return;
        }
    }
    if id != Action::StopKey {
        cancel_stop_key_recording(state);
    }

    match id {
        Action::ToggleAlwaysOnTop => {
            let hwnd = state.main_window.borrow().hwnd;
            let enabled = !state.settings.borrow().values.always_on_top;
            let order = if enabled {
                HWND_TOPMOST
            } else {
                HWND_NOTOPMOST
            };
            if let Err(err) = unsafe {
                SetWindowPos(
                    hwnd,
                    Some(order),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                )
            } {
                notify(
                    state,
                    with_detail(
                        error("error.settings.always_on_top"),
                        format!("SetWindowPos: {err}"),
                    ),
                );
                return;
            }
            state.settings.borrow_mut().values.always_on_top = enabled;
            settings::save(state);
        }
        Action::Minimize => {
            let hwnd = state.main_window.borrow().hwnd;
            let _ = unsafe { ShowWindow(hwnd, SW_MINIMIZE) };
            return;
        }
        Action::Close => {
            close(state);
            return;
        }
        Action::Primary => {
            if scan::running(state) {
                scan::stop(state);
            } else {
                scan::start(state);
            }
        }
        Action::Secondary => {
            scan::start(state);
        }
        Action::CopyBundle => {
            result::copy_bundle(state);
        }
        Action::SaveBundle => {
            result::save_bundle(state);
        }
        Action::ClearMode => {
            let mode = state.scan.borrow().mode;
            result::clear_mode(state, mode);
        }
        Action::ClearAllCollections => {
            result::clear_all_collections(state);
        }
        Action::Settings => {
            state.main_window.borrow_mut().page = Page::Settings;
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
        Action::SetTheme(choice) => {
            if let Err(err) = settings::set_theme(state, choice.as_str()) {
                failed(state, err);
                return;
            }
        }
        Action::Language => {
            settings::toggle_language(state);
        }
        Action::Website => {
            settings::open_website(state);
        }
        Action::Repository => {
            settings::open_repository(state);
        }
        Action::ReportIssue => {
            settings::open_issues(state);
        }
        Action::StopKey if !scan::running(state) => {
            let mut mw = state.main_window.borrow_mut();
            mw.recording_stop_key = true;
            mw.stop_key_candidate = 0;
        }
        Action::DebugDiagnostics => {
            settings::toggle_debug_diagnostics(state);
        }
        Action::RefreshCatalog if !scan::running(state) && !app_update::is_updating(state) => {
            catalog::update::start_force(state);
        }
        Action::InstallAppUpdate if !scan::running(state) => {
            app_update::start_install(state);
        }
        Action::CheckAppUpdate if !scan::running(state) => {
            app_update::start_manual_check(state);
        }
        _ => {}
    }

    if matches!(id, Action::Settings | Action::Details | Action::Back) {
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

fn desired_taskbar_progress(state: &AppState) -> (TBPFLAG, Option<u8>) {
    if scan::running(state) {
        (TBPF_INDETERMINATE, None)
    } else {
        match state.app_update.borrow().activity {
            app_update::Activity::Updating { percent: 0 } => (TBPF_INDETERMINATE, None),
            app_update::Activity::Updating { percent } => (TBPF_NORMAL, Some(percent)),
            _ => (TBPF_NOPROGRESS, None),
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
            let (progress, value) = desired_taskbar_progress(state);
            if let Some(tb) = taskbar
                && unsafe { tb.HrInit() }.is_ok()
            {
                if progress != TBPF_NOPROGRESS {
                    let _ = unsafe { tb.SetProgressState(hwnd, progress) };
                    if let Some(pct) = value {
                        let _ = unsafe { tb.SetProgressValue(hwnd, pct as u64, 100) };
                    }
                }
                let mut mw = state.main_window.borrow_mut();
                mw.taskbar = Some(tb);
                mw.taskbar_progress = progress;
                mw.taskbar_progress_value = value;
                return LRESULT(0);
            }
            state.main_window.borrow_mut().taskbar = None;
            return LRESULT(0);
        }
    }

    match message {
        WM_NCCALCSIZE => {
            // Remove the OS caption bar so DirectComposition owns the full window surface.
            if wparam.0 != 0 {
                LRESULT(0)
            } else {
                unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
            }
        }
        WM_NCHITTEST => {
            let mut pt = POINT {
                x: (lparam.0 & 0xFFFF) as i16 as i32,
                y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
            };
            if unsafe { ScreenToClient(hwnd, &mut pt) }.as_bool() {
                let mw = state.main_window.borrow();
                let scale = 96.0 / mw.dpi as f32;
                let lx = pt.x as f32 * scale;
                let ly = pt.y as f32 * scale;
                if (0.0..TITLEBAR_HEIGHT).contains(&ly) && !mw.layout.is_titlebar_button(lx, ly) {
                    return LRESULT(HTCAPTION as isize);
                }
            }
            LRESULT(HTCLIENT as isize)
        }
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
            let active = (wparam.0 & 0xFFFF) as u32 != WA_INACTIVE;
            let (should_cancel, redraw) = {
                let mut mw = state.main_window.borrow_mut();
                let redraw = mw.active != active && mw.acrylic.visible;
                mw.active = active;
                mw.redraw |= redraw;
                (
                    !mw.closing && !active && mw.composition.target.is_some(),
                    redraw,
                )
            };
            if redraw {
                let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
            }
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
            } else if active && !state.main_window.borrow().closing {
                refresh_catalog_status(state);
                catalog::update::start_auto(state);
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
                    let available: Vec<Action> = mw
                        .buttons
                        .buttons
                        .iter()
                        .filter(|b| b.spec.enabled)
                        .map(|b| b.spec.action)
                        .collect();
                    if available.is_empty() {
                        false
                    } else {
                        let current_idx = available.iter().position(|&a| a == mw.focused);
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
                        mw.focused = available[next_idx];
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
            let painted = {
                let _paint = composition::begin_paint(hwnd);
                let should_paint = {
                    let mw = state.main_window.borrow();
                    !mw.graphics_failed && (mw.redraw || mw.repaint_buttons)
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
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let scrolled = {
                let mut mw = state.main_window.borrow_mut();
                mw.wheel_delta += delta;
                let steps = mw.wheel_delta / WHEEL_DELTA as i32;
                mw.wheel_delta %= WHEEL_DELTA as i32;
                let previous = mw.scroll_y;
                let max_scroll = mw.layout.max_scroll();
                mw.scroll_y = (previous - steps as f32 * 54.0).clamp(0.0, max_scroll);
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
            let Some(info) = (unsafe { (lparam.0 as *mut MINMAXINFO).as_mut() }) else {
                return LRESULT(0);
            };
            let dpi = state.main_window.borrow().dpi;
            let (mut w, mut h) = window_size_for_dpi(dpi);
            let mut monitor = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
            if unsafe { GetMonitorInfoW(hmon, &mut monitor) }.as_bool() {
                w = w.min(monitor.rcWork.right - monitor.rcWork.left);
                h = h.min(monitor.rcWork.bottom - monitor.rcWork.top);
            }
            info.ptMinTrackSize.x = w;
            info.ptMinTrackSize.y = h;
            info.ptMaxTrackSize.x = w;
            info.ptMaxTrackSize.y = h;
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let Some(suggested) = (unsafe { (lparam.0 as *const RECT).as_ref() }) else {
                return LRESULT(0);
            };
            let new_dpi = ((wparam.0 >> 16) & 0xFFFF) as u32;
            state.main_window.borrow_mut().dpi = new_dpi;
            let (w, h) = window_size_for_dpi(new_dpi);
            let _ = unsafe {
                SetWindowPos(
                    hwnd,
                    None,
                    suggested.left,
                    suggested.top,
                    w,
                    h,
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
        CATALOG_UPDATE => {
            catalog::update::consume(state);
            LRESULT(0)
        }
        APP_UPDATE => {
            app_update::consume(state);
            LRESULT(0)
        }
        WM_TIMER => {
            expire_feedback(state);
            let active_or_joining = scan::running(state) || state.scan.borrow().worker.is_some();
            if active_or_joining {
                scan::consume_updates(state);
            } else {
                let (game_valid, should_probe) = {
                    let mw = state.main_window.borrow();
                    let win = state.window.borrow();
                    let phase = state.scan.borrow().phase;
                    let valid = win
                        .game
                        .is_some_and(|h| unsafe { IsWindow(Some(h)) }.as_bool());
                    let probe = mw.page == Page::Main
                        && phase == scan::Phase::Ready
                        && !valid
                        && mw
                            .last_auto_probe
                            .is_none_or(|last| last.elapsed() >= Duration::from_secs(2));
                    (valid, probe)
                };
                if !game_valid {
                    state.window.borrow_mut().game = None;
                }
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
            let mut mw = state.main_window.borrow_mut();
            mw.composition = composition::Host::default();
            mw.acrylic.detach();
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
                error("error.unexpected")
            } else {
                with_detail(error("error.unexpected"), detail)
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
    let status = catalog::inspect_metadata();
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
        state.catalog_update.borrow_mut().feedback = catalog::update::Feedback::None;
        refresh(state);
    }
}

pub fn update_theme(state: &AppState) -> Result<(), Error> {
    theme::refresh(state)?;
    let colors = theme::resolve(state);

    let main_hwnd = state.main_window.borrow().hwnd;
    backdrop::apply(main_hwnd, &colors, false);

    let status_hwnd = state.status_window.borrow().hwnd;
    if !status_hwnd.0.is_null() {
        backdrop::apply(status_hwnd, &colors, true);
    }

    {
        let mut mw = state.main_window.borrow_mut();
        mw.acrylic.apply_theme(&colors);
        mw.redraw = true;
        mw.repaint_buttons = true;
    }
    {
        let mut sw = state.status_window.borrow_mut();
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

    let (taskbar_progress, taskbar_value) = desired_taskbar_progress(state);
    let taskbar_update = {
        let mw = state.main_window.borrow();
        if taskbar_progress != mw.taskbar_progress || taskbar_value != mw.taskbar_progress_value {
            mw.taskbar.clone()
        } else {
            None
        }
    };
    if let Some(tb) = taskbar_update {
        let _ = unsafe { tb.SetProgressState(hwnd, taskbar_progress) };
        if let Some(pct) = taskbar_value {
            let _ = unsafe { tb.SetProgressValue(hwnd, pct as u64, 100) };
        }
        let mut mw = state.main_window.borrow_mut();
        mw.taskbar_progress = taskbar_progress;
        mw.taskbar_progress_value = taskbar_value;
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
                || mw.view.recording_stop_key != next.recording_stop_key
                || mw.view.has_success != next.has_success
                || mw.view.diagnostic != next.diagnostic
                || mw.view.warning != next.warning
                || (!next.warning.is_empty()
                    && mw.view.notice.is_empty() != next.notice.is_empty())
                || mw.view.summary_count != next.summary_count
                || mw.view.ready_collection_count != next.ready_collection_count
                || mw.view.language_label != next.language_label
                || mw.view.app_update_available.is_some() != next.app_update_available.is_some()
                || mw.view.app_updating != next.app_updating
                || mw.view.app_update_checking != next.app_update_checking;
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
    let instance = unsafe { GetModuleHandleW(None) }
        .map_err(|_| with_detail(error("error.unexpected"), "GetModuleHandleW"))?;

    // Destroying a window does not unregister its process-wide class.
    static CLASS_REGISTRATION: OnceLock<Result<(), u32>> = OnceLock::new();
    if let Err(code) = CLASS_REGISTRATION.get_or_init(|| {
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
            return Err(unsafe { GetLastError().0 });
        }
        Ok(())
    }) {
        return Err(with_detail(
            error("error.unexpected"),
            format!("RegisterClassExW(main): {code}"),
        ));
    }

    let dpi = unsafe { GetDpiForSystem() };
    let (mut width, mut height) = window_size_for_dpi(dpi);

    let mut monitor = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let hmon = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
    if unsafe { GetMonitorInfoW(hmon, &mut monitor) }.as_bool() {
        width = width.min(monitor.rcWork.right - monitor.rcWork.left - 32);
        height = height.min(monitor.rcWork.bottom - monitor.rcWork.top - 32);
    }

    let title = to_wide(&i18n::tr(state, "app.name"));
    let mut ex_style = WS_EX_NOREDIRECTIONBITMAP;
    if state.settings.borrow().values.always_on_top {
        ex_style |= WS_EX_TOPMOST;
    }
    let hwnd = unsafe {
        CreateWindowExW(
            ex_style,
            CLASS_NAME,
            PCWSTR(title.as_ptr()),
            FIXED_WINDOW_STYLE,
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
        with_detail(
            error("error.unexpected"),
            format!("CreateWindowExW(main): {code}"),
        )
    })?;

    if unsafe { ChangeWindowMessageFilterEx(hwnd, ACTIVATE_INSTANCE, MSGFLT_ALLOW, None) }.is_err()
    {
        let code = unsafe { GetLastError().0 };
        return Err(with_detail(
            error("error.unexpected"),
            format!("ChangeWindowMessageFilterEx: {code}"),
        ));
    }

    // Trigger WM_NCCALCSIZE before initial show so the custom titlebar covers the full window.
    let _ = unsafe {
        SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        )
    };

    let acrylic = backdrop::Acrylic::new(hwnd);
    let catalog_status = catalog::inspect_metadata();
    {
        let mut mw = state.main_window.borrow_mut();
        mw.acrylic = acrylic;
        mw.catalog_status = catalog_status;
    }
    update_theme(state)?;
    layout::update(state);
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
            error("error.unexpected"),
            format!("PostMessageW(activate): {code}"),
        ));
    }
    Ok(())
}

pub fn show(state: &AppState) {
    let hwnd = state.main_window.borrow().hwnd;
    if hwnd.0.is_null() {
        return;
    }
    let cmd = if unsafe { IsIconic(hwnd) }.as_bool() {
        SW_RESTORE
    } else {
        SW_SHOW
    };
    let _ = unsafe { ShowWindow(hwnd, cmd) };
    // Lift above the game window even when Windows foreground lock blocks focus transfer.
    let _ = unsafe {
        SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        )
    };
    if !state.settings.borrow().values.always_on_top {
        let _ = unsafe {
            SetWindowPos(
                hwnd,
                Some(HWND_NOTOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            )
        };
    }
    let _ = unsafe { SetForegroundWindow(hwnd) };
    refresh(state);
}

pub fn update_language(state: &AppState) {
    let main_hwnd = state.main_window.borrow().hwnd;
    let status_hwnd = state.status_window.borrow().hwnd;

    let main_title = to_wide(&i18n::tr(state, "app.name"));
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
        mw.copied = CopiedTarget::None;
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
    let acrylic = std::mem::take(&mut state.main_window.borrow_mut().acrylic);
    acrylic.shutdown();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::button::ThemeChoice;
    use crate::utils::apartment::Apartment;
    use windows::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetWindowRect, SW_SHOWNOACTIVATE, SendMessageW, WindowFromPoint,
    };

    fn pack_point(x: i32, y: i32) -> LPARAM {
        LPARAM(((y as u16 as usize) << 16 | (x as u16 as usize)) as isize)
    }

    #[test]
    fn category_label_resolves_known_and_future_ids() {
        let state = AppState::default();

        i18n::set_language(&state, Language::ZhCn);
        assert_eq!(category_label(&state, "course_ach_5"), "西西亚之歌");
        assert_eq!(category_label(&state, "course_ach_6"), "课题 #6");
        assert_eq!(category_label(&state, "readable_prov_1"), "心愿原野");
        assert_eq!(category_label(&state, "readable_prov_6"), "阅读物 #6");
        assert_eq!(
            category_label(&state, "record_album_1064879083"),
            "心愿狂欢派对"
        );
        assert_eq!(category_label(&state, "record_album_9999999999"), "唱片");

        i18n::set_language(&state, Language::EnUs);
        assert_eq!(category_label(&state, "course_ach_5"), "Spirit of Cicia");
        assert_eq!(category_label(&state, "course_ach_6"), "Courses #6");
        assert_eq!(category_label(&state, "readable_prov_1"), "Wishfield");
        assert_eq!(category_label(&state, "readable_prov_6"), "Readables #6");
        assert_eq!(
            category_label(&state, "record_album_1064879083"),
            "Wish Carnival Party"
        );
        assert_eq!(
            category_label(&state, "record_album_9999999999"),
            "Record Album"
        );
    }

    #[test]
    fn dropping_state_detaches_and_destroys_live_window() {
        let _apartment = Apartment::init_sta().expect("WinRT STA init");
        let state = Box::new(AppState::default());
        theme::initialize(&state).expect("theme init");
        composition::initialize(&state).expect("comp init");
        create(&state).expect("main window create");
        let hwnd = state.main_window.borrow().hwnd;
        assert!(unsafe { IsWindow(Some(hwnd)) }.as_bool());

        // The fallback destructor must release both composition targets before leaving the STA.
        drop(state);
        assert!(!unsafe { IsWindow(Some(hwnd)) }.as_bool());
    }

    #[test]
    fn always_on_top_restores_and_toggles_window_style() {
        let _apartment = Apartment::init_sta().expect("WinRT STA init");
        let state = Box::new(AppState::default());
        state.settings.borrow_mut().values.always_on_top = true;
        theme::initialize(&state).expect("theme init");
        composition::initialize(&state).expect("comp init");
        create(&state).expect("main window create");
        let hwnd = state.main_window.borrow().hwnd;
        let topmost =
            || unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0 };
        assert!(topmost());
        for expected in [false, true] {
            command(&state, Action::ToggleAlwaysOnTop);
            assert_eq!(topmost(), expected);
            assert_eq!(state.settings.borrow().values.always_on_top, expected);
            assert_eq!(state.main_window.borrow().view.always_on_top, expected);
        }
    }

    #[test]
    fn settings_click_and_repaint_do_not_panic_on_reentrancy() {
        let _apartment = Apartment::init_sta().expect("WinRT STA init");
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

        // Verify WM_NCHITTEST returns HTCAPTION on titlebar drag area and HTCLIENT on body.
        let mut rect = RECT::default();
        assert!(unsafe { GetWindowRect(hwnd, &mut rect) }.is_ok());
        let title_drag = POINT {
            x: rect.left + 80,
            y: rect.top + 16,
        };
        let hit_title = unsafe {
            SendMessageW(
                hwnd,
                WM_NCHITTEST,
                Some(WPARAM(0)),
                Some(pack_point(title_drag.x, title_drag.y)),
            )
        };
        assert_eq!(hit_title.0, HTCAPTION as isize);

        let center = POINT {
            x: (rect.left + rect.right) / 2,
            y: (rect.top + rect.bottom) / 2,
        };
        let _ = unsafe { WindowFromPoint(center) };
        let hit_body = unsafe {
            SendMessageW(
                hwnd,
                WM_NCHITTEST,
                Some(WPARAM(0)),
                Some(pack_point(center.x, center.y)),
            )
        };
        assert_eq!(hit_body.0, HTCLIENT as isize);

        // Click the titlebar Settings icon via real pointer messages.
        let (sx, sy, gear_bounds) = {
            let mw = state.main_window.borrow();
            let scale = mw.dpi as f32 / 96.0;
            let b = mw.layout.title_settings;
            (
                ((b.left + b.right) * 0.5 * scale) as i32,
                ((b.top + b.bottom) * 0.5 * scale) as i32,
                (b.left, b.top, b.right, b.bottom),
            )
        };
        let lparam = pack_point(sx, sy);
        unsafe {
            SendMessageW(hwnd, WM_MOUSEMOVE, Some(WPARAM(0)), Some(lparam));
            SendMessageW(hwnd, WM_LBUTTONDOWN, Some(WPARAM(0)), Some(lparam));
            SendMessageW(hwnd, WM_LBUTTONUP, Some(WPARAM(0)), Some(lparam));
        }
        assert_eq!(state.main_window.borrow().page, Page::Settings);

        // Clicking the retained gear stays on Settings and cancels any in-progress recording.
        command(&state, Action::StopKey);
        assert!(state.main_window.borrow().recording_stop_key);
        unsafe {
            SendMessageW(hwnd, WM_MOUSEMOVE, Some(WPARAM(0)), Some(lparam));
            SendMessageW(hwnd, WM_LBUTTONDOWN, Some(WPARAM(0)), Some(lparam));
            SendMessageW(hwnd, WM_LBUTTONUP, Some(WPARAM(0)), Some(lparam));
        }
        {
            let mw = state.main_window.borrow();
            assert_eq!(mw.page, Page::Settings);
            assert!(!mw.recording_stop_key);
            let gear = mw
                .buttons
                .buttons
                .iter()
                .find(|b| b.spec.action == Action::Settings)
                .expect("retained titlebar gear");
            let b = gear.spec.bounds;
            assert_eq!((b.left, b.top, b.right, b.bottom), gear_bounds);
            assert!(gear.spec.enabled);
            let back = mw
                .buttons
                .buttons
                .iter()
                .find(|b| b.spec.action == Action::Back)
                .expect("settings back button");
            assert!(back.spec.label.is_empty());
            let b = back.spec.bounds;
            assert_eq!((b.right - b.left, b.bottom - b.top), (32.0, 32.0));
            let first_row = mw.layout.settings_rows[0];
            assert_eq!(b.left, first_row.left);
            assert_eq!(mw.layout.subpage_meta.right, first_row.right);
        }

        // Switch theme via the 3-segment action.
        command(&state, Action::SetTheme(ThemeChoice::Dark));
        assert_eq!(state.settings.borrow().values.theme, "dark");
        assert!(!state.main_window.borrow().graphics_failed);

        // Click Back button to return to Main page and repaint.
        let (bx, by) = {
            let mw = state.main_window.borrow();
            let scale = mw.dpi as f32 / 96.0;
            let b = mw.layout.back;
            (
                ((b.left + b.right) * 0.5 * scale) as i32,
                ((b.top + b.bottom) * 0.5 * scale) as i32,
            )
        };
        let back_lparam = pack_point(bx, by);
        unsafe {
            SendMessageW(hwnd, WM_MOUSEMOVE, Some(WPARAM(0)), Some(back_lparam));
            SendMessageW(hwnd, WM_LBUTTONDOWN, Some(WPARAM(0)), Some(back_lparam));
            SendMessageW(hwnd, WM_LBUTTONUP, Some(WPARAM(0)), Some(back_lparam));
            SendMessageW(hwnd, WM_PAINT, Some(WPARAM(0)), Some(LPARAM(0)));
        }
        assert_eq!(state.main_window.borrow().page, Page::Main);
        assert!(!state.main_window.borrow().graphics_failed);
        assert!(!state.main_window.borrow().closing);

        // Test switching through all 6 scan modes cleanly on the Main page.
        for idx in [1usize, 2, 3, 4, 5, 0] {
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
            let expected = scan::ScanMode::ALL[idx];
            assert_eq!(state.scan.borrow().mode, expected);
            assert!(!state.main_window.borrow().graphics_failed);
        }

        // Verify per-tab state persistence and unified staging count across tab switches.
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
        assert_eq!(state.main_window.borrow().view.ready_collection_count, 1);

        command(&state, Action::SelectMode(scan::ScanMode::Sketches));
        assert_eq!(
            state.main_window.borrow().view.mode,
            scan::ScanMode::Sketches
        );
        assert_eq!(state.main_window.borrow().view.phase, scan::Phase::Ready);
        assert!(!state.main_window.borrow().view.has_success);
        assert_eq!(state.main_window.borrow().view.ready_collection_count, 1);
        unsafe { SendMessageW(hwnd, WM_PAINT, Some(WPARAM(0)), Some(LPARAM(0))) };
        assert!(!state.main_window.borrow().graphics_failed);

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

        command(&state, Action::ClearMode);
        assert_eq!(state.main_window.borrow().view.phase, scan::Phase::Ready);
        assert_eq!(state.main_window.borrow().view.ready_collection_count, 0);

        // Verify the titlebar Update button is driven exclusively by app_update availability.
        state.main_window.borrow_mut().catalog_status =
            catalog::CatalogStatus::Ready(catalog::CatalogMetadata {
                game_version: "3.0.1".to_string(),
                generated_at: 1_796_701_500,
                ..Default::default()
            });
        state.catalog_update.borrow_mut().pending_exe_update =
            Some(catalog::ExeUpdateRequirement {
                min_version: AppVersion::new(0, 4, 0),
                game_version: "3.1.0".to_string(),
            });
        refresh(&state);
        assert_eq!(state.main_window.borrow().layout.title_update.right, 0.0);
        unsafe { SendMessageW(hwnd, WM_PAINT, Some(WPARAM(0)), Some(LPARAM(0))) };
        assert!(!state.main_window.borrow().graphics_failed);

        state.app_update.borrow_mut().available = Some(AppVersion::new(0, 4, 0));
        refresh(&state);
        assert!(
            state.main_window.borrow().layout.title_update.right
                > state.main_window.borrow().layout.title_update.left
        );
        unsafe { SendMessageW(hwnd, WM_PAINT, Some(WPARAM(0)), Some(LPARAM(0))) };
        assert!(!state.main_window.borrow().graphics_failed);

        // Null lparam pointers on WM_GETMINMAXINFO / WM_DPICHANGED must not dereference.
        unsafe {
            SendMessageW(hwnd, WM_GETMINMAXINFO, Some(WPARAM(0)), Some(LPARAM(0)));
            SendMessageW(hwnd, WM_DPICHANGED, Some(WPARAM(0)), Some(LPARAM(0)));
        }

        theme::shutdown(&state);
        destroy(&state);
    }
}
