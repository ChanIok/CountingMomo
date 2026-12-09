use std::ffi::c_void;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, GetLastError, HWND, LPARAM, WPARAM};
use windows::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_NO_PROXY, WINHTTP_ADDREQ_FLAG_ADD,
    WINHTTP_ADDREQ_FLAG_REPLACE, WINHTTP_FLAG_SECURE, WINHTTP_OPEN_REQUEST_FLAGS,
    WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_ETAG, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_LAST_MODIFIED, WINHTTP_QUERY_STATUS_CODE, WinHttpAddRequestHeaders,
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
};
use windows::Win32::Storage::FileSystem::{
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};
use windows::Win32::UI::Controls::{
    TASKDIALOG_BUTTON, TASKDIALOGCONFIG, TASKDIALOGCONFIG_0, TD_WARNING_ICON,
    TDF_ALLOW_DIALOG_CANCELLATION, TDF_POSITION_RELATIVE_TO_WINDOW, TaskDialogIndirect,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, SW_SHOWNORMAL};
use windows::core::{PCWSTR, w};

use crate::core::{AppState, Error, arg, error, i18n, message_with, with_detail};
use crate::features::scan;
use crate::features::scan::catalog::{
    self, AppVersion, CatalogMetadata, CatalogStatus, CatalogValidation, ExeUpdateRequirement,
    ScanCatalog,
};
use crate::ui::main_window;
use crate::utils::file;
use crate::utils::string::{to_utf16, to_wide, to_wide_os};

pub const CATALOG_URL: &str = "https://nuan5.pro/assets/data/counting-momo-catalog.bin";
pub const RELEASES_URL: &str = "https://github.com/ChanIok/CountingMomo/releases";
pub const CACHE_TTL_SECS: u64 = 24 * 60 * 60;
const MAX_CATALOG_BYTES: usize = 64 * 1024 * 1024;
const CATALOG_META_FILE: &str = "catalog.meta.json";

static DOWNLOAD_BUSY: Mutex<bool> = Mutex::new(false);
static DOWNLOAD_DONE: Condvar = Condvar::new();
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct DownloadPermit;

impl DownloadPermit {
    fn acquire(cancel: &AtomicBool) -> Option<Self> {
        let mut busy = DOWNLOAD_BUSY.lock().unwrap();
        while *busy {
            if cancel.load(Ordering::Acquire) {
                return None;
            }
            let (guard, _) = DOWNLOAD_DONE
                .wait_timeout(busy, Duration::from_millis(100))
                .unwrap();
            busy = guard;
        }
        if cancel.load(Ordering::Acquire) {
            return None;
        }
        *busy = true;
        Some(Self)
    }
}

impl Drop for DownloadPermit {
    fn drop(&mut self) {
        *DOWNLOAD_BUSY.lock().unwrap() = false;
        DOWNLOAD_DONE.notify_all();
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CacheMeta {
    #[serde(default)]
    pub checked_at: u64,
    #[serde(default)]
    pub etag: Option<String>,
    #[serde(default)]
    pub last_modified: Option<String>,
    #[serde(default)]
    pub local_file_size: u64,
    #[serde(default)]
    pub local_generated_at: u64,
    #[serde(default)]
    pub pending_exe_update: Option<ExeUpdateRequirement>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalCatalogInfo {
    pub status: CatalogStatus,
    pub file_size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckPlan {
    SkipFresh,
    SkipPendingExeUpdate(ExeUpdateRequirement),
    Fetch {
        if_none_match: Option<String>,
        if_modified_since: Option<String>,
        not_modified_exe_update: Option<ExeUpdateRequirement>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckOutcome {
    Fresh,
    UpToDate {
        game_version: String,
    },
    Updated(CatalogMetadata),
    ExeTooOld(ExeUpdateRequirement),
    CatalogTooOld {
        max_version: AppVersion,
        game_version: String,
    },
    Failed(Error),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Feedback {
    #[default]
    None,
    UpToDate {
        game_version: String,
    },
    Updated {
        game_version: String,
    },
    ExeTooOld(ExeUpdateRequirement),
    CatalogTooOld {
        max_version: AppVersion,
    },
    Failed(Error),
}

struct CompletedCheck {
    manual: bool,
    outcome: CheckOutcome,
}

#[derive(Default)]
struct SharedChannel {
    cancel: AtomicBool,
    notify_hwnd: AtomicIsize,
    pending: Mutex<Option<CompletedCheck>>,
}

pub struct State {
    pub checking: bool,
    pub pending_exe_update: Option<ExeUpdateRequirement>,
    pub feedback: Feedback,
    pub prompted_exe_update: bool,
    channel: Arc<SharedChannel>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            checking: false,
            pending_exe_update: None,
            feedback: Feedback::None,
            prompted_exe_update: false,
            channel: Arc::new(SharedChannel::default()),
            worker: None,
        }
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn is_cache_fresh(now: u64, checked_at: u64) -> bool {
    checked_at > 0 && now >= checked_at && (now - checked_at) < CACHE_TTL_SECS
}

pub fn inspect_local_catalog(data_dir: &Path, current_exe: AppVersion) -> LocalCatalogInfo {
    let path = data_dir.join("catalog.bin");
    let file_size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    let status = catalog::inspect_metadata_for_version(&path, current_exe);
    LocalCatalogInfo { status, file_size }
}

pub fn load_cache_meta(data_dir: &Path) -> Option<CacheMeta> {
    let raw = fs::read_to_string(data_dir.join(CATALOG_META_FILE)).ok()?;
    serde_json::from_str(&raw).ok()
}

fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut temp = path.as_os_str().to_os_string();
    temp.push(format!(".tmp.{}.{seq}", std::process::id()));
    let temp = PathBuf::from(temp);

    let write_res = (|| -> std::io::Result<()> {
        let mut f = fs::File::create(&temp)?;
        f.write_all(bytes)?;
        f.flush()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&temp);
        return Err(with_detail(
            error("error.storage.write_failed"),
            err.to_string(),
        ));
    }

    let src_w = to_wide_os(temp.as_os_str());
    let dst_w = to_wide_os(path.as_os_str());
    if unsafe {
        MoveFileExW(
            PCWSTR(src_w.as_ptr()),
            PCWSTR(dst_w.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    }
    .is_err()
    {
        let code = unsafe { GetLastError().0 };
        let _ = fs::remove_file(&temp);
        return Err(with_detail(
            error("error.storage.write_failed"),
            format!("MoveFileExW: {code}"),
        ));
    }
    Ok(())
}

fn save_cache_meta(data_dir: &Path, meta: &CacheMeta) -> Result<(), Error> {
    let json = serde_json::to_string(meta)
        .map_err(|err| with_detail(error("error.storage.write_failed"), err.to_string()))?;
    atomic_write_bytes(&data_dir.join(CATALOG_META_FILE), json.as_bytes())
}

pub fn plan_check(
    now: u64,
    force: bool,
    current_exe: AppVersion,
    local: &LocalCatalogInfo,
    meta: Option<&CacheMeta>,
) -> CheckPlan {
    match &local.status {
        CatalogStatus::Missing | CatalogStatus::Invalid => {
            // If a previous check already established that the remote catalog requires a newer
            // executable (leaving local catalog.bin absent), reuse its cache TTL / ETag instead
            // of re-downloading on every window activation.
            if local.status == CatalogStatus::Missing
                && let Some(m) = meta
                && let Some(req) = &m.pending_exe_update
                && !req.is_satisfied_by(current_exe)
            {
                if !force && is_cache_fresh(now, m.checked_at) {
                    return CheckPlan::SkipPendingExeUpdate(req.clone());
                }
                return CheckPlan::Fetch {
                    if_none_match: m.etag.clone(),
                    if_modified_since: m.last_modified.clone(),
                    not_modified_exe_update: Some(req.clone()),
                };
            }
            // Missing or corrupt local catalog otherwise forces an unconditional download,
            // bypassing both the 1-day cache and any previous ETag/Last-Modified validators.
            CheckPlan::Fetch {
                if_none_match: None,
                if_modified_since: None,
                not_modified_exe_update: None,
            }
        }
        CatalogStatus::CatalogTooOld { .. } => CheckPlan::Fetch {
            if_none_match: None,
            if_modified_since: None,
            not_modified_exe_update: None,
        },
        CatalogStatus::ExeTooOld(local_req) => {
            if let Some(m) = meta {
                let same_file = local.file_size > 0 && local.file_size == m.local_file_size;
                if !force && is_cache_fresh(now, m.checked_at) {
                    return CheckPlan::SkipPendingExeUpdate(local_req.clone());
                }
                if same_file {
                    return CheckPlan::Fetch {
                        if_none_match: m.etag.clone(),
                        if_modified_since: m.last_modified.clone(),
                        not_modified_exe_update: Some(local_req.clone()),
                    };
                }
            }
            CheckPlan::Fetch {
                if_none_match: None,
                if_modified_since: None,
                not_modified_exe_update: Some(local_req.clone()),
            }
        }
        CatalogStatus::Ready(local_meta) => {
            let Some(m) = meta else {
                return CheckPlan::Fetch {
                    if_none_match: None,
                    if_modified_since: None,
                    not_modified_exe_update: None,
                };
            };

            if let Some(req) = &m.pending_exe_update {
                if !req.is_satisfied_by(current_exe) {
                    if !force && is_cache_fresh(now, m.checked_at) {
                        return CheckPlan::SkipPendingExeUpdate(req.clone());
                    }
                    return CheckPlan::Fetch {
                        if_none_match: m.etag.clone(),
                        if_modified_since: m.last_modified.clone(),
                        not_modified_exe_update: Some(req.clone()),
                    };
                }
                // The user upgraded CountingMomo to satisfy the previously pending catalog:
                // local catalog.bin still holds the older file, so fetch unconditionally.
                return CheckPlan::Fetch {
                    if_none_match: None,
                    if_modified_since: None,
                    not_modified_exe_update: None,
                };
            }

            let same_local = local.file_size == m.local_file_size
                && local_meta.generated_at == m.local_generated_at;
            if !same_local {
                return CheckPlan::Fetch {
                    if_none_match: None,
                    if_modified_since: None,
                    not_modified_exe_update: None,
                };
            }

            if !force && is_cache_fresh(now, m.checked_at) {
                return CheckPlan::SkipFresh;
            }

            CheckPlan::Fetch {
                if_none_match: m.etag.clone(),
                if_modified_since: m.last_modified.clone(),
                not_modified_exe_update: None,
            }
        }
    }
}

struct ParsedUrl {
    https: bool,
    host: String,
    port: u16,
    path_and_query: String,
}

fn parse_url(url: &str) -> Result<ParsedUrl, Error> {
    let (https, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(with_detail(
            error("error.network.update_failed"),
            "unsupported URL scheme",
        ));
    };

    let (authority, path_and_query) = match rest.find('/') {
        Some(idx) => (&rest[..idx], rest[idx..].to_string()),
        None => (rest, "/".to_string()),
    };

    let default_port = if https { 443 } else { 80 };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if !h.is_empty() && !p.is_empty() => {
            let port = p
                .parse::<u16>()
                .map_err(|_| with_detail(error("error.network.update_failed"), "invalid port"))?;
            (h.to_string(), port)
        }
        _ => (authority.to_string(), default_port),
    };

    if host.is_empty() {
        return Err(with_detail(
            error("error.network.update_failed"),
            "empty URL host",
        ));
    }

    Ok(ParsedUrl {
        https,
        host,
        port,
        path_and_query,
    })
}

struct WinHttpHandle(*mut c_void);

impl WinHttpHandle {
    fn new(raw: *mut c_void, op: &str) -> Result<Self, Error> {
        if raw.is_null() {
            let code = unsafe { GetLastError().0 };
            return Err(with_detail(
                error("error.network.update_failed"),
                format!("{op}: {code}"),
            ));
        }
        Ok(Self(raw))
    }

    fn raw(&self) -> *mut c_void {
        self.0
    }
}

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            let _ = unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}

enum HttpResponse {
    NotModified {
        etag: Option<String>,
        last_modified: Option<String>,
    },
    Ok {
        body: Vec<u8>,
        etag: Option<String>,
        last_modified: Option<String>,
    },
    Cancelled,
}

fn add_request_header(req: &WinHttpHandle, header: &str) -> Result<(), Error> {
    let utf16 = to_utf16(header);
    unsafe {
        WinHttpAddRequestHeaders(
            req.raw(),
            &utf16,
            WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
        )
    }
    .map_err(|err| {
        with_detail(
            error("error.network.update_failed"),
            format!("WinHttpAddRequestHeaders: {}", err.code().0 as u32),
        )
    })
}

fn query_header_string(req: &WinHttpHandle, level: u32) -> Option<String> {
    let mut byte_len: u32 = 0;
    let mut index: u32 = 0;
    let probe = unsafe {
        WinHttpQueryHeaders(
            req.raw(),
            level,
            PCWSTR::null(),
            None,
            &mut byte_len,
            &mut index,
        )
    };
    if probe.is_ok() || byte_len == 0 {
        return None;
    }
    if unsafe { GetLastError().0 } != ERROR_INSUFFICIENT_BUFFER.0 {
        return None;
    }

    let mut buf = vec![0u16; (byte_len as usize).div_ceil(2)];
    index = 0;
    unsafe {
        WinHttpQueryHeaders(
            req.raw(),
            level,
            PCWSTR::null(),
            Some(buf.as_mut_ptr() as *mut c_void),
            &mut byte_len,
            &mut index,
        )
    }
    .ok()?;

    let char_len = (byte_len as usize / 2).min(buf.len());
    let mut slice = &buf[..char_len];
    while slice.last() == Some(&0) {
        slice = &slice[..slice.len() - 1];
    }
    let text = String::from_utf16_lossy(slice).trim().to_string();
    if text.is_empty() { None } else { Some(text) }
}

fn http_get(
    url: &str,
    if_none_match: Option<&str>,
    if_modified_since: Option<&str>,
    cancel: &AtomicBool,
) -> Result<HttpResponse, Error> {
    if cancel.load(Ordering::Acquire) {
        return Ok(HttpResponse::Cancelled);
    }

    let parsed = parse_url(url)?;
    let ua = to_wide(&format!("CountingMomo/{}", AppVersion::current()));
    let access_type = if parsed.host == "127.0.0.1" || parsed.host.eq_ignore_ascii_case("localhost")
    {
        WINHTTP_ACCESS_TYPE_NO_PROXY
    } else {
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY
    };
    let session = WinHttpHandle::new(
        unsafe {
            WinHttpOpen(
                PCWSTR(ua.as_ptr()),
                access_type,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            )
        },
        "WinHttpOpen",
    )?;

    let _ = unsafe { WinHttpSetTimeouts(session.raw(), 10_000, 10_000, 15_000, 30_000) };

    let host_w = to_wide(&parsed.host);
    let conn = WinHttpHandle::new(
        unsafe { WinHttpConnect(session.raw(), PCWSTR(host_w.as_ptr()), parsed.port, 0) },
        "WinHttpConnect",
    )?;

    let path_w = to_wide(&parsed.path_and_query);
    let flags = if parsed.https {
        WINHTTP_FLAG_SECURE
    } else {
        WINHTTP_OPEN_REQUEST_FLAGS(0)
    };
    let req = WinHttpHandle::new(
        unsafe {
            WinHttpOpenRequest(
                conn.raw(),
                w!("GET"),
                PCWSTR(path_w.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                flags,
            )
        },
        "WinHttpOpenRequest",
    )?;

    add_request_header(&req, "Accept-Encoding: identity")?;
    if let Some(etag) = if_none_match.map(str::trim).filter(|s| !s.is_empty()) {
        add_request_header(&req, &format!("If-None-Match: {etag}"))?;
    }
    if let Some(lm) = if_modified_since.map(str::trim).filter(|s| !s.is_empty()) {
        add_request_header(&req, &format!("If-Modified-Since: {lm}"))?;
    }

    unsafe { WinHttpSendRequest(req.raw(), None, None, 0, 0, 0) }.map_err(|_| {
        let code = unsafe { GetLastError().0 };
        with_detail(
            error("error.network.update_failed"),
            format!("WinHttpSendRequest: {code}"),
        )
    })?;

    unsafe { WinHttpReceiveResponse(req.raw(), std::ptr::null_mut()) }.map_err(|_| {
        let code = unsafe { GetLastError().0 };
        with_detail(
            error("error.network.update_failed"),
            format!("WinHttpReceiveResponse: {code}"),
        )
    })?;

    let mut status: u32 = 0;
    let mut status_len = std::mem::size_of::<u32>() as u32;
    let mut idx: u32 = 0;
    unsafe {
        WinHttpQueryHeaders(
            req.raw(),
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut c_void),
            &mut status_len,
            &mut idx,
        )
    }
    .map_err(|_| {
        let code = unsafe { GetLastError().0 };
        with_detail(
            error("error.network.update_failed"),
            format!("WinHttpQueryHeaders(status): {code}"),
        )
    })?;

    let etag = query_header_string(&req, WINHTTP_QUERY_ETAG);
    let last_modified = query_header_string(&req, WINHTTP_QUERY_LAST_MODIFIED);

    if status == 304 {
        return Ok(HttpResponse::NotModified {
            etag,
            last_modified,
        });
    }
    if status != 200 {
        return Err(with_detail(
            error("error.network.update_failed"),
            format!("HTTP {status}"),
        ));
    }

    let content_length =
        query_header_string(&req, WINHTTP_QUERY_CONTENT_LENGTH).and_then(|s| s.parse::<u64>().ok());
    if let Some(cl) = content_length
        && cl > MAX_CATALOG_BYTES as u64
    {
        return Err(with_detail(
            error("error.network.update_failed"),
            format!("response too large: {cl} bytes"),
        ));
    }

    let mut body = Vec::with_capacity(
        content_length
            .map(|cl| (cl as usize).min(8 * 1024 * 1024))
            .unwrap_or(0),
    );
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        if cancel.load(Ordering::Acquire) {
            return Ok(HttpResponse::Cancelled);
        }
        let mut bytes_read: u32 = 0;
        unsafe {
            WinHttpReadData(
                req.raw(),
                chunk.as_mut_ptr() as *mut c_void,
                chunk.len() as u32,
                &mut bytes_read,
            )
        }
        .map_err(|_| {
            let code = unsafe { GetLastError().0 };
            with_detail(
                error("error.network.update_failed"),
                format!("WinHttpReadData: {code}"),
            )
        })?;
        if bytes_read == 0 {
            break;
        }
        if body.len() + bytes_read as usize > MAX_CATALOG_BYTES {
            return Err(with_detail(
                error("error.network.update_failed"),
                "response exceeded size limit",
            ));
        }
        body.extend_from_slice(&chunk[..bytes_read as usize]);
    }

    if let Some(cl) = content_length
        && body.len() as u64 != cl
    {
        return Err(with_detail(
            error("error.network.update_failed"),
            format!("incomplete download: {} / {} bytes", body.len(), cl),
        ));
    }

    Ok(HttpResponse::Ok {
        body,
        etag,
        last_modified,
    })
}

pub fn run_check_sync(
    url: &str,
    data_dir: &Path,
    now: u64,
    force: bool,
    current_exe: AppVersion,
    cancel: &AtomicBool,
) -> CheckOutcome {
    let Some(_permit) = DownloadPermit::acquire(cancel) else {
        return CheckOutcome::Fresh;
    };
    run_check_locked(url, data_dir, now, force, current_exe, cancel)
}

fn run_check_locked(
    url: &str,
    data_dir: &Path,
    now: u64,
    force: bool,
    current_exe: AppVersion,
    cancel: &AtomicBool,
) -> CheckOutcome {
    let local = inspect_local_catalog(data_dir, current_exe);
    let existing_meta = load_cache_meta(data_dir);
    let plan = plan_check(now, force, current_exe, &local, existing_meta.as_ref());

    match plan {
        CheckPlan::SkipFresh => CheckOutcome::Fresh,
        CheckPlan::SkipPendingExeUpdate(req) => CheckOutcome::ExeTooOld(req),
        CheckPlan::Fetch {
            if_none_match,
            if_modified_since,
            not_modified_exe_update,
        } => {
            let response = match http_get(
                url,
                if_none_match.as_deref(),
                if_modified_since.as_deref(),
                cancel,
            ) {
                Ok(resp) => resp,
                Err(err) => return CheckOutcome::Failed(err),
            };

            if cancel.load(Ordering::Acquire) {
                return CheckOutcome::Fresh;
            }

            match response {
                HttpResponse::Cancelled => CheckOutcome::Fresh,
                HttpResponse::NotModified {
                    etag,
                    last_modified,
                } => {
                    let prev = existing_meta.unwrap_or_default();
                    let next_meta = CacheMeta {
                        checked_at: now,
                        etag: etag.or(prev.etag),
                        last_modified: last_modified.or(prev.last_modified),
                        local_file_size: prev.local_file_size,
                        local_generated_at: prev.local_generated_at,
                        pending_exe_update: not_modified_exe_update.clone(),
                    };
                    let _ = save_cache_meta(data_dir, &next_meta);

                    if let Some(req) = not_modified_exe_update {
                        CheckOutcome::ExeTooOld(req)
                    } else {
                        let game_version = match &local.status {
                            CatalogStatus::Ready(m) => m.game_version.clone(),
                            _ => String::new(),
                        };
                        CheckOutcome::UpToDate { game_version }
                    }
                }
                HttpResponse::Ok {
                    body,
                    etag,
                    last_modified,
                } => match catalog::validate_catalog_bytes_for_version(&body, current_exe) {
                    CatalogValidation::Valid(new_meta) => {
                        let unchanged_ready = match &local.status {
                            CatalogStatus::Ready(old_meta) => {
                                old_meta == &new_meta && local.file_size == body.len() as u64
                            }
                            _ => false,
                        };
                        if !unchanged_ready
                            && let Err(err) =
                                atomic_write_bytes(&data_dir.join("catalog.bin"), &body)
                        {
                            return CheckOutcome::Failed(err);
                        }
                        let cache = CacheMeta {
                            checked_at: now,
                            etag,
                            last_modified,
                            local_file_size: body.len() as u64,
                            local_generated_at: new_meta.generated_at,
                            pending_exe_update: None,
                        };
                        let _ = save_cache_meta(data_dir, &cache);
                        if unchanged_ready {
                            CheckOutcome::UpToDate {
                                game_version: new_meta.game_version,
                            }
                        } else {
                            CheckOutcome::Updated(new_meta)
                        }
                    }
                    CatalogValidation::ExeTooOld(req) => {
                        let (local_size, local_gen) = match &local.status {
                            CatalogStatus::Ready(m) => (local.file_size, m.generated_at),
                            _ => (0, 0),
                        };
                        let cache = CacheMeta {
                            checked_at: now,
                            etag,
                            last_modified,
                            local_file_size: local_size,
                            local_generated_at: local_gen,
                            pending_exe_update: Some(req.clone()),
                        };
                        let _ = save_cache_meta(data_dir, &cache);
                        CheckOutcome::ExeTooOld(req)
                    }
                    CatalogValidation::CatalogTooOld {
                        max_version,
                        game_version,
                    } => CheckOutcome::CatalogTooOld {
                        max_version,
                        game_version,
                    },
                    CatalogValidation::Invalid(err) => CheckOutcome::Failed(err),
                },
            }
        }
    }
}

fn post_update_message(channel: &SharedChannel) {
    let raw = channel.notify_hwnd.load(Ordering::Acquire);
    if raw != 0 {
        let hwnd = HWND(raw as *mut c_void);
        let _ = unsafe {
            PostMessageW(
                Some(hwnd),
                main_window::CATALOG_UPDATE,
                WPARAM(0),
                LPARAM(0),
            )
        };
    }
}

fn start_check(state: &AppState, force: bool) {
    if state.main_window.borrow().closing {
        return;
    }
    if force && scan::running(state) {
        return;
    }
    if state.catalog_update.borrow().checking {
        return;
    }

    let data_dir = match file::data_directory() {
        Ok(dir) => dir,
        Err(err) => {
            if force {
                state.catalog_update.borrow_mut().feedback = Feedback::Failed(err);
                main_window::refresh(state);
            }
            return;
        }
    };

    let current_exe = AppVersion::current();
    let now = unix_now();
    let local = inspect_local_catalog(&data_dir, current_exe);
    let meta = load_cache_meta(&data_dir);
    let plan = plan_check(now, force, current_exe, &local, meta.as_ref());

    match plan {
        CheckPlan::SkipFresh => {
            let mut updater = state.catalog_update.borrow_mut();
            if updater.pending_exe_update.is_some() {
                updater.pending_exe_update = None;
                drop(updater);
                main_window::refresh(state);
            }
        }
        CheckPlan::SkipPendingExeUpdate(req) => {
            let main_hwnd = state.main_window.borrow().hwnd;
            let should_post = {
                let mut updater = state.catalog_update.borrow_mut();
                updater.pending_exe_update = Some(req.clone());
                updater.feedback = Feedback::ExeTooOld(req.clone());
                if !updater.prompted_exe_update {
                    updater
                        .channel
                        .notify_hwnd
                        .store(main_hwnd.0 as isize, Ordering::Release);
                    *updater.channel.pending.lock().unwrap() = Some(CompletedCheck {
                        manual: false,
                        outcome: CheckOutcome::ExeTooOld(req),
                    });
                    true
                } else {
                    false
                }
            };
            main_window::refresh(state);
            if should_post {
                let channel = state.catalog_update.borrow().channel.clone();
                post_update_message(&channel);
            }
        }
        CheckPlan::Fetch { .. } => {
            let main_hwnd = state.main_window.borrow().hwnd;
            let channel = {
                let mut updater = state.catalog_update.borrow_mut();
                updater.checking = true;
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
                .name("catalog-update".to_string())
                .spawn(move || {
                    let outcome = run_check_sync(
                        CATALOG_URL,
                        &data_dir,
                        now,
                        force,
                        current_exe,
                        &worker_channel.cancel,
                    );
                    *worker_channel.pending.lock().unwrap() = Some(CompletedCheck {
                        manual: force,
                        outcome,
                    });
                    post_update_message(&worker_channel);
                });

            match handle {
                Ok(h) => {
                    state.catalog_update.borrow_mut().worker = Some(h);
                }
                Err(err) => {
                    let mut updater = state.catalog_update.borrow_mut();
                    updater.checking = false;
                    if force {
                        updater.feedback = Feedback::Failed(with_detail(
                            error("error.network.update_failed"),
                            err.to_string(),
                        ));
                    }
                }
            }
            main_window::refresh(state);
        }
    }
}

pub fn start_auto(state: &AppState) {
    start_check(state, false);
}

pub fn start_force(state: &AppState) {
    start_check(state, true);
}

/// Ensure a valid, compatible `data/catalog.bin` exists for scanning, downloading automatically
/// when missing, invalid, or outdated (coordinating with any in-flight startup download).
pub fn ensure_catalog_for_scan(cancel: &AtomicBool) -> Result<ScanCatalog, Error> {
    let data_dir = file::data_directory()?;
    ensure_catalog_for_scan_with(CATALOG_URL, &data_dir, AppVersion::current(), cancel)
}

fn ensure_catalog_for_scan_with(
    url: &str,
    data_dir: &Path,
    current_exe: AppVersion,
    cancel: &AtomicBool,
) -> Result<ScanCatalog, Error> {
    let Some(_permit) = DownloadPermit::acquire(cancel) else {
        return Err(error("scan.stopped"));
    };

    let catalog_path = data_dir.join("catalog.bin");
    // Re-check after acquiring the permit in case a startup download just finished.
    if let Ok(loaded) = catalog::load_from_path(&catalog_path) {
        return Ok(loaded);
    }

    let outcome = run_check_locked(url, data_dir, unix_now(), true, current_exe, cancel);
    if cancel.load(Ordering::Acquire) {
        return Err(error("scan.stopped"));
    }

    match outcome {
        CheckOutcome::Fresh | CheckOutcome::UpToDate { .. } | CheckOutcome::Updated(_) => {
            catalog::load_from_path(&catalog_path)
        }
        CheckOutcome::ExeTooOld(req) => Err(catalog::exe_too_old_error(&req, current_exe)),
        CheckOutcome::CatalogTooOld { max_version, .. } => {
            Err(catalog::catalog_too_old_error(max_version, current_exe))
        }
        CheckOutcome::Failed(err) => Err(err),
    }
}

/// Re-sync cached `pending_exe_update` from `data/catalog.meta.json` (for example after a
/// scan-time auto-download discovered that the remote catalog requires a newer executable).
pub fn sync_pending_from_disk(state: &AppState) {
    let Ok(data_dir) = file::data_directory() else {
        return;
    };
    let current_exe = AppVersion::current();
    let local_status = catalog::inspect_metadata();
    let pending = match &local_status {
        CatalogStatus::ExeTooOld(req) => Some(req.clone()),
        _ => load_cache_meta(&data_dir)
            .and_then(|m| m.pending_exe_update)
            .filter(|req| !req.is_satisfied_by(current_exe)),
    };

    let mut prompt_req: Option<ExeUpdateRequirement> = None;
    {
        let mut updater = state.catalog_update.borrow_mut();
        updater.pending_exe_update = pending.clone();
        if let Some(req) = pending {
            updater.feedback = Feedback::ExeTooOld(req.clone());
            if !state.main_window.borrow().closing
                && !scan::running(state)
                && !updater.prompted_exe_update
            {
                updater.prompted_exe_update = true;
                prompt_req = Some(req);
            }
        }
    }
    main_window::refresh(state);
    if let Some(req) = prompt_req {
        prompt_exe_update(state, &req);
    }
}

pub fn open_releases(state: &AppState) {
    let hwnd = state.main_window.borrow().hwnd;
    let url = to_wide(RELEASES_URL);
    let result = unsafe {
        ShellExecuteW(
            Some(hwnd),
            w!("open"),
            PCWSTR(url.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (result.0 as isize) <= 32 {
        main_window::notify(state, error("error.open_failed"));
    }
}

pub fn prompt_exe_update(state: &AppState, req: &ExeUpdateRequirement) {
    let current = AppVersion::current();
    let app_name = to_wide(&i18n::tr(state, "app.name"));
    let instruction = to_wide(&i18n::tr(state, "catalog.update_prompt_title"));
    let body_text = if req.min_version.is_unbounded() {
        i18n::tr_with(
            state,
            "catalog.update_prompt_body_generic",
            vec![arg(current)],
        )
    } else if req.game_version.is_empty() {
        i18n::tr_with(
            state,
            "catalog.update_prompt_body_no_game",
            vec![arg(req.min_version), arg(current)],
        )
    } else {
        i18n::tr_with(
            state,
            "catalog.update_prompt_body",
            vec![arg(&req.game_version), arg(req.min_version), arg(current)],
        )
    };
    let content = to_wide(&body_text);
    let download_label = to_wide(&i18n::tr(state, "action.open_releases"));
    let later_label = to_wide(&i18n::tr(state, "action.later"));

    const ID_DOWNLOAD: i32 = 1001;
    const ID_LATER: i32 = 1002;
    let buttons = [
        TASKDIALOG_BUTTON {
            nButtonID: ID_DOWNLOAD,
            pszButtonText: PCWSTR(download_label.as_ptr()),
        },
        TASKDIALOG_BUTTON {
            nButtonID: ID_LATER,
            pszButtonText: PCWSTR(later_label.as_ptr()),
        },
    ];

    let hwnd = state.main_window.borrow().hwnd;
    let config = TASKDIALOGCONFIG {
        cbSize: std::mem::size_of::<TASKDIALOGCONFIG>() as u32,
        hwndParent: hwnd,
        dwFlags: TDF_ALLOW_DIALOG_CANCELLATION | TDF_POSITION_RELATIVE_TO_WINDOW,
        pszWindowTitle: PCWSTR(app_name.as_ptr()),
        Anonymous1: TASKDIALOGCONFIG_0 {
            pszMainIcon: TD_WARNING_ICON,
        },
        pszMainInstruction: PCWSTR(instruction.as_ptr()),
        pszContent: PCWSTR(content.as_ptr()),
        cButtons: buttons.len() as u32,
        pButtons: buttons.as_ptr(),
        nDefaultButton: ID_DOWNLOAD,
        ..Default::default()
    };

    let mut pressed = 0i32;
    if unsafe { TaskDialogIndirect(&config, Some(&mut pressed), None, None) }.is_ok()
        && pressed == ID_DOWNLOAD
    {
        open_releases(state);
    }
}

pub fn consume(state: &AppState) {
    let (completed, worker) = {
        let mut updater = state.catalog_update.borrow_mut();
        let completed = updater.channel.pending.lock().unwrap().take();
        let worker = if completed.is_some() {
            updater.checking = false;
            updater.worker.take()
        } else {
            None
        };
        (completed, worker)
    };

    if let Some(handle) = worker {
        let _ = handle.join();
    }

    let Some(completed) = completed else {
        return;
    };

    let local_status = catalog::inspect_metadata();
    state.main_window.borrow_mut().catalog_status = local_status.clone();

    let mut prompt_req: Option<ExeUpdateRequirement> = None;
    let mut main_notice: Option<Error> = None;

    {
        let mut updater = state.catalog_update.borrow_mut();
        match completed.outcome {
            CheckOutcome::Fresh => {
                updater.pending_exe_update = None;
            }
            CheckOutcome::UpToDate { game_version } => {
                updater.pending_exe_update = None;
                if completed.manual {
                    updater.feedback = Feedback::UpToDate { game_version };
                }
            }
            CheckOutcome::Updated(meta) => {
                updater.pending_exe_update = None;
                updater.feedback = Feedback::Updated {
                    game_version: meta.game_version.clone(),
                };
                if state.main_window.borrow().page == main_window::Page::Main {
                    main_notice = Some(Error {
                        message: message_with(
                            "catalog.updated_notice",
                            vec![arg(&meta.game_version)],
                        ),
                        ..Default::default()
                    });
                }
            }
            CheckOutcome::ExeTooOld(req) => {
                updater.pending_exe_update = Some(req.clone());
                updater.feedback = Feedback::ExeTooOld(req.clone());
                let closing = state.main_window.borrow().closing;
                if !closing
                    && !scan::running(state)
                    && (completed.manual || !updater.prompted_exe_update)
                {
                    updater.prompted_exe_update = true;
                    prompt_req = Some(req);
                }
            }
            CheckOutcome::CatalogTooOld { max_version, .. } => {
                updater.pending_exe_update = None;
                updater.feedback = Feedback::CatalogTooOld { max_version };
            }
            CheckOutcome::Failed(err) => {
                if let CatalogStatus::ExeTooOld(req) = &local_status {
                    let closing = state.main_window.borrow().closing;
                    if !closing
                        && !scan::running(state)
                        && (completed.manual || !updater.prompted_exe_update)
                    {
                        updater.prompted_exe_update = true;
                        prompt_req = Some(req.clone());
                    }
                } else if completed.manual || !matches!(local_status, CatalogStatus::Ready(_)) {
                    updater.feedback = Feedback::Failed(err);
                }
            }
        }
    }

    if let Some(notice) = main_notice {
        main_window::notify(state, notice);
    } else {
        main_window::refresh(state);
    }

    if let Some(req) = prompt_req {
        prompt_exe_update(state, &req);
    }
}

pub fn shutdown(state: &AppState) {
    let mut updater = state.catalog_update.borrow_mut();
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

    use crate::features::scan::catalog::tests::build_synthetic_catalog;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "counting-momo-test-{name}-{}-{}",
            std::process::id(),
            unix_now()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn plan_check_handles_cache_ttl_force_refresh_deletion_and_upgrade() {
        let cur = AppVersion::new(0, 3, 0);
        let ready = LocalCatalogInfo {
            status: CatalogStatus::Ready(CatalogMetadata {
                game_version: "3.0.1".to_string(),
                generated_at: 1000,
                min_exe_version: cur,
                max_exe_version: AppVersion::ZERO,
            }),
            file_size: 4096,
        };
        let meta = CacheMeta {
            checked_at: 10_000,
            etag: Some("\"v1\"".to_string()),
            last_modified: Some("Tue, 08 Dec 2026 03:51:39 GMT".to_string()),
            local_file_size: 4096,
            local_generated_at: 1000,
            pending_exe_update: None,
        };

        // Within 1 day -> auto check skips network.
        assert_eq!(
            plan_check(10_000 + CACHE_TTL_SECS - 1, false, cur, &ready, Some(&meta)),
            CheckPlan::SkipFresh
        );

        // At/after 1 day -> auto check uses conditional ETag / Last-Modified.
        assert_eq!(
            plan_check(10_000 + CACHE_TTL_SECS, false, cur, &ready, Some(&meta)),
            CheckPlan::Fetch {
                if_none_match: Some("\"v1\"".to_string()),
                if_modified_since: Some("Tue, 08 Dec 2026 03:51:39 GMT".to_string()),
                not_modified_exe_update: None,
            }
        );

        // Force refresh within 1 day still sends ETag / Last-Modified.
        assert_eq!(
            plan_check(10_050, true, cur, &ready, Some(&meta)),
            CheckPlan::Fetch {
                if_none_match: Some("\"v1\"".to_string()),
                if_modified_since: Some("Tue, 08 Dec 2026 03:51:39 GMT".to_string()),
                not_modified_exe_update: None,
            }
        );

        // Clock jumped backwards -> re-validates via ETag instead of staying fresh forever.
        assert_eq!(
            plan_check(9_000, false, cur, &ready, Some(&meta)),
            CheckPlan::Fetch {
                if_none_match: Some("\"v1\"".to_string()),
                if_modified_since: Some("Tue, 08 Dec 2026 03:51:39 GMT".to_string()),
                not_modified_exe_update: None,
            }
        );

        // User deleted catalog.bin -> unconditional GET even on force refresh.
        let missing = LocalCatalogInfo {
            status: CatalogStatus::Missing,
            file_size: 0,
        };
        assert_eq!(
            plan_check(10_050, true, cur, &missing, Some(&meta)),
            CheckPlan::Fetch {
                if_none_match: None,
                if_modified_since: None,
                not_modified_exe_update: None,
            }
        );

        // Pending exe update cached within 1 day -> SkipPendingExeUpdate for old exe,
        // conditional Fetch on force, unconditional Fetch once user upgraded exe.
        let req = ExeUpdateRequirement {
            min_version: AppVersion::new(0, 4, 0),
            game_version: "3.1.0".to_string(),
        };
        let pending_meta = CacheMeta {
            etag: Some("\"v2\"".to_string()),
            pending_exe_update: Some(req.clone()),
            ..meta.clone()
        };
        assert_eq!(
            plan_check(10_050, false, cur, &ready, Some(&pending_meta)),
            CheckPlan::SkipPendingExeUpdate(req.clone())
        );
        // Same pending exe update when catalog.bin is absent must not redownload on every activate.
        assert_eq!(
            plan_check(10_050, false, cur, &missing, Some(&pending_meta)),
            CheckPlan::SkipPendingExeUpdate(req.clone())
        );
        assert_eq!(
            plan_check(10_050, true, cur, &missing, Some(&pending_meta)),
            CheckPlan::Fetch {
                if_none_match: Some("\"v2\"".to_string()),
                if_modified_since: Some("Tue, 08 Dec 2026 03:51:39 GMT".to_string()),
                not_modified_exe_update: Some(req.clone()),
            }
        );
        assert_eq!(
            plan_check(
                10_050,
                false,
                AppVersion::new(0, 4, 0),
                &missing,
                Some(&pending_meta)
            ),
            CheckPlan::Fetch {
                if_none_match: None,
                if_modified_since: None,
                not_modified_exe_update: None,
            }
        );
        assert_eq!(
            plan_check(10_050, true, cur, &ready, Some(&pending_meta)),
            CheckPlan::Fetch {
                if_none_match: Some("\"v2\"".to_string()),
                if_modified_since: Some("Tue, 08 Dec 2026 03:51:39 GMT".to_string()),
                not_modified_exe_update: Some(req),
            }
        );
        assert_eq!(
            plan_check(
                10_050,
                false,
                AppVersion::new(0, 4, 0),
                &ready,
                Some(&pending_meta)
            ),
            CheckPlan::Fetch {
                if_none_match: None,
                if_modified_since: None,
                not_modified_exe_update: None,
            }
        );
    }

    struct MockServer {
        url: String,
        requests: Arc<AtomicUsize>,
        last_inm: Arc<Mutex<Option<String>>>,
        state: Arc<Mutex<MockResponse>>,
        stop: Arc<AtomicBool>,
        handle: Option<thread::JoinHandle<()>>,
    }

    #[derive(Clone)]
    struct MockResponse {
        etag: String,
        last_modified: String,
        body: Vec<u8>,
        status: u16,
    }

    impl MockServer {
        fn start(initial: MockResponse) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let requests = Arc::new(AtomicUsize::new(0));
            let last_inm = Arc::new(Mutex::new(None));
            let state = Arc::new(Mutex::new(initial));
            let stop = Arc::new(AtomicBool::new(false));

            let reqs_c = requests.clone();
            let inm_c = last_inm.clone();
            let state_c = state.clone();
            let stop_c = stop.clone();

            let handle = thread::spawn(move || {
                while !stop_c.load(Ordering::Acquire) {
                    let Ok((mut stream, _)) = listener.accept() else {
                        break;
                    };
                    if stop_c.load(Ordering::Acquire) {
                        break;
                    }
                    reqs_c.fetch_add(1, Ordering::AcqRel);
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut inm = None;
                    let mut line = String::new();
                    while reader.read_line(&mut line).unwrap_or(0) > 0 {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            break;
                        }
                        if let Some((k, v)) = trimmed.split_once(':')
                            && k.eq_ignore_ascii_case("if-none-match")
                        {
                            inm = Some(v.trim().to_string());
                        }
                        line.clear();
                    }
                    *inm_c.lock().unwrap() = inm.clone();

                    let resp = state_c.lock().unwrap().clone();
                    if resp.status != 200 {
                        let head = format!(
                            "HTTP/1.1 {} Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            resp.status
                        );
                        let _ = stream.write_all(head.as_bytes());
                    } else if inm.as_deref() == Some(resp.etag.as_str()) {
                        let head = format!(
                            "HTTP/1.1 304 Not Modified\r\nETag: {}\r\nLast-Modified: {}\r\nConnection: close\r\n\r\n",
                            resp.etag, resp.last_modified
                        );
                        let _ = stream.write_all(head.as_bytes());
                    } else {
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nETag: {}\r\nLast-Modified: {}\r\nConnection: close\r\n\r\n",
                            resp.body.len(),
                            resp.etag,
                            resp.last_modified
                        );
                        let _ = stream.write_all(head.as_bytes());
                        let _ = stream.write_all(&resp.body);
                    }
                    let _ = stream.flush();
                }
            });

            Self {
                url: format!("http://127.0.0.1:{port}/catalog.bin"),
                requests,
                last_inm,
                state,
                stop,
                handle: Some(handle),
            }
        }
    }

    impl Drop for MockServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            let addr = self
                .url
                .strip_prefix("http://")
                .unwrap()
                .split('/')
                .next()
                .unwrap();
            let _ = std::net::TcpStream::connect(addr);
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        }
    }

    #[test]
    fn winhttp_hot_update_etag_cache_deletion_and_exe_version_gate() {
        let dir = temp_dir("e2e");
        let cur = AppVersion::new(0, 3, 0);
        let cancel = AtomicBool::new(false);

        let cat_v1 = build_synthetic_catalog(2, cur, AppVersion::ZERO, "3.0.1", 1_796_701_500);
        let server = MockServer::start(MockResponse {
            etag: "\"etag-1\"".to_string(),
            last_modified: "Tue, 08 Dec 2026 03:51:39 GMT".to_string(),
            body: cat_v1.clone(),
            status: 200,
        });

        // 1. Missing local catalog -> downloads unconditionally and persists catalog + meta.
        let out1 = run_check_sync(&server.url, &dir, 100_000, false, cur, &cancel);
        assert!(matches!(out1, CheckOutcome::Updated(ref m) if m.game_version == "3.0.1"));
        assert_eq!(server.requests.load(Ordering::Acquire), 1);
        assert_eq!(*server.last_inm.lock().unwrap(), None);
        assert!(dir.join("catalog.bin").is_file());

        // 2. Within 1 day -> auto check skips network completely.
        let out2 = run_check_sync(&server.url, &dir, 100_000 + 3600, false, cur, &cancel);
        assert_eq!(out2, CheckOutcome::Fresh);
        assert_eq!(server.requests.load(Ordering::Acquire), 1);

        // 3. Force refresh within 1 day -> sends If-None-Match and receives 304 without redownload.
        let out3 = run_check_sync(&server.url, &dir, 100_000 + 3600, true, cur, &cancel);
        assert_eq!(
            out3,
            CheckOutcome::UpToDate {
                game_version: "3.0.1".to_string()
            }
        );
        assert_eq!(server.requests.load(Ordering::Acquire), 2);
        assert_eq!(
            server.last_inm.lock().unwrap().as_deref(),
            Some("\"etag-1\"")
        );

        // 4. User deletes catalog.bin -> force refresh ignores cached ETag and redownloads.
        fs::remove_file(dir.join("catalog.bin")).unwrap();
        let out4 = run_check_sync(&server.url, &dir, 100_000 + 3610, true, cur, &cancel);
        assert!(matches!(out4, CheckOutcome::Updated(ref m) if m.game_version == "3.0.1"));
        assert_eq!(server.requests.load(Ordering::Acquire), 3);
        assert_eq!(*server.last_inm.lock().unwrap(), None);

        // 5. Remote updates to a catalog requiring exe >= 0.4.0 -> keeps local 3.0.1 intact & reports ExeTooOld.
        let cat_v2 = build_synthetic_catalog(
            2,
            AppVersion::new(0, 4, 0),
            AppVersion::ZERO,
            "3.1.0",
            1_796_800_000,
        );
        *server.state.lock().unwrap() = MockResponse {
            etag: "\"etag-2\"".to_string(),
            last_modified: "Wed, 09 Dec 2026 03:51:39 GMT".to_string(),
            body: cat_v2,
            status: 200,
        };
        let out5 = run_check_sync(&server.url, &dir, 100_000 + 4000, true, cur, &cancel);
        assert_eq!(
            out5,
            CheckOutcome::ExeTooOld(ExeUpdateRequirement {
                min_version: AppVersion::new(0, 4, 0),
                game_version: "3.1.0".to_string(),
            })
        );
        // Existing local catalog.bin must remain intact (still 3.0.1).
        assert_eq!(fs::read(dir.join("catalog.bin")).unwrap(), cat_v1);

        // 6. Subsequent force refresh on old exe sends etag-2 -> 304 still surfaces ExeTooOld without redownload.
        let out6 = run_check_sync(&server.url, &dir, 100_000 + 4100, true, cur, &cancel);
        assert_eq!(
            out6,
            CheckOutcome::ExeTooOld(ExeUpdateRequirement {
                min_version: AppVersion::new(0, 4, 0),
                game_version: "3.1.0".to_string(),
            })
        );
        assert_eq!(
            server.last_inm.lock().unwrap().as_deref(),
            Some("\"etag-2\"")
        );

        // 7. Once exe upgrades to 0.4.0, auto check immediately downloads 3.1.0 unconditionally.
        let out7 = run_check_sync(
            &server.url,
            &dir,
            100_000 + 4200,
            false,
            AppVersion::new(0, 4, 0),
            &cancel,
        );
        assert!(matches!(out7, CheckOutcome::Updated(ref m) if m.game_version == "3.1.0"));
        assert_eq!(*server.last_inm.lock().unwrap(), None);

        // 8. Corrupt payload or HTTP 500 must NOT overwrite the valid local catalog.bin.
        let good_bytes = fs::read(dir.join("catalog.bin")).unwrap();
        *server.state.lock().unwrap() = MockResponse {
            etag: "\"etag-bad\"".to_string(),
            last_modified: "Thu, 10 Dec 2026 03:51:39 GMT".to_string(),
            body: b"<html>captive portal</html>".to_vec(),
            status: 200,
        };
        let out8 = run_check_sync(
            &server.url,
            &dir,
            100_000 + 4300,
            true,
            AppVersion::new(0, 4, 0),
            &cancel,
        );
        assert!(matches!(out8, CheckOutcome::Failed(_)));
        assert_eq!(fs::read(dir.join("catalog.bin")).unwrap(), good_bytes);

        *server.state.lock().unwrap() = MockResponse {
            etag: "\"etag-500\"".to_string(),
            last_modified: String::new(),
            body: Vec::new(),
            status: 500,
        };
        let out9 = run_check_sync(
            &server.url,
            &dir,
            100_000 + 4400,
            true,
            AppVersion::new(0, 4, 0),
            &cancel,
        );
        assert!(matches!(out9, CheckOutcome::Failed(_)));
        assert_eq!(fs::read(dir.join("catalog.bin")).unwrap(), good_bytes);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_catalog_for_scan_auto_downloads_when_missing() {
        let dir = temp_dir("scan-autodl");
        let cur = AppVersion::current();
        let cancel = AtomicBool::new(false);
        let cat_bytes = build_synthetic_catalog(2, cur, AppVersion::ZERO, "3.0.1", 1_796_701_500);
        let server = MockServer::start(MockResponse {
            etag: "\"scan-etag\"".to_string(),
            last_modified: "Tue, 08 Dec 2026 03:51:39 GMT".to_string(),
            body: cat_bytes,
            status: 200,
        });

        assert!(!dir.join("catalog.bin").exists());
        let loaded = ensure_catalog_for_scan_with(&server.url, &dir, cur, &cancel)
            .expect("scan should auto-download missing catalog");
        assert_eq!(loaded.meta.game_version, "3.0.1");
        assert!(dir.join("catalog.bin").is_file());
        assert_eq!(server.requests.load(Ordering::Acquire), 1);

        // Second call sees catalog already on disk -> zero HTTP requests.
        let loaded2 = ensure_catalog_for_scan_with(&server.url, &dir, cur, &cancel)
            .expect("second call uses local catalog");
        assert_eq!(loaded2.meta.game_version, "3.0.1");
        assert_eq!(server.requests.load(Ordering::Acquire), 1);

        let _ = fs::remove_dir_all(&dir);
    }
}
