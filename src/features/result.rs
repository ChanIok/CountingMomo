use std::collections::BTreeMap;
use std::ffi::OsString;
use std::mem::size_of;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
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
use crate::core::{AppState, Error, error, with_detail};
use crate::features::catalog::{self, CatalogStatus};
use crate::features::scan::types::Phase;
use crate::features::scan::{self, Outcome, ScanMode};
use crate::ui::main_window::CopiedTarget;
use crate::ui::{main_window, status_window};
use crate::utils::string::{path_utf8, to_utf16, to_wide_os};
use crate::utils::{clipboard, file};

pub type Categories = BTreeMap<String, Vec<i32>>;

pub const BUNDLE_FILENAME: &str = "counting-momo-data.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum ExportData {
    Compendium(Categories),
    Sketches(Vec<u32>),
    Levels(BTreeMap<String, u8>),
    Courses(BTreeMap<String, u8>),
    Readables(Vec<String>),
    Records(Vec<u32>),
}

impl Default for ExportData {
    fn default() -> Self {
        Self::Compendium(Categories::new())
    }
}

#[derive(Serialize)]
struct BundleCompendium<'a> {
    categories: &'a Categories,
}

#[derive(Serialize)]
struct UnifiedBundleExport<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    version: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    game_version: Option<&'a str>,
    exported_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    compendium: Option<BundleCompendium<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sketches: Option<&'a [u32]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    levels: Option<&'a BTreeMap<String, u8>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    courses: Option<&'a BTreeMap<String, u8>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    readable: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    records: Option<&'a [u32]>,
}

#[derive(Default)]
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

    pub fn clear(&mut self, mode: ScanMode) -> bool {
        self.outcomes[mode.index()].take().is_some()
    }

    pub fn clear_all_collections(&mut self) -> bool {
        let mut removed = false;
        for mode in ScanMode::ALL {
            if self.outcomes[mode.index()].take().is_some() {
                removed = true;
            }
        }
        removed
    }

    pub fn ready_flags(&self) -> [bool; ScanMode::COUNT] {
        std::array::from_fn(|i| self.outcomes[i].is_some())
    }

    pub fn ready_collection_count(&self) -> usize {
        ScanMode::ALL
            .iter()
            .filter(|&&mode| self.get(mode).is_some())
            .count()
    }
}

fn unix_timestamp_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub fn format_count(value: i64) -> String {
    let raw = value.to_string();
    let negative = raw.starts_with('-');
    let digits = if negative { &raw[1..] } else { &raw[..] };
    let mut out = String::with_capacity(raw.len() + digits.len() / 3);
    if negative {
        out.push('-');
    }
    let len = digits.len();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

pub fn serialize_bundle(
    res: &State,
    game_version: Option<&str>,
    exported_at: u64,
) -> Result<String, Error> {
    let compendium = res.get(ScanMode::Compendium).and_then(|o| match &o.export {
        ExportData::Compendium(categories) => Some(BundleCompendium { categories }),
        _ => None,
    });
    let sketches = res.get(ScanMode::Sketches).and_then(|o| match &o.export {
        ExportData::Sketches(items) => Some(items.as_slice()),
        _ => None,
    });
    let levels = res.get(ScanMode::Rejuvenate).and_then(|o| match &o.export {
        ExportData::Levels(map) => Some(map),
        _ => None,
    });
    let courses = res.get(ScanMode::Courses).and_then(|o| match &o.export {
        ExportData::Courses(map) => Some(map),
        _ => None,
    });
    let readable = res.get(ScanMode::Readables).and_then(|o| match &o.export {
        ExportData::Readables(items) => Some(items.as_slice()),
        _ => None,
    });
    let records = res.get(ScanMode::Records).and_then(|o| match &o.export {
        ExportData::Records(items) => Some(items.as_slice()),
        _ => None,
    });

    let game_version = game_version.filter(|v| !v.is_empty());
    serde_json::to_string(&UnifiedBundleExport {
        kind: "counting-momo",
        version: 1,
        game_version,
        exported_at,
        compendium,
        sketches,
        levels,
        courses,
        readable,
        records,
    })
    .map_err(|err| {
        with_detail(
            error("error.unexpected"),
            format!("serialize bundle: {err}"),
        )
    })
}

fn current_game_version() -> Option<String> {
    match catalog::inspect_metadata() {
        CatalogStatus::Ready(meta) if !meta.game_version.is_empty() => Some(meta.game_version),
        _ => None,
    }
}

fn write_text_atomic(path: &Path, text: &str) -> Result<(), Error> {
    let mut temp_os = path.as_os_str().to_os_string();
    temp_os.push(".tmp");
    let temporary = PathBuf::from(temp_os);

    file::write(&temporary, text)?;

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
            format!("MoveFileExW {}: {code}", path_utf8(path)),
        ));
    }
    Ok(())
}

pub fn write_bundle(
    path: &Path,
    res: &State,
    game_version: Option<&str>,
    exported_at: u64,
) -> Result<(), Error> {
    let json = serialize_bundle(res, game_version, exported_at)?;
    write_text_atomic(path, &json)
}

pub fn clear_mode(state: &AppState, mode: ScanMode) {
    if scan::running(state) {
        return;
    }
    let removed = state.result.borrow_mut().clear(mode);
    if !removed {
        return;
    }
    {
        let mut scan = state.scan.borrow_mut();
        let slot = &mut scan.sessions[mode.index()];
        slot.phase = Phase::Ready;
        slot.diagnostic.clear();
        slot.message = Error::default();
        if scan.mode == mode {
            scan.phase = Phase::Ready;
            scan.diagnostic.clear();
            scan.message = Error::default();
        }
    }
    {
        let mut mw = state.main_window.borrow_mut();
        if mw.copied == CopiedTarget::Bundle {
            mw.copied = CopiedTarget::None;
        }
        if mw.page == main_window::Page::Details && state.scan.borrow().mode == mode {
            mw.page = main_window::Page::Main;
            mw.scroll_y = 0.0;
            mw.wheel_delta = 0;
        }
    }
    main_window::refresh(state);
    status_window::refresh(state, false);
}

pub fn clear_all_collections(state: &AppState) {
    if scan::running(state) {
        return;
    }
    let removed = state.result.borrow_mut().clear_all_collections();
    if !removed {
        return;
    }
    {
        let mut scan = state.scan.borrow_mut();
        for mode in ScanMode::ALL {
            let slot = &mut scan.sessions[mode.index()];
            slot.phase = Phase::Ready;
            slot.diagnostic.clear();
            slot.message = Error::default();
        }
        scan.phase = Phase::Ready;
        scan.diagnostic.clear();
        scan.message = Error::default();
    }
    {
        let mut mw = state.main_window.borrow_mut();
        if mw.copied == CopiedTarget::Bundle {
            mw.copied = CopiedTarget::None;
        }
        if mw.page == main_window::Page::Details {
            mw.page = main_window::Page::Main;
            mw.scroll_y = 0.0;
            mw.wheel_delta = 0;
        }
    }
    main_window::refresh(state);
    status_window::refresh(state, false);
}

fn finish_copy(state: &AppState, copied: Result<(), Error>, target: CopiedTarget) {
    {
        let mut mw = state.main_window.borrow_mut();
        mw.copied = if copied.is_ok() {
            target
        } else {
            CopiedTarget::None
        };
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

pub fn copy_mode(state: &AppState, _mode: ScanMode) {
    copy_bundle(state);
}

pub fn copy_bundle(state: &AppState) {
    if scan::running(state) {
        return;
    }
    if state.result.borrow().ready_collection_count() == 0 {
        return;
    }
    let game_version = current_game_version();
    let exported_at = unix_timestamp_now();
    let json = {
        let res = state.result.borrow();
        serialize_bundle(&res, game_version.as_deref(), exported_at)
    };
    let hwnd = state.main_window.borrow().hwnd;
    let copied = json.and_then(|text| clipboard::write_text(hwnd, &text));
    finish_copy(state, copied, CopiedTarget::Bundle);
}

fn prompt_save_json_path(state: &AppState, default_name: &str) -> Option<PathBuf> {
    let hwnd = state.main_window.borrow().hwnd;
    let mut filter = to_utf16(&i18n::tr(state, "dialog.json_filter"));
    filter.push(0);
    filter.extend("*.json".encode_utf16());
    filter.push(0);
    filter.push(0);

    let mut path_buf = vec![0u16; 32768];
    let default_utf16: Vec<u16> = default_name.encode_utf16().collect();
    path_buf[..default_utf16.len()].copy_from_slice(&default_utf16);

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
        return None;
    }

    let end = path_buf
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(path_buf.len());
    Some(PathBuf::from(OsString::from_wide(&path_buf[..end])))
}

pub fn save_bundle(state: &AppState) {
    if scan::running(state) || state.result.borrow().ready_collection_count() == 0 {
        return;
    }
    let Some(dest) = prompt_save_json_path(state, BUNDLE_FILENAME) else {
        return;
    };
    let game_version = current_game_version();
    let exported_at = unix_timestamp_now();
    let saved = {
        let res = state.result.borrow();
        write_bundle(&dest, &res, game_version.as_deref(), exported_at)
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
    fn serializes_unified_bundle_with_only_staged_collection_modes() {
        let mut res = State::default();
        let mut categories = Categories::new();
        categories.insert("hair".to_string(), vec![1, 0]);
        res.set(Outcome {
            mode: ScanMode::Compendium,
            status: Phase::Completed,
            export: ExportData::Compendium(categories),
            ..Default::default()
        });
        res.set(Outcome {
            mode: ScanMode::Sketches,
            status: Phase::Completed,
            export: ExportData::Sketches(vec![11, 22]),
            ..Default::default()
        });
        let mut levels = BTreeMap::new();
        levels.insert("100".to_string(), 10);
        res.set(Outcome {
            mode: ScanMode::Rejuvenate,
            status: Phase::Completed,
            export: ExportData::Levels(levels),
            ..Default::default()
        });
        let mut courses = BTreeMap::new();
        courses.insert("300".to_string(), 2);
        res.set(Outcome {
            mode: ScanMode::Courses,
            status: Phase::Completed,
            export: ExportData::Courses(courses),
            ..Default::default()
        });
        res.set(Outcome {
            mode: ScanMode::Readables,
            status: Phase::Completed,
            export: ExportData::Readables(vec!["book_1".to_string()]),
            ..Default::default()
        });
        res.set(Outcome {
            mode: ScanMode::Records,
            status: Phase::Completed,
            export: ExportData::Records(vec![9001]),
            ..Default::default()
        });

        assert_eq!(res.ready_collection_count(), 6);

        let full: serde_json::Value =
            serde_json::from_str(&serialize_bundle(&res, Some("3.0.2"), 1_798_207_500).unwrap())
                .unwrap();
        assert_eq!(full["type"], "counting-momo");
        assert_eq!(full["version"], 1);
        assert_eq!(full["game_version"], "3.0.2");
        assert_eq!(full["exported_at"], 1_798_207_500);
        assert_eq!(
            full["compendium"]["categories"]["hair"],
            serde_json::json!([1, 0])
        );
        assert_eq!(full["sketches"], serde_json::json!([11, 22]));
        assert_eq!(full["levels"]["100"], 10);
        assert_eq!(full["courses"]["300"], 2);
        assert_eq!(full["readable"], serde_json::json!(["book_1"]));
        assert_eq!(full["records"], serde_json::json!([9001]));

        res.clear(ScanMode::Courses);
        res.clear(ScanMode::Readables);
        assert_eq!(res.ready_collection_count(), 4);

        let partial: serde_json::Value =
            serde_json::from_str(&serialize_bundle(&res, None, 1_798_207_501).unwrap()).unwrap();
        assert!(partial.get("game_version").is_none());
        assert!(partial.get("courses").is_none());
        assert!(partial.get("readable").is_none());
        assert!(partial.get("compendium").is_some());
        assert!(partial.get("records").is_some());
    }

    #[test]
    fn formats_counts_with_grouping() {
        assert_eq!(format_count(600_000), "600,000");
        assert_eq!(format_count(-12_345), "-12,345");
        assert_eq!(BUNDLE_FILENAME, "counting-momo-data.json");
    }
}
