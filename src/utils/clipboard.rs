use std::mem::size_of;
use std::ptr::copy_nonoverlapping;

use windows::Win32::Foundation::{GetLastError, GlobalFree, HANDLE, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::CF_UNICODETEXT;

use crate::core::{Error, error, with_detail};
use crate::utils::string::to_wide;

pub fn write_text(owner: HWND, utf8: &str) -> Result<(), Error> {
    let wide = to_wide(utf8);
    let bytes = wide.len() * size_of::<u16>();

    let memory = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes) }
        .map_err(|_| with_detail(error("error.clipboard.busy"), "GlobalAlloc failed"))?;

    let dest = unsafe { GlobalLock(memory) };
    if dest.is_null() {
        let _ = unsafe { GlobalFree(Some(memory)) };
        return Err(with_detail(
            error("error.clipboard.busy"),
            "GlobalLock failed",
        ));
    }

    unsafe {
        copy_nonoverlapping(wide.as_ptr(), dest as *mut u16, wide.len());
        let _ = GlobalUnlock(memory);
    }

    if unsafe { OpenClipboard(Some(owner)) }.is_err() {
        let _ = unsafe { GlobalFree(Some(memory)) };
        return Err(error("error.clipboard.busy"));
    }

    let ok = unsafe { EmptyClipboard().is_ok() }
        && unsafe { SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(memory.0))).is_ok() };
    let last_error = unsafe { GetLastError().0 };
    let _ = unsafe { CloseClipboard() };

    if !ok {
        let _ = unsafe { GlobalFree(Some(memory)) };
        return Err(with_detail(
            error("error.clipboard.busy"),
            format!("SetClipboardData: {last_error}"),
        ));
    }
    Ok(())
}
