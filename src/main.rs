#![windows_subsystem = "windows"]

mod core;
mod features;
mod ui;
mod utils;
mod vision;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::process::ExitCode;

use windows::Win32::Graphics::Gdi::UpdateWindow;
use windows::Win32::System::Environment::GetCommandLineW;
use windows::Win32::System::Threading::{GetStartupInfoW, STARTF_USESHOWWINDOW, STARTUPINFOW};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, MB_ICONERROR, MB_OK, MSG, MessageBoxW, SHOW_WINDOW_CMD,
    SW_SHOWDEFAULT, ShowWindow, TranslateMessage,
};
use windows::core::{PCWSTR, w};

use crate::core::{AppState, error, i18n, initializer, shutdown, startup, with_detail};
use crate::utils::apartment::Apartment;
use crate::utils::string::to_wide;

fn command_line_arguments() -> Vec<u16> {
    let raw = unsafe { GetCommandLineW() };
    if raw.0.is_null() {
        return Vec::new();
    }
    let slice = unsafe { raw.as_wide() };
    let mut i = 0;
    let mut in_quotes = false;
    while i < slice.len() {
        let ch = slice[i];
        if ch == b'"' as u16 {
            in_quotes = !in_quotes;
        } else if !in_quotes && (ch == b' ' as u16 || ch == b'\t' as u16) {
            break;
        }
        i += 1;
    }
    while i < slice.len() && (slice[i] == b' ' as u16 || slice[i] == b'\t' as u16) {
        i += 1;
    }
    if i >= slice.len() {
        return Vec::new();
    }
    let mut args = slice[i..].to_vec();
    args.push(0);
    args
}

fn startup_show_command() -> i32 {
    let mut info = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    unsafe { GetStartupInfoW(&mut info) };
    if (info.dwFlags & STARTF_USESHOWWINDOW).0 != 0 {
        info.wShowWindow as i32
    } else {
        SW_SHOWDEFAULT.0
    }
}

fn run_application(state: &AppState, arguments: &[u16], show_command: i32) -> i32 {
    let initialized = initializer::initialize_application(state, arguments, show_command);
    let action = match initialized {
        Ok(action) => action,
        Err(err) => {
            let hwnd = state.main_window.borrow().hwnd;
            let text = to_wide(&i18n::tr_error(state, &err));
            let title = to_wide(&i18n::tr(state, "app.name"));
            unsafe {
                MessageBoxW(
                    if hwnd.0.is_null() { None } else { Some(hwnd) },
                    PCWSTR(text.as_ptr()),
                    PCWSTR(title.as_ptr()),
                    MB_OK | MB_ICONERROR,
                );
            }
            return 1;
        }
    };
    if action == startup::Action::Exit {
        return 0;
    }

    let hwnd = state.main_window.borrow().hwnd;
    unsafe {
        let _ = ShowWindow(hwnd, SHOW_WINDOW_CMD(show_command));
        let _ = UpdateWindow(hwnd);
    }

    let mut message = MSG::default();
    loop {
        let received = unsafe { GetMessageW(&mut message, None, 0, 0) }.0;
        if received <= 0 {
            return if received < 0 {
                1
            } else {
                message.wParam.0 as i32
            };
        }
        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

fn main() -> ExitCode {
    let _apartment = match Apartment::init_sta() {
        Ok(guard) => guard,
        Err(err) => {
            let text = to_wide(&i18n::text_error(
                i18n::system_language(),
                &with_detail(
                    error("error.unexpected"),
                    format!("RoInitialize: {:08X}", err.code().0 as u32),
                ),
            ));
            unsafe {
                MessageBoxW(
                    None,
                    PCWSTR(text.as_ptr()),
                    w!("CountingMomo"),
                    MB_OK | MB_ICONERROR,
                );
            }
            return ExitCode::from(1);
        }
    };

    let arguments = command_line_arguments();
    let show_command = startup_show_command();

    // Keep AppState pinned at a stable heap address for the entire Win32 message loop lifetime.
    // Declared after `_apartment` so all COM/WinRT objects drop before `RoUninitialize`.
    let state = Box::new(AppState::default());
    let run_result = catch_unwind(AssertUnwindSafe(|| {
        run_application(&state, &arguments, show_command)
    }));

    let language = i18n::current(&state);
    shutdown::shutdown_application(&state);
    drop(state);

    let exit_code = match run_result {
        Ok(code) => code,
        Err(payload) => {
            let detail = if let Some(s) = payload.downcast_ref::<&str>() {
                (*s).to_string()
            } else if let Some(s) = payload.downcast_ref::<String>() {
                s.clone()
            } else {
                String::new()
            };
            let err = if detail.is_empty() {
                error("error.unexpected")
            } else {
                with_detail(error("error.unexpected"), detail)
            };
            let text = to_wide(&i18n::text_error(language, &err));
            unsafe {
                MessageBoxW(
                    None,
                    PCWSTR(text.as_ptr()),
                    w!("CountingMomo"),
                    MB_OK | MB_ICONERROR,
                );
            }
            1
        }
    };

    ExitCode::from(exit_code as u8)
}
