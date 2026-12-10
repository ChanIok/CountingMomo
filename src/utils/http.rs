use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, GetLastError};
use windows::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_NO_PROXY, WINHTTP_ADDREQ_FLAG_ADD,
    WINHTTP_ADDREQ_FLAG_REPLACE, WINHTTP_FLAG_SECURE, WINHTTP_OPEN_REQUEST_FLAGS,
    WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_ETAG, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_LAST_MODIFIED, WINHTTP_QUERY_STATUS_CODE, WinHttpAddRequestHeaders,
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
};
use windows::core::{PCWSTR, w};

use crate::core::{Error, error, with_detail};
use crate::utils::string::{to_utf16, to_wide};

#[derive(Debug, Clone, Copy)]
pub struct Timeouts {
    pub resolve_ms: i32,
    pub connect_ms: i32,
    pub send_ms: i32,
    pub receive_ms: i32,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            resolve_ms: 10_000,
            connect_ms: 10_000,
            send_ms: 15_000,
            receive_ms: 30_000,
        }
    }
}

pub struct GetOptions<'a> {
    pub if_none_match: Option<&'a str>,
    pub if_modified_since: Option<&'a str>,
    pub max_bytes: usize,
    pub timeouts: Timeouts,
    pub error_key: &'static str,
}

impl<'a> GetOptions<'a> {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            if_none_match: None,
            if_modified_since: None,
            max_bytes,
            timeouts: Timeouts::default(),
            error_key: "error.network.update_failed",
        }
    }
}

pub enum HttpResponse {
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

struct ParsedUrl {
    https: bool,
    host: String,
    port: u16,
    path_and_query: String,
}

fn parse_url(url: &str, error_key: &str) -> Result<ParsedUrl, Error> {
    let (https, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(with_detail(error(error_key), "unsupported URL scheme"));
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
                .map_err(|_| with_detail(error(error_key), "invalid port"))?;
            (h.to_string(), port)
        }
        _ => (authority.to_string(), default_port),
    };

    if host.is_empty() {
        return Err(with_detail(error(error_key), "empty URL host"));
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
    fn new(raw: *mut c_void, op: &str, error_key: &str) -> Result<Self, Error> {
        if raw.is_null() {
            let code = unsafe { GetLastError().0 };
            return Err(with_detail(error(error_key), format!("{op}: {code}")));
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

fn add_request_header(req: &WinHttpHandle, header: &str, error_key: &str) -> Result<(), Error> {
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
            error(error_key),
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

pub fn get(
    url: &str,
    options: &GetOptions<'_>,
    cancel: &AtomicBool,
    mut on_progress: Option<&mut dyn FnMut(u64, Option<u64>)>,
) -> Result<HttpResponse, Error> {
    if cancel.load(Ordering::Acquire) {
        return Ok(HttpResponse::Cancelled);
    }

    let error_key = options.error_key;
    let parsed = parse_url(url, error_key)?;
    let ua = to_wide(&format!("CountingMomo/{}", env!("COUNTING_MOMO_VERSION")));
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
        error_key,
    )?;

    let _ = unsafe {
        WinHttpSetTimeouts(
            session.raw(),
            options.timeouts.resolve_ms,
            options.timeouts.connect_ms,
            options.timeouts.send_ms,
            options.timeouts.receive_ms,
        )
    };

    let host_w = to_wide(&parsed.host);
    let conn = WinHttpHandle::new(
        unsafe { WinHttpConnect(session.raw(), PCWSTR(host_w.as_ptr()), parsed.port, 0) },
        "WinHttpConnect",
        error_key,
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
        error_key,
    )?;

    add_request_header(&req, "Accept-Encoding: identity", error_key)?;
    if let Some(etag) = options
        .if_none_match
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        add_request_header(&req, &format!("If-None-Match: {etag}"), error_key)?;
    }
    if let Some(lm) = options
        .if_modified_since
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        add_request_header(&req, &format!("If-Modified-Since: {lm}"), error_key)?;
    }

    unsafe { WinHttpSendRequest(req.raw(), None, None, 0, 0, 0) }.map_err(|_| {
        let code = unsafe { GetLastError().0 };
        with_detail(error(error_key), format!("WinHttpSendRequest: {code}"))
    })?;

    unsafe { WinHttpReceiveResponse(req.raw(), std::ptr::null_mut()) }.map_err(|_| {
        let code = unsafe { GetLastError().0 };
        with_detail(error(error_key), format!("WinHttpReceiveResponse: {code}"))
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
            error(error_key),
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
        return Err(with_detail(error(error_key), format!("HTTP {status}")));
    }

    let content_length =
        query_header_string(&req, WINHTTP_QUERY_CONTENT_LENGTH).and_then(|s| s.parse::<u64>().ok());
    if let Some(cl) = content_length
        && cl > options.max_bytes as u64
    {
        return Err(with_detail(
            error(error_key),
            format!("response too large: {cl} bytes"),
        ));
    }

    let mut body = Vec::with_capacity(
        content_length
            .map(|cl| (cl as usize).min(8 * 1024 * 1024))
            .unwrap_or(0),
    );
    if let Some(cb) = on_progress.as_deref_mut() {
        cb(0, content_length);
    }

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
            with_detail(error(error_key), format!("WinHttpReadData: {code}"))
        })?;
        if bytes_read == 0 {
            break;
        }
        if body.len() + bytes_read as usize > options.max_bytes {
            return Err(with_detail(
                error(error_key),
                "response exceeded size limit",
            ));
        }
        body.extend_from_slice(&chunk[..bytes_read as usize]);
        if let Some(cb) = on_progress.as_deref_mut() {
            cb(body.len() as u64, content_length);
        }
    }

    if let Some(cl) = content_length
        && body.len() as u64 != cl
    {
        return Err(with_detail(
            error(error_key),
            format!("incomplete download: {} / {} bytes", body.len(), cl),
        ));
    }

    Ok(HttpResponse::Ok {
        body,
        etag,
        last_modified,
    })
}
