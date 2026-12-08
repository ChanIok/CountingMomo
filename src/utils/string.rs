use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

pub fn to_wide(text: &str) -> Vec<u16> {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);
    wide
}

pub fn to_utf16(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

pub fn to_wide_os(text: &OsStr) -> Vec<u16> {
    let mut wide: Vec<u16> = text.encode_wide().collect();
    wide.push(0);
    wide
}

pub fn path_utf8(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}
