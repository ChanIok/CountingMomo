use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::GetLastError;
use windows::Win32::Storage::FileSystem::{
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{PCWSTR, w};

use crate::core::i18n::{self, Language};
use crate::core::{AppState, Error, error, with_detail};
use crate::features::scan::{self, ScanMode};
use crate::ui::main_window;
use crate::utils::file;
use crate::utils::string::{path_utf8, to_wide_os};

const REPOSITORY_URL: PCWSTR = w!("https://github.com/ChanIok/CountingMomo");
const ISSUES_URL: PCWSTR = w!("https://github.com/ChanIok/CountingMomo/issues");
const WEBSITE_URL: PCWSTR = w!("https://nuan5.pro/data");

fn default_stop_key() -> i32 {
    10
}

fn default_mode() -> String {
    ScanMode::Compendium.as_str().to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    pub theme: String,
    pub language: Option<String>,
    #[serde(default = "default_stop_key")]
    pub stop_key: i32,
    #[serde(default)]
    pub debug_diagnostics: bool,
    #[serde(default)]
    pub always_on_top: bool,
    #[serde(default = "default_mode")]
    pub mode: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: "system".to_string(),
            language: None,
            stop_key: 10,
            debug_diagnostics: false,
            always_on_top: false,
            mode: default_mode(),
        }
    }
}

#[derive(Debug, Default)]
pub struct State {
    pub values: Settings,
    pub path: PathBuf,
}

pub fn initialize(state: &AppState) -> Result<(), Error> {
    let root = file::data_directory()?;
    let path = root.join("settings.json");
    state.settings.borrow_mut().path = path.clone();

    let exists = path.try_exists().map_err(|err| {
        with_detail(
            error("error.storage.write_failed"),
            format!("check settings: {err}"),
        )
    })?;

    if exists {
        let json = file::read(&path)?;
        let parsed = serde_json::from_str::<Settings>(&json).ok();
        let valid = parsed.as_ref().is_some_and(|s| {
            matches!(s.theme.as_str(), "system" | "light" | "dark")
                && s.language
                    .as_deref()
                    .is_none_or(|lang| matches!(lang, "zh-CN" | "en-US"))
                && (1..=11).contains(&s.stop_key)
                && ScanMode::from_str_opt(&s.mode).is_some()
        });
        if valid {
            state.settings.borrow_mut().values = parsed.unwrap();
        } else {
            let mut mw = state.main_window.borrow_mut();
            mw.notice = error("error.settings.invalid");
            mw.notice_until = Some(Instant::now() + Duration::from_secs(12));
        }
    }

    if let Some(mode) = ScanMode::from_str_opt(&state.settings.borrow().values.mode) {
        state.scan.borrow_mut().mode = mode;
    }

    let configured_lang = state.settings.borrow().values.language.clone();
    if let Some(lang) = configured_lang {
        i18n::set_language(
            state,
            if lang == "zh-CN" {
                Language::ZhCn
            } else {
                Language::EnUs
            },
        );
    }

    Ok(())
}

pub fn save(state: &AppState) {
    let (path, values) = {
        let s = state.settings.borrow();
        (s.path.clone(), s.values.clone())
    };
    if path.as_os_str().is_empty() {
        return;
    }
    let mut temporary = path.as_os_str().to_os_string();
    temporary.push(".tmp");
    let temporary = PathBuf::from(temporary);

    let json = match serde_json::to_string(&values) {
        Ok(json) => json,
        Err(err) => {
            main_window::notify(
                state,
                with_detail(
                    error("error.storage.write_failed"),
                    format!("serialize settings {}: {err}", path_utf8(&path)),
                ),
            );
            return;
        }
    };

    if let Err(write_err) = file::write(&temporary, &json) {
        let mut err = with_detail(
            error("error.storage.write_failed"),
            format!("write settings {}", path_utf8(&path)),
        );
        err.related.push(write_err);
        main_window::notify(state, err);
        return;
    }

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
        main_window::notify(
            state,
            with_detail(
                error("error.storage.write_failed"),
                format!("MoveFileExW {}: {code}", path_utf8(&path)),
            ),
        );
    }
}

pub fn set_theme(state: &AppState, theme: &str) -> Result<(), Error> {
    if !matches!(theme, "system" | "light" | "dark") {
        return Ok(());
    }
    let changed = {
        let mut settings = state.settings.borrow_mut();
        if settings.values.theme == theme {
            false
        } else {
            settings.values.theme = theme.to_string();
            true
        }
    };
    if changed {
        save(state);
        main_window::update_theme(state)?;
    }
    Ok(())
}

pub fn toggle_language(state: &AppState) {
    let next = if i18n::current(state) == Language::ZhCn {
        Language::EnUs
    } else {
        Language::ZhCn
    };
    i18n::set_language(state, next);
    state.settings.borrow_mut().values.language = Some(i18n::locale(next).to_string());
    save(state);
    main_window::update_language(state);
}

pub fn set_stop_key(state: &AppState, key: i32) {
    if scan::running(state) || !(1..=11).contains(&key) {
        return;
    }
    state.settings.borrow_mut().values.stop_key = key;
    save(state);
    scan::check_hotkey(state);
    main_window::refresh(state);
}

pub fn toggle_debug_diagnostics(state: &AppState) {
    {
        let mut settings = state.settings.borrow_mut();
        settings.values.debug_diagnostics = !settings.values.debug_diagnostics;
    }
    save(state);
    main_window::refresh(state);
}

pub fn set_mode(state: &AppState, mode: ScanMode) {
    let key = mode.as_str();
    let changed = {
        let mut settings = state.settings.borrow_mut();
        if settings.values.mode == key {
            false
        } else {
            settings.values.mode = key.to_string();
            true
        }
    };
    if changed {
        save(state);
    }
}

fn open_url(state: &AppState, url: PCWSTR) {
    let hwnd = state.main_window.borrow().hwnd;
    let result = unsafe {
        ShellExecuteW(
            Some(hwnd),
            w!("open"),
            url,
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (result.0 as isize) <= 32 {
        main_window::notify(state, error("error.open_failed"));
    }
}

pub fn open_repository(state: &AppState) {
    open_url(state, REPOSITORY_URL);
}

pub fn open_issues(state: &AppState) {
    open_url(state, ISSUES_URL);
}

pub fn open_website(state: &AppState) {
    open_url(state, WEBSITE_URL);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_json_defaults_stop_key_to_f10() {
        let parsed: Settings = serde_json::from_str(r#"{"theme":"dark"}"#).unwrap();
        assert_eq!(parsed.theme, "dark");
        assert_eq!(parsed.language, None);
        assert_eq!(parsed.stop_key, 10);
        assert!(!parsed.debug_diagnostics);
        assert!(!parsed.always_on_top);
        assert_eq!(parsed.mode, "compendium");

        let parsed2: Settings = serde_json::from_str(
            r#"{"theme":"light","language":"zh-CN","stop_key":5,"debug_diagnostics":true,"mode":"rejuvenate"}"#,
        )
        .unwrap();
        assert_eq!(parsed2.language.as_deref(), Some("zh-CN"));
        assert_eq!(parsed2.stop_key, 5);
        assert!(parsed2.debug_diagnostics);
        assert_eq!(parsed2.mode, "rejuvenate");
    }

    #[test]
    fn always_on_top_round_trips() {
        let settings = Settings {
            always_on_top: true,
            ..Settings::default()
        };
        let json = serde_json::to_string(&settings).unwrap();
        assert!(
            serde_json::from_str::<Settings>(&json)
                .unwrap()
                .always_on_top
        );
    }
}
