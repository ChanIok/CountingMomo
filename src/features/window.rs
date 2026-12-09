use std::ffi::OsString;
use std::mem::size_of;
use std::os::windows::ffi::OsStringExt;
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    GetLastError, HWND, LPARAM, POINT, RECT, SetLastError, WIN32_ERROR,
};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, IntersectRect,
    MONITOR_DEFAULTTONULL, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP,
    MAPVK_VK_TO_VSC, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_WHEEL, MOUSEINPUT,
    MapVirtualKeyW, SendInput, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GA_ROOT, GW_OWNER, GWL_EXSTYLE, GWL_STYLE, GetAncestor, GetClientRect,
    GetForegroundWindow, GetWindow, GetWindowLongPtrW, GetWindowPlacement, GetWindowRect,
    GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, IsZoomed, SW_RESTORE,
    SWP_ASYNCWINDOWPOS, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SetCursorPos, SetForegroundWindow, SetWindowLongPtrW, SetWindowPlacement, SetWindowPos,
    ShowWindowAsync, WHEEL_DELTA, WINDOWPLACEMENT, WS_OVERLAPPEDWINDOW, WS_POPUP, WindowFromPoint,
};
use windows::core::{BOOL, Owned};

use crate::core::{Error, error, with_detail};
use crate::features::scan::{BoxRect, ScanControl, control};

pub const GAME_EXECUTABLE: &str = "X6Game-Win64-Shipping.exe";
pub const MAX_WHEEL_NOTCHES: i32 = (i16::MAX as i32) / (WHEEL_DELTA as i32);

#[derive(Debug, Clone, Copy, Default)]
pub struct Geometry {
    pub width: i32,
    pub height: i32,
    pub origin: POINT,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Target {
    pub hwnd: HWND,
    pub pid: u32,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, Copy)]
pub struct SavedWindow {
    pub hwnd: HWND,
    pub pid: u32,
    pub style: isize,
    pub ex_style: isize,
    pub placement: WINDOWPLACEMENT,
}

// Win32 HWND/WINDOWPLACEMENT values are plain kernel/user handles and POD structs.
unsafe impl Send for SavedWindow {}

#[derive(Default)]
pub struct State {
    pub game: Option<HWND>,
    pub original: Option<SavedWindow>,
}

fn win_op_error(operation: &str) -> Error {
    let code = unsafe { GetLastError().0 };
    with_detail(
        error("error.window.control_failed"),
        format!("{operation}: Win32={code}"),
    )
}

struct ProcessEntry {
    pid: u32,
    exe: String,
}

fn list_processes() -> Vec<ProcessEntry> {
    let mut result = Vec::new();
    let Ok(snapshot) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return result;
    };
    let snapshot = unsafe { Owned::new(snapshot) };

    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };

    if unsafe { Process32FirstW(*snapshot, &mut entry) }.is_ok() {
        loop {
            let end = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let exe = OsString::from_wide(&entry.szExeFile[..end])
                .to_string_lossy()
                .into_owned();
            result.push(ProcessEntry {
                pid: entry.th32ProcessID,
                exe,
            });
            if unsafe { Process32NextW(*snapshot, &mut entry) }.is_err() {
                break;
            }
        }
    }

    result
}

pub fn restore(original: &mut Option<SavedWindow>) -> Result<(), Error> {
    let Some(saved) = *original else {
        return Ok(());
    };

    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(saved.hwnd, Some(&mut pid)) };
    if !unsafe { IsWindow(Some(saved.hwnd)) }.as_bool() || pid != saved.pid {
        *original = None;
        return Ok(());
    }

    unsafe { SetLastError(WIN32_ERROR(0)) };
    if unsafe { SetWindowLongPtrW(saved.hwnd, GWL_STYLE, saved.style) } == 0
        && unsafe { GetLastError().0 } != 0
    {
        return Err(win_op_error("restore_style"));
    }

    unsafe { SetLastError(WIN32_ERROR(0)) };
    if unsafe { SetWindowLongPtrW(saved.hwnd, GWL_EXSTYLE, saved.ex_style) } == 0
        && unsafe { GetLastError().0 } != 0
    {
        return Err(win_op_error("restore_ex_style"));
    }

    let positioned = unsafe {
        SetWindowPos(
            saved.hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
        )
    }
    .is_ok()
        && unsafe { SetWindowPlacement(saved.hwnd, &saved.placement) }.is_ok();
    if !positioned {
        return Err(win_op_error("restore_position"));
    }

    *original = None;
    Ok(())
}

struct WindowLookup<'a> {
    pids: &'a [u32],
    hwnd: Option<HWND>,
    area: i64,
}

unsafe extern "system" fn enum_windows_proc(hwnd: HWND, data: LPARAM) -> BOOL {
    let Some(lookup) = (unsafe { (data.0 as *mut WindowLookup<'_>).as_mut() }) else {
        return BOOL(0);
    };
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if !lookup.pids.contains(&pid) {
        return BOOL(1);
    }
    if !unsafe { IsWindowVisible(hwnd) }.as_bool()
        || unsafe { GetWindow(hwnd, GW_OWNER) }.is_ok_and(|owner| !owner.0.is_null())
    {
        return BOOL(1);
    }

    let mut rect = RECT::default();
    if unsafe { IsIconic(hwnd) }.as_bool() {
        let mut placement = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        if unsafe { GetWindowPlacement(hwnd, &mut placement) }.is_err() {
            return BOOL(1);
        }
        rect = placement.rcNormalPosition;
    } else if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
        return BOOL(1);
    }

    let area = (i64::from(rect.right) - i64::from(rect.left))
        * (i64::from(rect.bottom) - i64::from(rect.top));
    if area > lookup.area {
        lookup.area = area;
        lookup.hwnd = Some(hwnd);
    }
    BOOL(1)
}

pub fn find(explicit_handle: Option<HWND>, exe: &str) -> Result<HWND, Error> {
    if let Some(hwnd) = explicit_handle {
        if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            return Err(with_detail(
                error("error.game.not_running"),
                "invalid_handle",
            ));
        }
        return Ok(hwnd);
    }

    let wanted = exe.to_ascii_lowercase();
    if wanted.is_empty() {
        return Err(with_detail(error("error.unexpected"), "empty_process_name"));
    }

    let pids: Vec<u32> = list_processes()
        .into_iter()
        .filter(|p| p.exe.to_ascii_lowercase() == wanted)
        .map(|p| p.pid)
        .collect();
    if pids.is_empty() {
        return Err(with_detail(
            error("error.game.not_running"),
            format!("process_not_found: {exe}"),
        ));
    }

    let mut lookup = WindowLookup {
        pids: &pids,
        hwnd: None,
        area: 0,
    };
    let _ = unsafe {
        EnumWindows(
            Some(enum_windows_proc),
            LPARAM(&mut lookup as *mut _ as isize),
        )
    };

    lookup.hwnd.ok_or_else(|| {
        with_detail(
            error("error.game.not_running"),
            format!("no_main_window: {exe}"),
        )
    })
}

pub fn geometry(hwnd: HWND) -> Result<Geometry, Error> {
    if !unsafe { IsWindow(Some(hwnd)) }.as_bool() || unsafe { IsIconic(hwnd) }.as_bool() {
        return Err(with_detail(
            error("error.game.not_running"),
            "window_unavailable",
        ));
    }
    let mut client_rect = RECT::default();
    let mut origin = POINT::default();
    if unsafe { GetClientRect(hwnd, &mut client_rect) }.is_err()
        || !unsafe { ClientToScreen(hwnd, &mut origin) }.as_bool()
    {
        return Err(win_op_error("read_client"));
    }
    Ok(Geometry {
        width: client_rect.right,
        height: client_rect.bottom,
        origin,
    })
}

pub fn prepare(
    ctrl: &ScanControl,
    original: &mut Option<SavedWindow>,
    hwnd: HWND,
    width: i32,
    height: i32,
    timeout: f64,
) -> Result<Target, Error> {
    if control::stop_requested(ctrl) {
        return Err(error("scan.stopped"));
    }

    if original.is_none() {
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };

        unsafe { SetLastError(WIN32_ERROR(0)) };
        let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) };
        if style == 0 && unsafe { GetLastError().0 } != 0 {
            return Err(win_op_error("save_style"));
        }

        unsafe { SetLastError(WIN32_ERROR(0)) };
        let ex_style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
        if ex_style == 0 && unsafe { GetLastError().0 } != 0 {
            return Err(win_op_error("save_ex_style"));
        }

        let mut placement = WINDOWPLACEMENT {
            length: size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        if pid == 0 || unsafe { GetWindowPlacement(hwnd, &mut placement) }.is_err() {
            return Err(win_op_error("save_position"));
        }

        *original = Some(SavedWindow {
            hwnd,
            pid,
            style,
            ex_style,
            placement,
        });
    }

    let deadline = Instant::now() + Duration::from_secs_f64(timeout);
    if unsafe { IsIconic(hwnd) }.as_bool() || unsafe { IsZoomed(hwnd) }.as_bool() {
        let _ = unsafe { ShowWindowAsync(hwnd, SW_RESTORE) };
    }
    while unsafe { IsIconic(hwnd) }.as_bool() || unsafe { IsZoomed(hwnd) }.as_bool() {
        if control::stop_requested(ctrl) {
            return Err(error("scan.stopped"));
        }
        if Instant::now() >= deadline {
            return Err(with_detail(
                error("error.window.control_failed"),
                "restore_timeout",
            ));
        }
        thread::sleep(Duration::from_millis(30));
    }

    let mut monitor = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let hmon = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
    if !unsafe { GetMonitorInfoW(hmon, &mut monitor) }.as_bool() {
        return Err(win_op_error("read_monitor"));
    }
    let x = monitor.rcMonitor.left + (monitor.rcMonitor.right - monitor.rcMonitor.left - width) / 2;
    let y = monitor.rcMonitor.top;

    unsafe { SetLastError(WIN32_ERROR(0)) };
    let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) };
    if style == 0 && unsafe { GetLastError().0 } != 0 {
        return Err(win_op_error("read_style"));
    }

    let borderless = (style & !(WS_OVERLAPPEDWINDOW.0 as isize)) | (WS_POPUP.0 as isize);
    unsafe { SetLastError(WIN32_ERROR(0)) };
    if unsafe { SetWindowLongPtrW(hwnd, GWL_STYLE, borderless) } == 0
        && unsafe { GetLastError().0 } != 0
    {
        return Err(win_op_error("set_borderless"));
    }

    if unsafe {
        SetWindowPos(
            hwnd,
            None,
            x,
            y,
            width,
            height,
            SWP_FRAMECHANGED | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS,
        )
    }
    .is_err()
    {
        return Err(win_op_error("resize"));
    }

    let mut since: Option<Instant> = None;
    while Instant::now() < deadline {
        if control::stop_requested(ctrl) {
            return Err(error("scan.stopped"));
        }
        let actual = geometry(hwnd)?;
        let now = Instant::now();
        if actual.width == width
            && actual.height == height
            && actual.origin.x == x
            && actual.origin.y == y
        {
            let start = *since.get_or_insert(now);
            if now.duration_since(start) >= Duration::from_millis(250) {
                let mut pid = 0u32;
                unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
                if pid == 0 {
                    return Err(with_detail(
                        error("error.game.not_running"),
                        "process_exited",
                    ));
                }
                return Ok(Target {
                    hwnd,
                    pid,
                    width,
                    height,
                });
            }
        } else {
            since = None;
        }
        thread::sleep(Duration::from_millis(30));
    }

    Err(with_detail(
        error("error.window.control_failed"),
        "resize_timeout",
    ))
}

pub fn check(ctrl: &ScanControl, target: &Target, foreground: bool) -> Result<(), Error> {
    if control::stop_requested(ctrl) {
        return Err(error("scan.stopped"));
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(target.hwnd, Some(&mut pid)) };
    if pid != target.pid {
        return Err(with_detail(
            error("error.game.not_running"),
            "process_changed",
        ));
    }
    let size = geometry(target.hwnd)?;
    if size.width != target.width || size.height != target.height {
        return Err(with_detail(
            error("error.window.control_failed"),
            "size_changed",
        ));
    }
    if foreground && unsafe { GetForegroundWindow() } != target.hwnd {
        control::request_stop(ctrl);
        return Err(error("scan.stopped"));
    }
    Ok(())
}

pub fn activate(ctrl: &ScanControl, target: &Target) -> Result<(), Error> {
    check(ctrl, target, false)?;
    let _ = unsafe { SetForegroundWindow(target.hwnd) };
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut since: Option<Instant> = None;
    while Instant::now() < deadline {
        check(ctrl, target, false)?;
        if unsafe { GetForegroundWindow() } == target.hwnd {
            let now = Instant::now();
            let start = *since.get_or_insert(now);
            if now.duration_since(start) >= Duration::from_millis(200) {
                return Ok(());
            }
        } else {
            since = None;
        }
        thread::sleep(Duration::from_millis(30));
    }
    Err(with_detail(
        error("error.window.control_failed"),
        "focus_timeout",
    ))
}

struct VisibleIntersections {
    region: RECT,
    intersections: Vec<RECT>,
}

unsafe extern "system" fn enum_monitors_proc(
    _mon: HMONITOR,
    _hdc: HDC,
    screen: *mut RECT,
    data: LPARAM,
) -> BOOL {
    let Some(visible) = (unsafe { (data.0 as *mut VisibleIntersections).as_mut() }) else {
        return BOOL(0);
    };
    let mut overlap = RECT::default();
    if !screen.is_null()
        && unsafe { IntersectRect(&mut overlap, &visible.region, screen) }.as_bool()
    {
        visible.intersections.push(overlap);
    }
    BOOL(1)
}

pub fn scroll_point(target: &Target, bounds: &BoxRect) -> Result<POINT, Error> {
    let size = geometry(target.hwnd)?;
    if bounds[0] < 0
        || bounds[1] < 0
        || bounds[2] > target.width
        || bounds[3] > target.height
        || bounds[0] >= bounds[2]
        || bounds[1] >= bounds[3]
    {
        return Err(with_detail(
            error("error.unexpected"),
            "invalid_scroll_region",
        ));
    }

    let mut visible = VisibleIntersections {
        region: RECT {
            left: bounds[0] + size.origin.x,
            top: bounds[1] + size.origin.y,
            right: bounds[2] + size.origin.x,
            bottom: bounds[3] + size.origin.y,
        },
        intersections: Vec::new(),
    };

    let _ = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(enum_monitors_proc),
            LPARAM(&mut visible as *mut _ as isize),
        )
    };

    visible.intersections.sort_by(|a, b| {
        let area_a =
            (i64::from(a.right) - i64::from(a.left)) * (i64::from(a.bottom) - i64::from(a.top));
        let area_b =
            (i64::from(b.right) - i64::from(b.left)) * (i64::from(b.bottom) - i64::from(b.top));
        area_b.cmp(&area_a)
    });

    for intersection in visible.intersections {
        let x = intersection.left.max(intersection.right - 2);
        for fraction in [0.5, 0.25, 0.75, 0.1, 0.9] {
            let y = intersection.top
                + ((intersection.bottom - intersection.top - 1) as f64 * fraction) as i32;
            let hit = unsafe { WindowFromPoint(POINT { x, y }) };
            if unsafe { GetAncestor(hit, GA_ROOT) } == target.hwnd {
                return Ok(POINT {
                    x: x - size.origin.x,
                    y: y - size.origin.y,
                });
            }
        }
    }

    Err(with_detail(
        error("error.window.obscured"),
        "scroll_region_obscured",
    ))
}

pub fn primary_monitor_height() -> i32 {
    let mut monitor = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let hmon = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
    if unsafe { GetMonitorInfoW(hmon, &mut monitor) }.as_bool() {
        (monitor.rcMonitor.bottom - monitor.rcMonitor.top).max(1)
    } else {
        1080
    }
}

pub fn is_point_accessible(target: &Target, point: POINT) -> bool {
    let Ok(size) = geometry(target.hwnd) else {
        return false;
    };
    if point.x < 0 || point.y < 0 || point.x >= target.width || point.y >= target.height {
        return false;
    }
    let screen = POINT {
        x: size.origin.x + point.x,
        y: size.origin.y + point.y,
    };
    let on_monitor = !unsafe { MonitorFromPoint(screen, MONITOR_DEFAULTTONULL) }.is_invalid();
    if !on_monitor {
        return false;
    }
    let hit = unsafe { WindowFromPoint(screen) };
    let root = unsafe { GetAncestor(hit, GA_ROOT) };
    root == target.hwnd
}

pub fn position_pointer(ctrl: &ScanControl, target: &Target, point: POINT) -> Result<(), Error> {
    check(ctrl, target, true)?;
    let size = geometry(target.hwnd)?;
    if point.x < 0 || point.y < 0 || point.x >= target.width || point.y >= target.height {
        return Err(with_detail(
            error("error.unexpected"),
            "point_outside_client",
        ));
    }
    let screen = POINT {
        x: size.origin.x + point.x,
        y: size.origin.y + point.y,
    };
    let on_monitor = !unsafe { MonitorFromPoint(screen, MONITOR_DEFAULTTONULL) }.is_invalid();
    let hit = unsafe { WindowFromPoint(screen) };
    if !on_monitor || unsafe { GetAncestor(hit, GA_ROOT) } != target.hwnd {
        return Err(with_detail(
            error("error.window.obscured"),
            "point_obscured",
        ));
    }
    if unsafe { SetCursorPos(screen.x, screen.y) }.is_err() {
        return Err(win_op_error("move_pointer"));
    }
    Ok(())
}

pub fn scroll(
    ctrl: &ScanControl,
    target: &Target,
    point: POINT,
    notches: i32,
) -> Result<(), Error> {
    if !(1..=MAX_WHEEL_NOTCHES).contains(&notches) {
        return Err(with_detail(
            error("error.unexpected"),
            "invalid_scroll_amount",
        ));
    }
    position_pointer(ctrl, target, point)?;
    wheel(ctrl, target, notches)
}

pub fn wheel(ctrl: &ScanControl, target: &Target, notches: i32) -> Result<(), Error> {
    if notches == 0 || !(-MAX_WHEEL_NOTCHES..=MAX_WHEEL_NOTCHES).contains(&notches) {
        return Err(with_detail(
            error("error.unexpected"),
            "invalid_wheel_amount",
        ));
    }
    check(ctrl, target, true)?;
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dwFlags: MOUSEEVENTF_WHEEL,
                mouseData: (-(WHEEL_DELTA as i32) * notches) as u32,
                ..Default::default()
            },
        },
    };
    let sent = unsafe { SendInput(&[input], size_of::<INPUT>() as i32) };
    if sent != 1 {
        return Err(win_op_error("send_input"));
    }
    Ok(())
}

pub fn scroll_with_hover(
    ctrl: &ScanControl,
    target: &Target,
    point: POINT,
    notches: i32,
    park: Option<POINT>,
) -> Result<(), Error> {
    if !(1..=MAX_WHEEL_NOTCHES).contains(&notches) {
        return Err(with_detail(
            error("error.unexpected"),
            "invalid_scroll_amount",
        ));
    }
    position_pointer(ctrl, target, point)?;
    thread::sleep(Duration::from_millis(60));
    wheel(ctrl, target, notches)?;
    if let Some(park_pt) = park {
        thread::sleep(Duration::from_millis(50));
        let _ = position_pointer(ctrl, target, park_pt);
    }
    Ok(())
}

pub fn click(ctrl: &ScanControl, target: &Target) -> Result<(), Error> {
    check(ctrl, target, true)?;
    let down = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dwFlags: MOUSEEVENTF_LEFTDOWN,
                ..Default::default()
            },
        },
    };
    let up = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dwFlags: MOUSEEVENTF_LEFTUP,
                ..Default::default()
            },
        },
    };
    if unsafe { SendInput(&[down], size_of::<INPUT>() as i32) } != 1 {
        return Err(win_op_error("click_down"));
    }
    // Hold across multiple frames so the game registers press before release even at 30-60 FPS.
    thread::sleep(Duration::from_millis(55));
    if unsafe { SendInput(&[up], size_of::<INPUT>() as i32) } != 1 {
        return Err(win_op_error("click_up"));
    }
    Ok(())
}

pub fn click_at(ctrl: &ScanControl, target: &Target, point: POINT) -> Result<(), Error> {
    position_pointer(ctrl, target, point)?;
    // Wait for button hover state to settle before clicking.
    thread::sleep(Duration::from_millis(140));
    click(ctrl, target)?;
    // Keep the cursor over the button until release finishes so moving away does not cancel it.
    thread::sleep(Duration::from_millis(110));
    Ok(())
}

pub fn click_and_park(
    ctrl: &ScanControl,
    target: &Target,
    point: POINT,
    park: Option<POINT>,
) -> Result<(), Error> {
    click_at(ctrl, target, point)?;
    if let Some(park_pt) = park {
        let _ = position_pointer(ctrl, target, park_pt);
    }
    Ok(())
}

pub fn press_key(ctrl: &ScanControl, target: &Target, vk: u16) -> Result<(), Error> {
    check(ctrl, target, true)?;
    let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
    let down = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: scan,
                dwFlags: KEYBD_EVENT_FLAGS(0),
                ..Default::default()
            },
        },
    };
    let up = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: scan,
                dwFlags: KEYEVENTF_KEYUP,
                ..Default::default()
            },
        },
    };
    if unsafe { SendInput(&[down], size_of::<INPUT>() as i32) } != 1 {
        return Err(win_op_error("key_down"));
    }
    // Hold across a few frames so the game's input loop reliably registers the key press.
    thread::sleep(Duration::from_millis(50));
    if unsafe { SendInput(&[up], size_of::<INPUT>() as i32) } != 1 {
        return Err(win_op_error("key_up"));
    }
    Ok(())
}
