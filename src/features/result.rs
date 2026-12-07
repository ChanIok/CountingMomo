use std::collections::BTreeMap;
use std::ffi::OsString;
use std::mem::size_of;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::GetLastError;
use windows::Win32::Storage::FileSystem::{
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};
use windows::Win32::UI::Controls::Dialogs::{
    CommDlgExtendedError, GetSaveFileNameW, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT,
    OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows::core::{PCWSTR, PWSTR, w};

use crate::core::i18n;
use crate::core::{AppState, Error, arg, error, error_with, with_detail};
use crate::features::scan::{self, Outcome};
use crate::ui::{main_window, status_window};
use crate::utils::string::{to_utf16, to_wide_os};
use crate::utils::{clipboard, file};

pub type Categories = BTreeMap<String, Vec<i32>>;

#[derive(Debug, Default)]
pub struct State {
    pub last_success: Option<Outcome>,
}

pub fn serialize(categories: &Categories) -> Result<String, Error> {
    serde_json::to_string(categories)
        .map_err(|err| with_detail(error("error.result.serialize_failed"), err.to_string()))
}

pub fn write(path: &Path, categories: &Categories) -> Result<(), Error> {
    let mut temp_os = path.as_os_str().to_os_string();
    temp_os.push(".tmp");
    let temporary = PathBuf::from(temp_os);

    let json = serialize(categories)?;
    file::write(&temporary, &json)?;

    let src_wide = to_wide_os(temporary.as_os_str());
    let dst_wide = to_wide_os(path.as_os_str());
    if unsafe {
        MoveFileExW(
            PCWSTR(src_wide.as_ptr()),
            PCWSTR(dst_wide.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    }
    .is_err()
    {
        let code = unsafe { GetLastError().0 };
        return Err(error_with("error.result.replace_failed", vec![arg(code)]));
    }
    Ok(())
}

pub fn copy(state: &AppState) {
    if scan::running(state) {
        return;
    }
    let json = {
        let res = state.result.borrow();
        let Some(last) = &res.last_success else {
            return;
        };
        serialize(&last.categories)
    };
    let hwnd = state.main_window.borrow().hwnd;
    let copied = json.and_then(|text| clipboard::write_text(hwnd, &text));

    state.main_window.borrow_mut().copied = copied.is_ok();
    match copied {
        Ok(()) => {
            {
                let mut mw = state.main_window.borrow_mut();
                mw.notice = Error::default();
                mw.notice_until = Some(Instant::now() + Duration::from_secs(6));
            }
            main_window::refresh(state);
        }
        Err(err) => {
            main_window::notify(state, err);
            main_window::show(state);
        }
    }
    status_window::refresh(state, false);
}

pub fn save(state: &AppState) {
    if scan::running(state) || state.result.borrow().last_success.is_none() {
        return;
    }

    let hwnd = state.main_window.borrow().hwnd;
    let mut filter = to_utf16(&i18n::tr(state, "dialog.json_filter"));
    filter.push(0);
    filter.extend("*.json".encode_utf16());
    filter.push(0);
    filter.push(0);

    let mut path_buf = vec![0u16; 32768];
    let default_name: Vec<u16> = "result.json".encode_utf16().collect();
    path_buf[..default_name.len()].copy_from_slice(&default_name);

    let mut dialog = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: hwnd,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        lpstrFile: PWSTR(path_buf.as_mut_ptr()),
        nMaxFile: path_buf.len() as u32,
        lpstrDefExt: w!("json"),
        Flags: OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };

    // No RefCell borrows are held across this modal Win32 dialog.
    let accepted = unsafe { GetSaveFileNameW(&mut dialog) }.as_bool();
    if !accepted {
        let code = unsafe { CommDlgExtendedError() };
        if code.0 != 0 {
            main_window::notify(
                state,
                error_with("error.app.save_dialog", vec![arg(code.0)]),
            );
        }
        return;
    }

    let end = path_buf
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(path_buf.len());
    let dest = PathBuf::from(OsString::from_wide(&path_buf[..end]));

    let saved = {
        let res = state.result.borrow();
        let Some(last) = &res.last_success else {
            return;
        };
        write(&dest, &last.categories)
    };
    if let Err(write_err) = saved {
        let mut err = error("error.result.save_failed");
        err.related.push(write_err);
        main_window::notify(state, err);
    }
}
