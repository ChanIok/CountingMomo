use std::ffi::c_void;
use std::fs;
use std::io::Write;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde::Deserialize;
use windows::Win32::Foundation::{CloseHandle, GetLastError, HWND, LPARAM, WPARAM};
use windows::Win32::Storage::FileSystem::{
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};
use windows::Win32::System::Threading::{
    CREATE_SUSPENDED, CreateProcessW, PROCESS_INFORMATION, ResumeThread, STARTUPINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows::core::PCWSTR;

use crate::core::{AppState, Error, error, startup, with_detail};
use crate::features::scan;
use crate::features::scan::catalog::AppVersion;
use crate::ui::main_window;
use crate::utils::{crypto, file, http, string::to_wide_os};

pub const VERSION_URL: &str = "https://api.infinitymomo.com/v1/counting-momo/latest.json";

#[derive(Debug, Clone, Copy)]
struct DownloadSource {
    name: &'static str,
    base_url: &'static str,
}

const DOWNLOAD_SOURCES: &[DownloadSource] = &[
    DownloadSource {
        name: "GitHub",
        base_url: "https://github.com/ChanIok/CountingMomo/releases/download",
    },
    DownloadSource {
        name: "R2",
        base_url: "https://r2.infinitymomo.com/counting-momo/releases",
    },
];

const CHECKSUMS_FILENAME: &str = "SHA256SUMS.txt";
const ZIP_EXE_ENTRY: &str = "CountingMomo/CountingMomo.exe";
const MAX_VERSION_BYTES: usize = 64 * 1024;
const MAX_CHECKSUMS_BYTES: usize = 64 * 1024;
const MAX_PACKAGE_BYTES: usize = 64 * 1024 * 1024;
const MAX_EXE_BYTES: usize = 64 * 1024 * 1024;

const CHECK_TIMEOUTS: http::Timeouts = http::Timeouts {
    resolve_ms: 5_000,
    connect_ms: 5_000,
    send_ms: 10_000,
    receive_ms: 10_000,
};

const DOWNLOAD_TIMEOUTS: http::Timeouts = http::Timeouts {
    resolve_ms: 5_000,
    connect_ms: 5_000,
    send_ms: 15_000,
    receive_ms: 30_000,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Feedback {
    #[default]
    None,
    UpToDate,
    Available(AppVersion),
    CheckFailed,
    InstallFailed,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Activity {
    #[default]
    Idle,
    Checking {
        manual: bool,
    },
    Updating {
        percent: u8,
    },
}

enum WorkerOutcome {
    Checked {
        manual: bool,
        result: Result<Option<AppVersion>, Error>,
    },
    Prepared {
        staged_path: PathBuf,
    },
    InstallFailed(Error),
    Cancelled,
}

struct SharedChannel {
    cancel: AtomicBool,
    notify_hwnd: AtomicIsize,
    progress: AtomicU8,
    pending: Mutex<Option<WorkerOutcome>>,
}

impl Default for SharedChannel {
    fn default() -> Self {
        Self {
            cancel: AtomicBool::new(false),
            notify_hwnd: AtomicIsize::new(0),
            progress: AtomicU8::new(0),
            pending: Mutex::new(None),
        }
    }
}

pub struct State {
    pub available: Option<AppVersion>,
    pub activity: Activity,
    pub feedback: Feedback,
    channel: Arc<SharedChannel>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            available: None,
            activity: Activity::Idle,
            feedback: Feedback::None,
            channel: Arc::new(SharedChannel::default()),
            worker: None,
        }
    }
}

#[derive(Deserialize)]
struct LatestManifest {
    version: String,
}

fn package_filename(version: AppVersion) -> String {
    format!("CountingMomo-{version}-x64.zip")
}

fn source_asset_url(base_url: &str, version: AppVersion, filename: &str) -> String {
    format!("{base_url}/v{version}/{filename}")
}

fn parse_latest_version(body: &[u8]) -> Result<AppVersion, Error> {
    let manifest: LatestManifest = serde_json::from_slice(body)
        .map_err(|err| with_detail(error("error.app_update.check_failed"), err.to_string()))?;
    let raw = manifest.version.trim();
    let cleaned = raw
        .strip_prefix('v')
        .or_else(|| raw.strip_prefix('V'))
        .unwrap_or(raw);
    AppVersion::parse(cleaned).ok_or_else(|| {
        with_detail(
            error("error.app_update.check_failed"),
            format!("invalid version: {raw}"),
        )
    })
}

fn parse_sha256sum_for_filename(checksums_text: &str, filename: &str) -> Result<String, Error> {
    for line in checksums_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(split_pos) = trimmed.find(|c: char| c.is_ascii_whitespace()) else {
            continue;
        };
        let hash = &trimmed[..split_pos];
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let rest = trimmed[split_pos..].trim_start();
        let entry_name = rest.strip_prefix('*').unwrap_or(rest).trim();
        if entry_name == filename {
            return Ok(hash.to_ascii_lowercase());
        }
    }
    Err(with_detail(
        error("error.app_update.failed"),
        format!("SHA256SUMS missing {filename}"),
    ))
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn read_u16_le(buf: &[u8], offset: usize) -> Option<u16> {
    let bytes: [u8; 2] = buf.get(offset..offset + 2)?.try_into().ok()?;
    Some(u16::from_le_bytes(bytes))
}

fn read_u32_le(buf: &[u8], offset: usize) -> Option<u32> {
    let bytes: [u8; 4] = buf.get(offset..offset + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

fn extract_exe_from_zip(zip: &[u8]) -> Result<Vec<u8>, Error> {
    const EOCD_SIG: u32 = 0x0605_4B50;
    const CD_SIG: u32 = 0x0201_4B50;
    const LFH_SIG: u32 = 0x0403_4B50;

    let invalid = |detail: &str| with_detail(error("error.app_update.failed"), detail);

    if zip.len() < 22 {
        return Err(invalid("zip too small"));
    }

    let min_eocd = zip.len().saturating_sub(22 + 65_535);
    let mut eocd_pos = None;
    for pos in (min_eocd..=zip.len() - 22).rev() {
        if read_u32_le(zip, pos) == Some(EOCD_SIG) {
            let comment_len = read_u16_le(zip, pos + 20).unwrap_or(0) as usize;
            if pos + 22 + comment_len == zip.len() {
                eocd_pos = Some(pos);
                break;
            }
        }
    }
    let eocd_pos = eocd_pos.ok_or_else(|| invalid("zip EOCD not found"))?;

    let entry_count = read_u16_le(zip, eocd_pos + 10).ok_or_else(|| invalid("zip entry count"))?;
    let cd_size = read_u32_le(zip, eocd_pos + 12).ok_or_else(|| invalid("zip cd size"))? as usize;
    let cd_offset =
        read_u32_le(zip, eocd_pos + 16).ok_or_else(|| invalid("zip cd offset"))? as usize;
    let cd_end = cd_offset
        .checked_add(cd_size)
        .filter(|&end| end <= eocd_pos)
        .ok_or_else(|| invalid("zip cd out of bounds"))?;

    let mut pos = cd_offset;
    for _ in 0..entry_count {
        if pos + 46 > cd_end || read_u32_le(zip, pos) != Some(CD_SIG) {
            return Err(invalid("zip central directory corrupted"));
        }
        let method = read_u16_le(zip, pos + 10).ok_or_else(|| invalid("zip method"))?;
        let expected_crc = read_u32_le(zip, pos + 16).ok_or_else(|| invalid("zip crc"))?;
        let comp_size =
            read_u32_le(zip, pos + 20).ok_or_else(|| invalid("zip comp size"))? as usize;
        let uncomp_size =
            read_u32_le(zip, pos + 24).ok_or_else(|| invalid("zip uncomp size"))? as usize;
        let name_len = read_u16_le(zip, pos + 28).ok_or_else(|| invalid("zip name len"))? as usize;
        let extra_len =
            read_u16_le(zip, pos + 30).ok_or_else(|| invalid("zip extra len"))? as usize;
        let comment_len =
            read_u16_le(zip, pos + 32).ok_or_else(|| invalid("zip comment len"))? as usize;
        let local_offset =
            read_u32_le(zip, pos + 42).ok_or_else(|| invalid("zip local offset"))? as usize;

        let name_end = pos + 46 + name_len;
        let next_pos = name_end
            .checked_add(extra_len)
            .and_then(|p| p.checked_add(comment_len))
            .filter(|&p| p <= cd_end)
            .ok_or_else(|| invalid("zip entry bounds"))?;

        let raw_name = std::str::from_utf8(&zip[pos + 46..name_end]).unwrap_or_default();
        // Windows PowerShell Compress-Archive may encode entry separators as backslashes.
        let normalized_name = raw_name.replace('\\', "/");
        if normalized_name.eq_ignore_ascii_case(ZIP_EXE_ENTRY) {
            if uncomp_size < 2 || uncomp_size > MAX_EXE_BYTES {
                return Err(invalid("zip exe size out of range"));
            }
            if local_offset + 30 > zip.len() || read_u32_le(zip, local_offset) != Some(LFH_SIG) {
                return Err(invalid("zip local header invalid"));
            }
            let lfh_name_len = read_u16_le(zip, local_offset + 26)
                .ok_or_else(|| invalid("zip lfh name"))? as usize;
            let lfh_extra_len = read_u16_le(zip, local_offset + 28)
                .ok_or_else(|| invalid("zip lfh extra"))? as usize;
            let data_start = local_offset
                .checked_add(30)
                .and_then(|p| p.checked_add(lfh_name_len))
                .and_then(|p| p.checked_add(lfh_extra_len))
                .ok_or_else(|| invalid("zip data start overflow"))?;
            let data_end = data_start
                .checked_add(comp_size)
                .filter(|&end| end <= zip.len())
                .ok_or_else(|| invalid("zip compressed data out of bounds"))?;
            let comp_data = &zip[data_start..data_end];

            let exe = match method {
                0 => comp_data.to_vec(),
                8 => miniz_oxide::inflate::decompress_to_vec_with_limit(comp_data, uncomp_size)
                    .map_err(|err| invalid(&format!("zip inflate failed: {:?}", err.status)))?,
                _ => return Err(invalid(&format!("unsupported zip method: {method}"))),
            };

            if exe.len() != uncomp_size {
                return Err(invalid("zip uncompressed size mismatch"));
            }
            if crc32(&exe) != expected_crc {
                return Err(invalid("zip crc32 mismatch"));
            }
            if !exe.starts_with(b"MZ") {
                return Err(invalid("extracted binary is not a valid PE executable"));
            }
            return Ok(exe);
        }

        pos = next_pos;
    }

    Err(invalid("CountingMomo.exe not found in archive"))
}

fn backup_path(exe_path: &Path) -> PathBuf {
    let mut os = exe_path.as_os_str().to_os_string();
    os.push(".old");
    PathBuf::from(os)
}

fn staged_path(exe_path: &Path) -> PathBuf {
    let mut os = exe_path.as_os_str().to_os_string();
    os.push(format!(".new.{}", std::process::id()));
    PathBuf::from(os)
}

fn write_staged_exe(exe_path: &Path, bytes: &[u8]) -> Result<PathBuf, Error> {
    let path = staged_path(exe_path);
    let res = (|| -> std::io::Result<()> {
        let mut f = fs::File::create(&path)?;
        f.write_all(bytes)?;
        f.flush()?;
        Ok(())
    })();
    if let Err(err) = res {
        let _ = fs::remove_file(&path);
        return Err(with_detail(
            error("error.storage.write_failed"),
            err.to_string(),
        ));
    }
    Ok(path)
}

fn move_file_replace(src: &Path, dst: &Path) -> Result<(), Error> {
    let src_w = to_wide_os(src.as_os_str());
    let dst_w = to_wide_os(dst.as_os_str());
    unsafe {
        MoveFileExW(
            PCWSTR(src_w.as_ptr()),
            PCWSTR(dst_w.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    }
    .map_err(|_| {
        let code = unsafe { GetLastError().0 };
        with_detail(
            error("error.storage.write_failed"),
            format!("MoveFileExW: {code}"),
        )
    })
}

fn swap_executable_from_staged(exe_path: &Path, staged: &Path) -> Result<Option<PathBuf>, Error> {
    let backup = if exe_path.exists() {
        let path = backup_path(exe_path);
        move_file_replace(exe_path, &path)?;
        Some(path)
    } else {
        None
    };

    if let Err(err) = move_file_replace(staged, exe_path) {
        if let Some(backup) = &backup {
            let _ = move_file_replace(backup, exe_path);
        }
        let _ = fs::remove_file(staged);
        return Err(err);
    }
    Ok(backup)
}

fn spawn_suspended(exe_path: &Path) -> Result<PROCESS_INFORMATION, Error> {
    let dir = exe_path.parent().unwrap_or_else(|| Path::new("."));
    let app_w = to_wide_os(exe_path.as_os_str());
    let dir_w = to_wide_os(dir.as_os_str());
    let startup_info = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut proc_info = PROCESS_INFORMATION::default();
    unsafe {
        CreateProcessW(
            PCWSTR(app_w.as_ptr()),
            None,
            None,
            None,
            false,
            CREATE_SUSPENDED,
            None,
            PCWSTR(dir_w.as_ptr()),
            &startup_info,
            &mut proc_info,
        )
    }
    .map_err(|_| {
        let code = unsafe { GetLastError().0 };
        with_detail(
            error("error.app_update.failed"),
            format!("CreateProcessW: {code}"),
        )
    })?;
    Ok(proc_info)
}

/// Remove `.old` backup left by the previous in-place update and any leftover `.new.*` staging files.
pub fn cleanup_stale_files() {
    let Ok(exe_path) = file::executable_path() else {
        return;
    };
    let backup = backup_path(&exe_path);
    if backup.exists() {
        for attempt in 0..10 {
            if fs::remove_file(&backup).is_ok() {
                break;
            }
            if attempt < 9 {
                thread::sleep(Duration::from_millis(50));
            }
        }
    }

    let Some(dir) = exe_path.parent() else {
        return;
    };
    let Some(exe_name) = exe_path.file_name().and_then(|n| n.to_str()) else {
        return;
    };
    let staged_prefix = format!("{exe_name}.new.");
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            if let Some(name) = entry.file_name().to_str()
                && name.starts_with(&staged_prefix)
            {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

fn post_update_message(channel: &SharedChannel) {
    let raw = channel.notify_hwnd.load(Ordering::Acquire);
    if raw != 0 {
        let hwnd = HWND(raw as *mut c_void);
        let _ = unsafe { PostMessageW(Some(hwnd), main_window::APP_UPDATE, WPARAM(0), LPARAM(0)) };
    }
}

fn check_version_sync(
    url: &str,
    current_exe: AppVersion,
    cancel: &AtomicBool,
) -> Result<Option<AppVersion>, Error> {
    let options = http::GetOptions {
        max_bytes: MAX_VERSION_BYTES,
        timeouts: CHECK_TIMEOUTS,
        error_key: "error.app_update.check_failed",
        ..http::GetOptions::new(MAX_VERSION_BYTES)
    };
    match http::get(url, &options, cancel, None)? {
        http::HttpResponse::Ok { body, .. } => {
            let latest = parse_latest_version(&body)?;
            if latest > current_exe {
                Ok(Some(latest))
            } else {
                Ok(None)
            }
        }
        http::HttpResponse::NotModified { .. } | http::HttpResponse::Cancelled => Ok(None),
    }
}

fn download_and_extract_from_sources(
    sources: &[DownloadSource],
    version: AppVersion,
    cancel: &AtomicBool,
    channel: &SharedChannel,
) -> Result<Option<Vec<u8>>, Error> {
    let filename = package_filename(version);
    let mut last_error: Option<Error> = None;
    let mut official_sha256: Option<String> = None;

    for (index, source) in sources.iter().enumerate() {
        if cancel.load(Ordering::Acquire) {
            return Ok(None);
        }

        if channel.progress.swap(0, Ordering::AcqRel) != 0 {
            post_update_message(channel);
        }

        // Once the primary (official) checksum manifest succeeds, reuse its digest for any
        // fallback mirror so a mirror cannot substitute a different archive for the same version.
        let expected_sha256 = if let Some(ref hash) = official_sha256 {
            hash.clone()
        } else {
            let checksums_url = source_asset_url(source.base_url, version, CHECKSUMS_FILENAME);
            let checksum_opts = http::GetOptions {
                max_bytes: MAX_CHECKSUMS_BYTES,
                timeouts: DOWNLOAD_TIMEOUTS,
                error_key: "error.app_update.failed",
                ..http::GetOptions::new(MAX_CHECKSUMS_BYTES)
            };
            let checksums_body = match http::get(&checksums_url, &checksum_opts, cancel, None) {
                Ok(http::HttpResponse::Ok { body, .. }) => body,
                Ok(http::HttpResponse::Cancelled) => return Ok(None),
                Ok(http::HttpResponse::NotModified { .. }) => {
                    last_error = Some(with_detail(
                        error("error.app_update.failed"),
                        format!("{}: unexpected 304 for checksums", source.name),
                    ));
                    continue;
                }
                Err(err) => {
                    last_error = Some(err);
                    continue;
                }
            };

            let checksums_text = match std::str::from_utf8(&checksums_body) {
                Ok(text) => text,
                Err(err) => {
                    last_error = Some(with_detail(
                        error("error.app_update.failed"),
                        format!("{}: checksums utf8: {err}", source.name),
                    ));
                    continue;
                }
            };
            match parse_sha256sum_for_filename(checksums_text, &filename) {
                Ok(hash) => {
                    if index == 0 {
                        official_sha256 = Some(hash.clone());
                    }
                    hash
                }
                Err(err) => {
                    last_error = Some(err);
                    continue;
                }
            }
        };

        let package_url = source_asset_url(source.base_url, version, &filename);
        let package_opts = http::GetOptions {
            max_bytes: MAX_PACKAGE_BYTES,
            timeouts: DOWNLOAD_TIMEOUTS,
            error_key: "error.app_update.failed",
            ..http::GetOptions::new(MAX_PACKAGE_BYTES)
        };
        let mut on_progress = |downloaded: u64, total: Option<u64>| {
            if let Some(t) = total
                && t > 0
            {
                let pct = ((downloaded.saturating_mul(100)) / t).min(100) as u8;
                if channel.progress.swap(pct, Ordering::AcqRel) != pct {
                    post_update_message(channel);
                }
            }
        };
        let zip_bytes = match http::get(&package_url, &package_opts, cancel, Some(&mut on_progress))
        {
            Ok(http::HttpResponse::Ok { body, .. }) => body,
            Ok(http::HttpResponse::Cancelled) => return Ok(None),
            Ok(http::HttpResponse::NotModified { .. }) => {
                last_error = Some(with_detail(
                    error("error.app_update.failed"),
                    format!("{}: unexpected 304 for package", source.name),
                ));
                continue;
            }
            Err(err) => {
                last_error = Some(err);
                continue;
            }
        };

        let actual_sha256 = match crypto::sha256_hex(&zip_bytes) {
            Ok(hash) => hash,
            Err(err) => {
                last_error = Some(err);
                continue;
            }
        };
        if actual_sha256 != expected_sha256 {
            last_error = Some(with_detail(
                error("error.app_update.failed"),
                format!("{}: SHA-256 mismatch", source.name),
            ));
            continue;
        }

        match extract_exe_from_zip(&zip_bytes) {
            Ok(exe_bytes) => return Ok(Some(exe_bytes)),
            Err(err) => {
                last_error = Some(err);
                continue;
            }
        }
    }

    Err(last_error.unwrap_or_else(|| error("error.app_update.failed")))
}

pub fn is_updating(state: &AppState) -> bool {
    matches!(
        state.app_update.borrow().activity,
        Activity::Updating { .. }
    )
}

fn start_check(state: &AppState, manual: bool) {
    if state.main_window.borrow().closing {
        return;
    }
    if manual && scan::running(state) {
        return;
    }
    if !matches!(state.app_update.borrow().activity, Activity::Idle) {
        return;
    }

    let main_hwnd = state.main_window.borrow().hwnd;
    let current_exe = AppVersion::current();
    let channel = {
        let mut updater = state.app_update.borrow_mut();
        updater.activity = Activity::Checking { manual };
        if manual {
            updater.feedback = Feedback::None;
        }
        updater.channel.cancel.store(false, Ordering::Release);
        updater
            .channel
            .notify_hwnd
            .store(main_hwnd.0 as isize, Ordering::Release);
        *updater.channel.pending.lock().unwrap() = None;
        updater.channel.clone()
    };

    let worker_channel = channel.clone();
    let handle = thread::Builder::new()
        .name("app-update-check".to_string())
        .spawn(move || {
            let result = check_version_sync(VERSION_URL, current_exe, &worker_channel.cancel);
            *worker_channel.pending.lock().unwrap() =
                Some(WorkerOutcome::Checked { manual, result });
            post_update_message(&worker_channel);
        });

    match handle {
        Ok(h) => {
            state.app_update.borrow_mut().worker = Some(h);
        }
        Err(_) => {
            let mut updater = state.app_update.borrow_mut();
            updater.activity = Activity::Idle;
            if manual {
                updater.feedback = Feedback::CheckFailed;
            }
        }
    }
    main_window::refresh(state);
}

pub fn start_auto(state: &AppState) {
    start_check(state, false);
}

pub fn start_manual_check(state: &AppState) {
    start_check(state, true);
}

fn report_install_failure(state: &AppState, err: Error) {
    state.app_update.borrow_mut().feedback = Feedback::InstallFailed;
    if state.main_window.borrow().page == main_window::Page::Settings {
        main_window::refresh(state);
    } else {
        main_window::notify(state, err);
    }
}

pub fn start_install(state: &AppState) {
    if state.main_window.borrow().closing || scan::running(state) {
        return;
    }
    let latest = {
        let updater = state.app_update.borrow();
        if !matches!(updater.activity, Activity::Idle) {
            return;
        }
        let Some(latest) = updater.available else {
            return;
        };
        latest
    };

    let exe_path = match file::executable_path() {
        Ok(path) => path,
        Err(err) => {
            report_install_failure(state, err);
            return;
        }
    };

    let main_hwnd = state.main_window.borrow().hwnd;
    let channel = {
        let mut updater = state.app_update.borrow_mut();
        updater.activity = Activity::Updating { percent: 0 };
        updater.feedback = Feedback::None;
        updater.channel.cancel.store(false, Ordering::Release);
        updater.channel.progress.store(0, Ordering::Release);
        updater
            .channel
            .notify_hwnd
            .store(main_hwnd.0 as isize, Ordering::Release);
        *updater.channel.pending.lock().unwrap() = None;
        updater.channel.clone()
    };

    let worker_channel = channel.clone();
    let handle = thread::Builder::new()
        .name("app-update-install".to_string())
        .spawn(move || {
            let outcome = match download_and_extract_from_sources(
                DOWNLOAD_SOURCES,
                latest,
                &worker_channel.cancel,
                &worker_channel,
            ) {
                Ok(Some(exe_bytes)) => {
                    if worker_channel.cancel.load(Ordering::Acquire) {
                        WorkerOutcome::Cancelled
                    } else {
                        match write_staged_exe(&exe_path, &exe_bytes) {
                            Ok(staged_path) => WorkerOutcome::Prepared { staged_path },
                            Err(err) => WorkerOutcome::InstallFailed(err),
                        }
                    }
                }
                Ok(None) => WorkerOutcome::Cancelled,
                Err(err) => WorkerOutcome::InstallFailed(err),
            };
            *worker_channel.pending.lock().unwrap() = Some(outcome);
            post_update_message(&worker_channel);
        });

    match handle {
        Ok(h) => {
            state.app_update.borrow_mut().worker = Some(h);
        }
        Err(err) => {
            state.app_update.borrow_mut().activity = Activity::Idle;
            report_install_failure(
                state,
                with_detail(error("error.app_update.failed"), err.to_string()),
            );
            return;
        }
    }
    main_window::refresh(state);
}

pub fn consume(state: &AppState) {
    let (completed, worker, progress_changed) = {
        let mut updater = state.app_update.borrow_mut();
        let completed = updater.channel.pending.lock().unwrap().take();
        if completed.is_some() {
            updater.activity = Activity::Idle;
            let worker = updater.worker.take();
            (completed, worker, false)
        } else {
            let mut changed = false;
            let next = updater.channel.progress.load(Ordering::Acquire).min(100);
            if let Activity::Updating { percent } = &mut updater.activity
                && *percent != next
            {
                *percent = next;
                changed = true;
            }
            (None, None, changed)
        }
    };

    if let Some(handle) = worker {
        let _ = handle.join();
    }

    let Some(completed) = completed else {
        if progress_changed {
            main_window::refresh(state);
        }
        return;
    };

    match completed {
        WorkerOutcome::Checked { manual, result } => {
            {
                let mut updater = state.app_update.borrow_mut();
                match result {
                    Ok(Some(latest)) => {
                        updater.available = Some(latest);
                        if manual {
                            updater.feedback = Feedback::Available(latest);
                        }
                    }
                    Ok(None) => {
                        updater.available = None;
                        if manual {
                            updater.feedback = Feedback::UpToDate;
                        }
                    }
                    Err(_) => {
                        if manual {
                            updater.feedback = Feedback::CheckFailed;
                        }
                    }
                }
            }
            main_window::refresh(state);
        }
        WorkerOutcome::Prepared { staged_path } => {
            if state.main_window.borrow().closing || scan::running(state) {
                let _ = fs::remove_file(&staged_path);
                main_window::refresh(state);
                return;
            }
            let exe_path = match file::executable_path() {
                Ok(path) => path,
                Err(err) => {
                    let _ = fs::remove_file(&staged_path);
                    report_install_failure(state, err);
                    return;
                }
            };
            let backup = match swap_executable_from_staged(&exe_path, &staged_path) {
                Ok(backup) => backup,
                Err(err) => {
                    report_install_failure(state, err);
                    return;
                }
            };
            // Spawn suspended while holding the single-instance mutex so a launch failure never
            // leaves the running instance unprotected.
            let proc_info = match spawn_suspended(&exe_path) {
                Ok(info) => info,
                Err(err) => {
                    if let Some(backup) = &backup {
                        let _ = move_file_replace(&exe_path, &staged_path);
                        let _ = move_file_replace(backup, &exe_path);
                        let _ = fs::remove_file(&staged_path);
                    }
                    report_install_failure(state, err);
                    return;
                }
            };
            startup::release_instance(state);
            unsafe {
                let _ = ResumeThread(proc_info.hThread);
                let _ = CloseHandle(proc_info.hThread);
                let _ = CloseHandle(proc_info.hProcess);
            }
            main_window::close(state);
        }
        WorkerOutcome::InstallFailed(err) => {
            report_install_failure(state, err);
        }
        WorkerOutcome::Cancelled => {
            main_window::refresh(state);
        }
    }
}

pub fn shutdown(state: &AppState) {
    let mut updater = state.app_update.borrow_mut();
    updater.channel.notify_hwnd.store(0, Ordering::Release);
    updater.channel.cancel.store(true, Ordering::Release);
    // Detach any in-flight network worker so closing the app is never blocked on HTTP timeouts.
    let _ = updater.worker.take();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicUsize;

    fn build_test_zip(entry_name: &str, payload: &[u8], deflate: bool) -> Vec<u8> {
        let crc = crc32(payload);
        let (method, comp): (u16, Vec<u8>) = if deflate {
            (8, miniz_oxide::deflate::compress_to_vec(payload, 6))
        } else {
            (0, payload.to_vec())
        };
        let name_bytes = entry_name.as_bytes();

        let mut zip = Vec::new();
        // Local file header
        zip.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        zip.extend_from_slice(&20u16.to_le_bytes()); // version
        zip.extend_from_slice(&0u16.to_le_bytes()); // flags
        zip.extend_from_slice(&method.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes()); // mod time
        zip.extend_from_slice(&0u16.to_le_bytes()); // mod date
        zip.extend_from_slice(&crc.to_le_bytes());
        zip.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes()); // extra len
        zip.extend_from_slice(name_bytes);
        zip.extend_from_slice(&comp);

        let cd_offset = zip.len() as u32;
        // Central directory header
        zip.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        zip.extend_from_slice(&20u16.to_le_bytes()); // version made by
        zip.extend_from_slice(&20u16.to_le_bytes()); // version needed
        zip.extend_from_slice(&0u16.to_le_bytes()); // flags
        zip.extend_from_slice(&method.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&crc.to_le_bytes());
        zip.extend_from_slice(&(comp.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes()); // extra
        zip.extend_from_slice(&0u16.to_le_bytes()); // comment
        zip.extend_from_slice(&0u16.to_le_bytes()); // disk
        zip.extend_from_slice(&0u16.to_le_bytes()); // int attr
        zip.extend_from_slice(&0u32.to_le_bytes()); // ext attr
        zip.extend_from_slice(&0u32.to_le_bytes()); // local header offset
        zip.extend_from_slice(name_bytes);
        let cd_size = zip.len() as u32 - cd_offset;

        // End of central directory
        zip.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&1u16.to_le_bytes());
        zip.extend_from_slice(&1u16.to_le_bytes());
        zip.extend_from_slice(&cd_size.to_le_bytes());
        zip.extend_from_slice(&cd_offset.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip
    }

    #[test]
    fn parse_latest_version_validates_json_and_semver() {
        assert_eq!(
            parse_latest_version(br#"{"version":"0.4.1"}"#).unwrap(),
            AppVersion::new(0, 4, 1)
        );
        assert_eq!(
            parse_latest_version(br#"{"version":"v1.2.3"}"#).unwrap(),
            AppVersion::new(1, 2, 3)
        );
        assert!(parse_latest_version(br#"{"version":"bad"}"#).is_err());
        assert!(parse_latest_version(b"not json").is_err());
    }

    #[test]
    fn parse_sha256sum_handles_standard_and_binary_formats() {
        let hash = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let content = format!(
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa  other.zip\n{}  CountingMomo-0.4.0-x64.zip\n",
            hash.to_ascii_uppercase()
        );
        assert_eq!(
            parse_sha256sum_for_filename(&content, "CountingMomo-0.4.0-x64.zip").unwrap(),
            hash
        );

        let binary_marker = format!("{hash} *CountingMomo-0.4.0-x64.zip\n");
        assert_eq!(
            parse_sha256sum_for_filename(&binary_marker, "CountingMomo-0.4.0-x64.zip").unwrap(),
            hash
        );
        assert!(parse_sha256sum_for_filename(&content, "missing.zip").is_err());
    }

    #[test]
    fn extract_exe_from_zip_supports_deflate_store_and_backslashes() {
        let fake_exe = b"MZ\x90\x00CountingMomoFakeExecutablePayload0123456789";

        let deflate_zip = build_test_zip("CountingMomo/CountingMomo.exe", fake_exe, true);
        assert_eq!(extract_exe_from_zip(&deflate_zip).unwrap(), fake_exe);

        let backslash_zip = build_test_zip("CountingMomo\\CountingMomo.exe", fake_exe, false);
        assert_eq!(extract_exe_from_zip(&backslash_zip).unwrap(), fake_exe);

        let wrong_entry = build_test_zip("CountingMomo/data/catalog.bin", fake_exe, true);
        assert!(extract_exe_from_zip(&wrong_entry).is_err());

        let non_pe = build_test_zip("CountingMomo/CountingMomo.exe", b"not a pe", true);
        assert!(extract_exe_from_zip(&non_pe).is_err());
    }

    #[test]
    fn download_falls_back_from_primary_to_secondary_source() {
        let fake_exe = b"MZ\x90\x00CountingMomoFallbackBinaryPayload";
        let zip_bytes = build_test_zip("CountingMomo/CountingMomo.exe", fake_exe, true);
        let zip_hash = crypto::sha256_hex(&zip_bytes).unwrap();
        let version = AppVersion::new(0, 4, 0);
        let filename = package_filename(version);
        let checksums = format!("{zip_hash}  {filename}\n");

        let start_server = |fail_all: bool, zip_body: Vec<u8>, sums_body: String| {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let hits = Arc::new(AtomicUsize::new(0));
            let stop = Arc::new(AtomicBool::new(false));
            let hits_c = hits.clone();
            let stop_c = stop.clone();
            let handle = thread::spawn(move || {
                while !stop_c.load(Ordering::Acquire) {
                    let Ok((mut stream, _)) = listener.accept() else {
                        break;
                    };
                    if stop_c.load(Ordering::Acquire) {
                        break;
                    }
                    hits_c.fetch_add(1, Ordering::AcqRel);
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut req_line = String::new();
                    let _ = reader.read_line(&mut req_line);
                    let mut line = String::new();
                    while reader.read_line(&mut line).unwrap_or(0) > 0 {
                        if line.trim().is_empty() {
                            break;
                        }
                        line.clear();
                    }
                    let path = req_line.split_whitespace().nth(1).unwrap_or("");
                    if fail_all {
                        let _ = stream.write_all(
                            b"HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    } else if path.ends_with(CHECKSUMS_FILENAME) {
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            sums_body.len()
                        );
                        let _ = stream.write_all(head.as_bytes());
                        let _ = stream.write_all(sums_body.as_bytes());
                    } else {
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            zip_body.len()
                        );
                        let _ = stream.write_all(head.as_bytes());
                        let _ = stream.write_all(&zip_body);
                    }
                    let _ = stream.flush();
                }
            });
            (port, hits, stop, handle)
        };

        let (p1, hits1, stop1, h1) = start_server(true, Vec::new(), String::new());
        let (p2, hits2, stop2, h2) = start_server(false, zip_bytes, checksums);

        let base1: &'static str = Box::leak(format!("http://127.0.0.1:{p1}/gh").into_boxed_str());
        let base2: &'static str = Box::leak(format!("http://127.0.0.1:{p2}/r2").into_boxed_str());
        let sources = [
            DownloadSource {
                name: "Primary",
                base_url: base1,
            },
            DownloadSource {
                name: "Fallback",
                base_url: base2,
            },
        ];

        let cancel = AtomicBool::new(false);
        let channel = SharedChannel::default();
        let extracted = download_and_extract_from_sources(&sources, version, &cancel, &channel)
            .expect("fallback should succeed")
            .expect("not cancelled");
        assert_eq!(extracted, fake_exe);
        assert_eq!(hits1.load(Ordering::Acquire), 1);
        assert_eq!(hits2.load(Ordering::Acquire), 2);

        stop1.store(true, Ordering::Release);
        stop2.store(true, Ordering::Release);
        let _ = std::net::TcpStream::connect(format!("127.0.0.1:{p1}"));
        let _ = std::net::TcpStream::connect(format!("127.0.0.1:{p2}"));
        let _ = h1.join();
        let _ = h2.join();
    }
}
