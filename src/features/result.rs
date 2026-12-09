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

use serde::Serialize;

use crate::core::i18n;
use crate::core::{AppState, Error, error, with_detail};
use crate::features::scan::{self, Outcome, ScanMode};
use crate::ui::{main_window, status_window};
use crate::utils::string::{to_utf16, to_wide_os};
use crate::utils::{clipboard, file};

pub type Categories = BTreeMap<String, Vec<i32>>;

#[derive(Debug, Clone)]
pub enum ExportData {
    Compendium(Categories),
    Sketches(Vec<u32>),
    Levels(BTreeMap<String, u8>),
}

impl Default for ExportData {
    fn default() -> Self {
        Self::Compendium(Categories::new())
    }
}

#[derive(Serialize)]
struct CompendiumExport<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    version: u8,
    categories: &'a Categories,
}

#[derive(Serialize)]
struct SketchesExport<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    version: u8,
    sketches: &'a [u32],
}

#[derive(Serialize)]
struct LevelsExport<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    version: u8,
    clothes: &'a BTreeMap<String, u8>,
}

#[derive(Debug, Default)]
pub struct State {
    pub outcomes: [Option<Outcome>; ScanMode::COUNT],
}

impl State {
    pub fn get(&self, mode: ScanMode) -> Option<&Outcome> {
        self.outcomes[mode.index()].as_ref()
    }

    pub fn set(&mut self, outcome: Outcome) {
        let idx = outcome.mode.index();
        self.outcomes[idx] = Some(outcome);
    }
}

pub fn serialize(data: &ExportData) -> Result<String, Error> {
    let serialized = match data {
        ExportData::Compendium(categories) => serde_json::to_string(&CompendiumExport {
            kind: "compendium",
            version: 1,
            categories,
        }),
        ExportData::Sketches(sketches) => serde_json::to_string(&SketchesExport {
            kind: "sketches",
            version: 1,
            sketches,
        }),
        ExportData::Levels(clothes) => serde_json::to_string(&LevelsExport {
            kind: "levels",
            version: 1,
            clothes,
        }),
    };
    serialized.map_err(|err| {
        with_detail(
            error("error.unexpected"),
            format!("serialize export: {err}"),
        )
    })
}

pub fn default_filename(mode: ScanMode) -> &'static str {
    match mode {
        ScanMode::Compendium => "counting-momo-compendium.json",
        ScanMode::Sketches => "counting-momo-sketches.json",
        ScanMode::Rejuvenate => "counting-momo-levels.json",
    }
}

pub fn write(path: &Path, data: &ExportData) -> Result<(), Error> {
    let mut temp_os = path.as_os_str().to_os_string();
    temp_os.push(".tmp");
    let temporary = PathBuf::from(temp_os);

    let json = serialize(data)?;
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
        return Err(with_detail(
            error("error.storage.write_failed"),
            format!("MoveFileExW: {code}"),
        ));
    }
    Ok(())
}

pub fn copy(state: &AppState) {
    let mode = state.scan.borrow().mode;
    copy_mode(state, mode);
}

pub fn copy_mode(state: &AppState, mode: ScanMode) {
    if scan::running(state) {
        return;
    }
    let json = {
        let res = state.result.borrow();
        let Some(last) = res.get(mode) else {
            return;
        };
        serialize(&last.export)
    };
    let hwnd = state.main_window.borrow().hwnd;
    let copied = json.and_then(|text| clipboard::write_text(hwnd, &text));

    {
        let mut mw = state.main_window.borrow_mut();
        mw.copied_mode = copied.is_ok().then_some(mode);
    }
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
    let mode = state.scan.borrow().mode;
    if scan::running(state) || state.result.borrow().get(mode).is_none() {
        return;
    }

    let hwnd = state.main_window.borrow().hwnd;
    let mut filter = to_utf16(&i18n::tr(state, "dialog.json_filter"));
    filter.push(0);
    filter.extend("*.json".encode_utf16());
    filter.push(0);
    filter.push(0);

    let mut path_buf = vec![0u16; 32768];
    let default_name: Vec<u16> = default_filename(mode).encode_utf16().collect();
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
                with_detail(
                    error("error.storage.write_failed"),
                    format!("GetSaveFileNameW: {}", code.0),
                ),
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
        let Some(last) = res.get(mode) else {
            return;
        };
        write(&dest, &last.export)
    };
    if let Err(write_err) = saved {
        let mut err = error("error.storage.write_failed");
        err.related.push(write_err);
        main_window::notify(state, err);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_typed_versioned_exports_for_all_modes() {
        let mut categories = Categories::new();
        categories.insert("hair".to_string(), vec![0, 1]);
        let compendium: serde_json::Value =
            serde_json::from_str(&serialize(&ExportData::Compendium(categories)).unwrap()).unwrap();
        assert_eq!(compendium["type"], "compendium");
        assert_eq!(compendium["version"], 1);
        assert_eq!(compendium["categories"]["hair"], serde_json::json!([0, 1]));

        let sketches: serde_json::Value =
            serde_json::from_str(&serialize(&ExportData::Sketches(vec![10, 20])).unwrap()).unwrap();
        assert_eq!(sketches["type"], "sketches");
        assert_eq!(sketches["version"], 1);
        assert_eq!(sketches["sketches"], serde_json::json!([10, 20]));

        let mut clothes = BTreeMap::new();
        clothes.insert("100".to_string(), 11);
        let levels: serde_json::Value =
            serde_json::from_str(&serialize(&ExportData::Levels(clothes)).unwrap()).unwrap();
        assert_eq!(levels["type"], "levels");
        assert_eq!(levels["version"], 1);
        assert_eq!(levels["clothes"]["100"], 11);
    }

    #[test]
    fn default_filenames_use_counting_momo_prefix() {
        assert_eq!(
            default_filename(ScanMode::Compendium),
            "counting-momo-compendium.json"
        );
        assert_eq!(
            default_filename(ScanMode::Sketches),
            "counting-momo-sketches.json"
        );
        assert_eq!(
            default_filename(ScanMode::Rejuvenate),
            "counting-momo-levels.json"
        );
    }
}
