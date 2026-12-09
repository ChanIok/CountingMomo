use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, GetLastError, SYSTEMTIME};
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::System::SystemInformation::GetLocalTime;

use crate::core::{Error, error, with_detail};
use crate::utils::string::path_utf8;

pub fn read(path: &Path) -> Result<String, Error> {
    let bytes = fs::read(path).map_err(|err| {
        with_detail(
            error("error.app.corrupted"),
            format!("read {}: {err}", path_utf8(path)),
        )
    })?;
    String::from_utf8(bytes).map_err(|err| {
        with_detail(
            error("error.app.corrupted"),
            format!("utf8 {}: {err}", path_utf8(path)),
        )
    })
}

pub fn write(path: &Path, text: &str) -> Result<(), Error> {
    let result = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(path)?;
        file.write_all(text.as_bytes())?;
        file.flush()?;
        Ok(())
    })();
    result.map_err(|err| {
        with_detail(
            error("error.storage.write_failed"),
            format!("write {}: {err}", path_utf8(path)),
        )
    })
}

pub fn executable_path() -> Result<PathBuf, Error> {
    let mut buffer = vec![0u16; 32768];
    let length = unsafe { GetModuleFileNameW(None, &mut buffer) } as usize;
    // Fail explicitly rather than falling back to the working directory.
    if length == 0 || length >= buffer.len() {
        let code = if length == 0 {
            unsafe { GetLastError().0 }
        } else {
            ERROR_INSUFFICIENT_BUFFER.0
        };
        return Err(with_detail(
            error("error.unexpected"),
            format!("GetModuleFileNameW: {code}"),
        ));
    }
    buffer.truncate(length);
    Ok(PathBuf::from(OsString::from_wide(&buffer)))
}

pub fn executable_directory() -> Result<PathBuf, Error> {
    let path = executable_path()?;
    path.parent().map(|p| p.to_path_buf()).ok_or_else(|| {
        with_detail(
            error("error.unexpected"),
            "executable_directory missing parent",
        )
    })
}

pub fn data_directory() -> Result<PathBuf, Error> {
    let dir = executable_directory()?;
    let root = dir.join("data");
    if let Err(err) = fs::create_dir_all(&root) {
        return Err(with_detail(
            error("error.storage.write_failed"),
            format!("create_dir_all {}: {err}", path_utf8(&root)),
        ));
    }
    Ok(root)
}

pub fn timestamp() -> String {
    let time: SYSTEMTIME = unsafe { GetLocalTime() };
    format!(
        "{:04}{:02}{:02}_{:02}{:02}{:02}_{:03}",
        time.wYear,
        time.wMonth,
        time.wDay,
        time.wHour,
        time.wMinute,
        time.wSecond,
        time.wMilliseconds
    )
}
