use std::ffi::c_void;
use std::mem::size_of;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, ERROR_CANCELLED, GetLastError, HANDLE,
};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::Storage::FileSystem::SYNCHRONIZE;
use windows::Win32::System::Threading::{CreateMutexExW, GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::{SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::core::{PCWSTR, w};

use crate::core::app_state::AppState;
use crate::core::message::{Error, error, with_detail};
use crate::utils::file;
use crate::utils::string::to_wide_os;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Run,
    ActivateExisting,
    Exit,
}

#[derive(Default)]
pub struct State {
    pub instance_mutex: Option<HANDLE>,
}

const INSTANCE_MUTEX_NAME: PCWSTR = w!("Local\\CountingMomo.SingleInstance");

fn is_elevated() -> Result<bool, Error> {
    let mut token = HANDLE::default();
    if let Err(err) = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } {
        return Err(with_detail(
            error("error.startup.check_privileges"),
            format!("OpenProcessToken: {}", err.code().0 as u32),
        ));
    }

    let mut elevation = TOKEN_ELEVATION::default();
    let mut size = 0u32;
    let queried = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut _ as *mut c_void),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut size,
        )
    };
    let _ = unsafe { CloseHandle(token) };

    if let Err(err) = queried {
        return Err(with_detail(
            error("error.startup.check_privileges"),
            format!("GetTokenInformation: {}", err.code().0 as u32),
        ));
    }
    Ok(elevation.TokenIsElevated != 0)
}

pub fn prepare(state: &AppState, arguments: &[u16], show_command: i32) -> Result<Action, Error> {
    // Only use named object existence to signal a running instance.
    let mutex = match unsafe { CreateMutexExW(None, INSTANCE_MUTEX_NAME, 0, SYNCHRONIZE.0) } {
        Ok(handle) => handle,
        Err(err) => {
            return Err(with_detail(
                error("error.startup.single_instance"),
                format!("CreateMutexExW: {}", err.code().0 as u32),
            ));
        }
    };
    let last_error = unsafe { GetLastError() };
    if last_error == ERROR_ALREADY_EXISTS {
        let _ = unsafe { CloseHandle(mutex) };
        return Ok(Action::ActivateExisting);
    }
    state.startup.borrow_mut().instance_mutex = Some(mutex);

    if is_elevated()? {
        return Ok(Action::Run);
    }

    let executable = file::executable_path()?;
    let directory = executable
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_default();

    // Release mutex before launching elevated child so it can claim single-instance ownership.
    release_instance(state);

    let file_wide = to_wide_os(executable.as_os_str());
    let dir_wide = to_wide_os(directory.as_os_str());
    let params_ptr = if arguments.is_empty() {
        PCWSTR::null()
    } else {
        PCWSTR(arguments.as_ptr())
    };

    let mut execute = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(file_wide.as_ptr()),
        lpParameters: params_ptr,
        lpDirectory: PCWSTR(dir_wide.as_ptr()),
        nShow: show_command,
        ..Default::default()
    };

    if unsafe { ShellExecuteExW(&mut execute) }.is_err() {
        let code = unsafe { GetLastError() };
        if code != ERROR_CANCELLED {
            return Err(with_detail(
                error("error.startup.elevate"),
                format!("ShellExecuteExW: {}", code.0),
            ));
        }
    }

    Ok(Action::Exit)
}

pub fn release_instance(state: &AppState) {
    if let Some(handle) = state.startup.borrow_mut().instance_mutex.take() {
        let _ = unsafe { CloseHandle(handle) };
    }
}
