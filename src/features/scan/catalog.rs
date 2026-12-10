use std::fmt;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::System::Time::SystemTimeToTzSpecificLocalTime;

use crate::core::{Error, arg, error, error_with, with_detail};
use crate::utils::file;
use crate::utils::string::path_utf8;
use crate::vision::BgrImage;

const MAGIC: &[u8; 4] = b"N5CM";
const FORMAT_VERSION: u16 = 2;
const FLAG_ZLIB: u16 = 1;
const HEADER_PREFIX_LEN: usize = 20;
const HEADER_FIXED_LEN: usize = 33;
const MAX_GAME_VERSION_LEN: usize = 64;

/// Reference-space coordinate mapping scaled uniformly to the shorter axis (1920x1080 base).
#[derive(Debug, Clone, Copy)]
pub struct UiTransform {
    pub width: i32,
    pub height: i32,
    pub scale: f64,
    pub design_w: f64,
    pub design_h: f64,
    pub center_dx: f64,
    pub center_dy: f64,
}

impl UiTransform {
    pub fn new(width: i32, height: i32) -> Self {
        let w = width.max(1) as f64;
        let h = height.max(1) as f64;
        let scale = (w / 1920.0).min(h / 1080.0);
        let design_w = w / scale;
        let design_h = h / scale;
        Self {
            width,
            height,
            scale,
            design_w,
            design_h,
            center_dx: (design_w - 1920.0) * 0.5,
            center_dy: (design_h - 1080.0) * 0.5,
        }
    }

    pub fn px(&self, dx: f64) -> f64 {
        dx * self.scale
    }

    pub fn py(&self, dy: f64) -> f64 {
        dy * self.scale
    }

    pub fn point(&self, dx: f64, dy: f64) -> windows::Win32::Foundation::POINT {
        windows::Win32::Foundation::POINT {
            x: (dx * self.scale)
                .round()
                .clamp(0.0, (self.width - 1) as f64) as i32,
            y: (dy * self.scale)
                .round()
                .clamp(0.0, (self.height - 1) as f64) as i32,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CatalogItem {
    pub obfs_id: u32,
    pub quality: u8,
    pub prop: u8,
    pub icon_idx: usize,
}

#[derive(Debug, Clone)]
pub struct RejuvCategory {
    pub minor: u16,
    pub items: Vec<CatalogItem>,
}

#[derive(Debug, Clone)]
pub struct SuitComponent {
    pub obfs_id: u32,
    pub icon_idx: usize,
}

#[derive(Debug, Clone)]
pub struct SuitEntry {
    pub obfs_id: u32,
    pub classification: u8,
    pub quality: u8,
    pub prop: u8,
    pub portrait: Vec<u8>,
    pub comps: Vec<SuitComponent>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct AppVersion {
    pub major: u16,
    pub minor: u16,
    pub patch: u16,
}

impl AppVersion {
    #[cfg(test)]
    pub const ZERO: Self = Self {
        major: 0,
        minor: 0,
        patch: 0,
    };

    #[cfg(test)]
    pub const fn new(major: u16, minor: u16, patch: u16) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    pub const fn is_unbounded(self) -> bool {
        self.major == 0 && self.minor == 0 && self.patch == 0
    }

    pub fn from_le_bytes(bytes: &[u8]) -> Self {
        Self {
            major: u16::from_le_bytes([bytes[0], bytes[1]]),
            minor: u16::from_le_bytes([bytes[2], bytes[3]]),
            patch: u16::from_le_bytes([bytes[4], bytes[5]]),
        }
    }

    #[cfg(test)]
    pub fn to_le_bytes(self) -> [u8; 6] {
        let a = self.major.to_le_bytes();
        let b = self.minor.to_le_bytes();
        let c = self.patch.to_le_bytes();
        [a[0], a[1], b[0], b[1], c[0], c[1]]
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let mut parts = raw.trim().split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        let patch = parts.next()?.parse().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
        })
    }

    pub fn current() -> Self {
        Self::parse(env!("COUNTING_MOMO_VERSION"))
            .expect("build.rs validates COUNTING_MOMO_VERSION as X.Y.Z")
    }
}

impl fmt::Display for AppVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExeUpdateRequirement {
    pub min_version: AppVersion,
    pub game_version: String,
}

impl ExeUpdateRequirement {
    pub fn is_satisfied_by(&self, current: AppVersion) -> bool {
        !self.min_version.is_unbounded() && current >= self.min_version
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CatalogMetadata {
    pub game_version: String,
    pub generated_at: u64,
    pub min_exe_version: AppVersion,
    pub max_exe_version: AppVersion,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum CatalogStatus {
    Ready(CatalogMetadata),
    ExeTooOld(ExeUpdateRequirement),
    CatalogTooOld {
        max_version: AppVersion,
        game_version: String,
    },
    #[default]
    Missing,
    Invalid,
}

#[derive(Debug, Clone)]
pub enum CatalogValidation {
    Valid(CatalogMetadata),
    ExeTooOld(ExeUpdateRequirement),
    CatalogTooOld {
        max_version: AppVersion,
        game_version: String,
    },
    Invalid(Error),
}

#[derive(Debug, Clone)]
pub struct ScanCatalog {
    pub meta: CatalogMetadata,
    pub icon_sz: usize,
    pub suit_w: usize,
    pub suit_h: usize,
    pub digit_w: usize,
    pub digit_h: usize,
    pub q_w: usize,
    pub q_h: usize,
    pub digits: [Vec<u8>; 10],
    pub make_question: Vec<u8>,
    pub rejuv_categories: Vec<RejuvCategory>,
    pub suits: Vec<SuitEntry>,
    pub rare_pieces: Vec<CatalogItem>,
    pub aromas: Vec<CatalogItem>,
    pub momo_cloaks: Vec<CatalogItem>,
    pub icon_pool: Vec<Vec<u8>>,
}

#[derive(Debug, Clone, Copy)]
pub struct IconMatch {
    #[allow(dead_code)]
    pub item_index: usize,
    #[allow(dead_code)]
    pub obfs_id: u32,
    pub score: f64,
    #[allow(dead_code)]
    pub margin: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct ResolvedMatch {
    pub obfs_id: u32,
    pub score: f64,
    pub margin: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct SuitMatch {
    pub suit_index: usize,
    #[allow(dead_code)]
    pub obfs_id: u32,
    pub score: f64,
    pub margin: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct LevelReading {
    pub level: u8,
    pub confidence: f64,
}

pub fn rejuv_category_key(minor: u16) -> &'static str {
    match minor {
        210 => "hair",
        290 => "dresses",
        220 => "outerwear",
        230 => "tops",
        242 => "bottoms",
        250 => "socks",
        260 => "shoes",
        271 => "hair_accessories",
        272 => "headwear",
        273 => "earrings",
        274 => "neckwear",
        275 => "bracelets",
        276 => "chokers",
        277 => "gloves",
        292 => "face_decorations",
        293 => "chest_accessories",
        294 => "pendants",
        295 => "backpieces",
        296 => "rings",
        270 => "arm_decorations",
        278 => "handhelds",
        279 => "body_paint",
        287 => "shapeshifting_accessories",
        _ => "hair",
    }
}

pub fn catalog_path() -> Result<PathBuf, Error> {
    Ok(file::executable_directory()?
        .join("data")
        .join("catalog.bin"))
}

pub fn resolve_catalog_path() -> Result<PathBuf, Error> {
    let path = catalog_path()?;
    if path.is_file() {
        return Ok(path);
    }
    Err(with_detail(
        error("error.catalog.unavailable"),
        format!("missing catalog: {}", path_utf8(&path)),
    ))
}

pub fn load() -> Result<ScanCatalog, Error> {
    let path = resolve_catalog_path()?;
    load_from_path(&path)
}

pub fn load_from_path(path: &Path) -> Result<ScanCatalog, Error> {
    let bytes = fs::read(path)
        .map_err(|err| with_detail(error("error.catalog.unavailable"), err.to_string()))?;
    parse_catalog(&bytes)
}

pub fn inspect_metadata() -> CatalogStatus {
    let Ok(path) = resolve_catalog_path() else {
        return CatalogStatus::Missing;
    };
    inspect_metadata_from_path(&path)
}

pub fn inspect_metadata_from_path(path: &Path) -> CatalogStatus {
    inspect_metadata_for_version(path, AppVersion::current())
}

pub fn inspect_metadata_for_version(path: &Path, current_exe: AppVersion) -> CatalogStatus {
    let Ok(mut file) = File::open(path) else {
        return CatalogStatus::Missing;
    };
    let mut buf = [0u8; HEADER_FIXED_LEN + MAX_GAME_VERSION_LEN];
    let mut read = 0;
    while read < buf.len() {
        match file.read(&mut buf[read..]) {
            Ok(0) => break,
            Ok(n) => read += n,
            Err(_) => return CatalogStatus::Invalid,
        }
    }
    match parse_header_for_version(&buf[..read], current_exe) {
        Ok(header) => CatalogStatus::Ready(header.meta),
        Err(HeaderError::ExeTooOld(req)) => CatalogStatus::ExeTooOld(req),
        Err(HeaderError::CatalogTooOld {
            max_version,
            game_version,
        }) => CatalogStatus::CatalogTooOld {
            max_version,
            game_version,
        },
        Err(HeaderError::Invalid(_)) => CatalogStatus::Invalid,
    }
}

fn unix_secs_to_utc_parts(secs: u64) -> (u16, u16, u16, u16, u16, u16) {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = (rem / 3600) as u16;
    let minute = ((rem % 3600) / 60) as u16;
    let second = (rem % 60) as u16;

    // Howard Hinnant's civil_from_days: exact Unix-day to proleptic Gregorian Y-M-D conversion.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u16;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u16;
    let year = (y + i64::from(month <= 2)) as u16;

    (year, month, day, hour, minute, second)
}

#[cfg(test)]
pub fn format_utc_timestamp(unix_secs: u64) -> String {
    let (year, month, day, hour, minute, _) = unix_secs_to_utc_parts(unix_secs);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}")
}

pub fn format_local_timestamp(unix_secs: u64) -> String {
    let (year, month, day, hour, minute, second) = unix_secs_to_utc_parts(unix_secs);
    let utc = SYSTEMTIME {
        wYear: year,
        wMonth: month,
        wDay: day,
        wHour: hour,
        wMinute: minute,
        wSecond: second,
        ..Default::default()
    };
    let mut local = SYSTEMTIME::default();
    if unsafe { SystemTimeToTzSpecificLocalTime(None, &utc, &mut local) }.is_ok() {
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute
        )
    } else {
        format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}")
    }
}

struct CatalogHeader {
    meta: CatalogMetadata,
    flags: u16,
    raw_len: usize,
    payload_offset: usize,
}

enum HeaderError {
    ExeTooOld(ExeUpdateRequirement),
    CatalogTooOld {
        max_version: AppVersion,
        game_version: String,
    },
    Invalid(Error),
}

pub fn exe_too_old_error(req: &ExeUpdateRequirement, current_exe: AppVersion) -> Error {
    if req.min_version.is_unbounded() {
        with_detail(
            error("error.catalog.exe_too_old"),
            format!("exe_too_old: current={current_exe}"),
        )
    } else {
        with_detail(
            error_with(
                "error.catalog.exe_too_old_version",
                vec![arg(req.min_version)],
            ),
            format!(
                "exe_too_old: required={} current={current_exe}",
                req.min_version
            ),
        )
    }
}

pub fn catalog_too_old_error(max_version: AppVersion, current_exe: AppVersion) -> Error {
    with_detail(
        error("error.catalog.unavailable"),
        format!("catalog_too_old: max={max_version} current={current_exe}"),
    )
}

impl HeaderError {
    fn into_error(self, current_exe: AppVersion) -> Error {
        match self {
            HeaderError::ExeTooOld(req) => exe_too_old_error(&req, current_exe),
            HeaderError::CatalogTooOld { max_version, .. } => {
                catalog_too_old_error(max_version, current_exe)
            }
            HeaderError::Invalid(err) => err,
        }
    }
}

fn parse_header_for_version(
    bytes: &[u8],
    current_exe: AppVersion,
) -> Result<CatalogHeader, HeaderError> {
    if bytes.len() < HEADER_PREFIX_LEN || &bytes[0..4] != MAGIC {
        return Err(HeaderError::Invalid(error("error.catalog.unavailable")));
    }
    let version = u16::from_le_bytes([bytes[4], bytes[5]]);
    let flags = u16::from_le_bytes([bytes[6], bytes[7]]);
    if version < FORMAT_VERSION {
        return Err(HeaderError::Invalid(with_detail(
            error("error.catalog.unavailable"),
            format!("unsupported version {version}"),
        )));
    }

    // Bytes 0..20 form the stable version-negotiation prefix across v2+ formats.
    let min_exe_version = AppVersion::from_le_bytes(&bytes[8..14]);
    let max_exe_version = AppVersion::from_le_bytes(&bytes[14..20]);
    if version > FORMAT_VERSION {
        return Err(HeaderError::ExeTooOld(ExeUpdateRequirement {
            min_version: min_exe_version,
            game_version: String::new(),
        }));
    }

    if bytes.len() < HEADER_FIXED_LEN {
        return Err(HeaderError::Invalid(error("error.catalog.unavailable")));
    }
    if !min_exe_version.is_unbounded()
        && !max_exe_version.is_unbounded()
        && min_exe_version > max_exe_version
    {
        return Err(HeaderError::Invalid(error("error.catalog.unavailable")));
    }

    let raw_len = u32::from_le_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]) as usize;
    let generated_at = u64::from_le_bytes(bytes[24..32].try_into().unwrap());
    let ver_len = bytes[32] as usize;
    let payload_offset = HEADER_FIXED_LEN + ver_len;
    if generated_at == 0
        || ver_len == 0
        || ver_len > MAX_GAME_VERSION_LEN
        || payload_offset > bytes.len()
    {
        return Err(HeaderError::Invalid(error("error.catalog.unavailable")));
    }

    let game_version = std::str::from_utf8(&bytes[HEADER_FIXED_LEN..payload_offset])
        .map_err(|_| HeaderError::Invalid(error("error.catalog.unavailable")))?
        .trim();
    if game_version.is_empty() {
        return Err(HeaderError::Invalid(error("error.catalog.unavailable")));
    }

    if !min_exe_version.is_unbounded() && current_exe < min_exe_version {
        return Err(HeaderError::ExeTooOld(ExeUpdateRequirement {
            min_version: min_exe_version,
            game_version: game_version.to_string(),
        }));
    }
    if !max_exe_version.is_unbounded() && current_exe > max_exe_version {
        return Err(HeaderError::CatalogTooOld {
            max_version: max_exe_version,
            game_version: game_version.to_string(),
        });
    }

    Ok(CatalogHeader {
        meta: CatalogMetadata {
            game_version: game_version.to_string(),
            generated_at,
            min_exe_version,
            max_exe_version,
        },
        flags,
        raw_len,
        payload_offset,
    })
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        if self.pos + n > self.buf.len() {
            return Err(error("error.catalog.unavailable"));
        }
        let slice = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, Error> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, Error> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
}

pub fn parse_catalog(bytes: &[u8]) -> Result<ScanCatalog, Error> {
    let current = AppVersion::current();
    parse_catalog_for_version(bytes, current).map_err(|err| err.into_error(current))
}

pub fn validate_catalog_bytes_for_version(
    bytes: &[u8],
    current_exe: AppVersion,
) -> CatalogValidation {
    match parse_catalog_for_version(bytes, current_exe) {
        Ok(cat) => CatalogValidation::Valid(cat.meta),
        Err(HeaderError::ExeTooOld(req)) => CatalogValidation::ExeTooOld(req),
        Err(HeaderError::CatalogTooOld {
            max_version,
            game_version,
        }) => CatalogValidation::CatalogTooOld {
            max_version,
            game_version,
        },
        Err(HeaderError::Invalid(err)) => CatalogValidation::Invalid(err),
    }
}

fn parse_catalog_for_version(
    bytes: &[u8],
    current_exe: AppVersion,
) -> Result<ScanCatalog, HeaderError> {
    let header = parse_header_for_version(bytes, current_exe)?;
    let encoded = &bytes[header.payload_offset..];

    let payload_owned;
    let payload: &[u8] = if (header.flags & FLAG_ZLIB) != 0 {
        payload_owned = miniz_oxide::inflate::decompress_to_vec_zlib(encoded).map_err(|err| {
            HeaderError::Invalid(with_detail(
                error("error.catalog.unavailable"),
                format!("{err:?}"),
            ))
        })?;
        &payload_owned
    } else {
        encoded
    };

    if payload.len() != header.raw_len {
        return Err(HeaderError::Invalid(with_detail(
            error("error.catalog.unavailable"),
            format!("length mismatch: {} != {}", payload.len(), header.raw_len),
        )));
    }

    parse_payload(payload, header.meta).map_err(HeaderError::Invalid)
}

fn parse_payload(payload: &[u8], meta: CatalogMetadata) -> Result<ScanCatalog, Error> {
    let mut r = Reader::new(payload);
    let icon_sz = r.u8()? as usize;
    let suit_w = r.u8()? as usize;
    let suit_h = r.u8()? as usize;
    let digit_w = r.u8()? as usize;
    let digit_h = r.u8()? as usize;
    let q_w = r.u8()? as usize;
    let q_h = r.u8()? as usize;

    if icon_sz == 0
        || suit_w == 0
        || suit_h == 0
        || digit_w == 0
        || digit_h == 0
        || q_w == 0
        || q_h == 0
    {
        return Err(error("error.catalog.unavailable"));
    }

    let mut digits: [Vec<u8>; 10] = std::array::from_fn(|_| Vec::new());
    for slot in &mut digits {
        *slot = r.take(digit_w * digit_h)?.to_vec();
    }
    let make_question = r.take(q_w * q_h)?.to_vec();

    let rejuv_count = r.u16()? as usize;
    let mut rejuv_categories = Vec::with_capacity(rejuv_count);
    for _ in 0..rejuv_count {
        let minor = r.u16()?;
        let count = r.u16()? as usize;
        let mut items = Vec::with_capacity(count);
        for _ in 0..count {
            items.push(CatalogItem {
                obfs_id: r.u32()?,
                quality: r.u8()?,
                prop: r.u8()?,
                icon_idx: r.u32()? as usize,
            });
        }
        rejuv_categories.push(RejuvCategory { minor, items });
    }

    let suit_count = r.u16()? as usize;
    let mut suits = Vec::with_capacity(suit_count);
    for _ in 0..suit_count {
        let obfs_id = r.u32()?;
        let classification = r.u8()?;
        let quality = r.u8()?;
        let prop = r.u8()?;
        let portrait = r.take(suit_w * suit_h * 4)?.to_vec();
        let comp_count = r.u8()? as usize;
        let mut comps = Vec::with_capacity(comp_count);
        for _ in 0..comp_count {
            comps.push(SuitComponent {
                obfs_id: r.u32()?,
                icon_idx: r.u32()? as usize,
            });
        }
        suits.push(SuitEntry {
            obfs_id,
            classification,
            quality,
            prop,
            portrait,
            comps,
        });
    }

    let rare_count = r.u16()? as usize;
    let mut rare_pieces = Vec::with_capacity(rare_count);
    for _ in 0..rare_count {
        rare_pieces.push(CatalogItem {
            obfs_id: r.u32()?,
            quality: r.u8()?,
            prop: r.u8()?,
            icon_idx: r.u32()? as usize,
        });
    }

    let aroma_count = r.u16()? as usize;
    let mut aromas = Vec::with_capacity(aroma_count);
    for _ in 0..aroma_count {
        aromas.push(CatalogItem {
            obfs_id: r.u32()?,
            quality: 0,
            prop: 0,
            icon_idx: r.u32()? as usize,
        });
    }

    let cloak_count = r.u16()? as usize;
    let mut momo_cloaks = Vec::with_capacity(cloak_count);
    for _ in 0..cloak_count {
        momo_cloaks.push(CatalogItem {
            obfs_id: r.u32()?,
            quality: 0,
            prop: 0,
            icon_idx: r.u32()? as usize,
        });
    }

    let pool_count = r.u32()? as usize;
    let icon_bytes = icon_sz * icon_sz * 4;
    let mut icon_pool = Vec::with_capacity(pool_count);
    for _ in 0..pool_count {
        icon_pool.push(r.take(icon_bytes)?.to_vec());
    }

    // Validate every icon index up front so runtime matching never panics.
    for cat in &rejuv_categories {
        for it in &cat.items {
            if it.icon_idx >= icon_pool.len() {
                return Err(error("error.catalog.unavailable"));
            }
        }
    }
    for suit in &suits {
        for comp in &suit.comps {
            if comp.icon_idx >= icon_pool.len() {
                return Err(error("error.catalog.unavailable"));
            }
        }
    }
    for it in rare_pieces.iter().chain(&aromas).chain(&momo_cloaks) {
        if it.icon_idx >= icon_pool.len() {
            return Err(error("error.catalog.unavailable"));
        }
    }

    Ok(ScanCatalog {
        meta,
        icon_sz,
        suit_w,
        suit_h,
        digit_w,
        digit_h,
        q_w,
        q_h,
        digits,
        make_question,
        rejuv_categories,
        suits,
        rare_pieces,
        aromas,
        momo_cloaks,
        icon_pool,
    })
}

/// Area-box downsample a BGR region into packed RGB (`tw * th * 3`).
pub fn downsample_bgr_to_rgb(
    bgr: &BgrImage,
    rx: f64,
    ry: f64,
    rw: f64,
    rh: f64,
    tw: usize,
    th: usize,
) -> Vec<u8> {
    let mut out = vec![0u8; tw * th * 3];
    let sw = bgr.width();
    let sh = bgr.height();
    if sw == 0 || sh == 0 || rw <= 0.0 || rh <= 0.0 {
        return out;
    }
    let data = bgr.as_bytes();

    for ty in 0..th {
        let y0 = ry + (ty as f64 * rh) / th as f64;
        let y1 = ry + ((ty + 1) as f64 * rh) / th as f64;
        let iy0 = (y0.floor() as isize).max(0) as usize;
        let iy1 = (y1.ceil() as isize).clamp(0, sh as isize) as usize;

        for tx in 0..tw {
            let x0 = rx + (tx as f64 * rw) / tw as f64;
            let x1 = rx + ((tx + 1) as f64 * rw) / tw as f64;
            let ix0 = (x0.floor() as isize).max(0) as usize;
            let ix1 = (x1.ceil() as isize).clamp(0, sw as isize) as usize;

            let mut r = 0.0f64;
            let mut g = 0.0f64;
            let mut b = 0.0f64;
            let mut wsum = 0.0f64;

            for y in iy0..iy1 {
                let wy = ((y + 1) as f64).min(y1) - (y as f64).max(y0);
                if wy <= 0.0 {
                    continue;
                }
                let row_base = y * sw;
                for x in ix0..ix1 {
                    let wx = ((x + 1) as f64).min(x1) - (x as f64).max(x0);
                    if wx <= 0.0 {
                        continue;
                    }
                    let w = wx * wy;
                    let off = (row_base + x) * 3;
                    b += data[off] as f64 * w;
                    g += data[off + 1] as f64 * w;
                    r += data[off + 2] as f64 * w;
                    wsum += w;
                }
            }

            if wsum > 0.0 {
                let dst = (ty * tw + tx) * 3;
                out[dst] = (r / wsum).round().clamp(0.0, 255.0) as u8;
                out[dst + 1] = (g / wsum).round().clamp(0.0, 255.0) as u8;
                out[dst + 2] = (b / wsum).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

/// Inclusive-start, exclusive-end sub-rectangle within a downsampled `icon_sz x icon_sz` patch,
/// excluding outer card frames or overlays from both background estimation and ZNCC scoring.
#[derive(Debug, Clone, Copy)]
pub struct IconBounds {
    pub x0: usize,
    pub x1: usize,
    pub y0: usize,
    pub y1: usize,
}

impl IconBounds {
    pub const fn new(x0: usize, x1: usize, y0: usize, y1: usize) -> Self {
        Self { x0, x1, y0, y1 }
    }

    fn clamped(self, sz: usize) -> Self {
        let x1 = self.x1.min(sz);
        let y1 = self.y1.min(sz);
        let x0 = self.x0.min(x1);
        let y0 = self.y0.min(y1);
        Self { x0, x1, y0, y1 }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct VerticalBg {
    pub top: [f64; 3],
    pub bot: [f64; 3],
}

impl VerticalBg {
    pub const fn flat(rgb: [f64; 3]) -> Self {
        Self { top: rgb, bot: rgb }
    }

    #[inline]
    pub fn at(self, u: f64) -> [f64; 3] {
        [
            self.top[0] + (self.bot[0] - self.top[0]) * u,
            self.top[1] + (self.bot[1] - self.top[1]) * u,
            self.top[2] + (self.bot[2] - self.top[2]) * u,
        ]
    }
}

fn median_rgb(rs: &mut [u8], gs: &mut [u8], bs: &mut [u8]) -> [f64; 3] {
    if rs.is_empty() {
        return [0.0; 3];
    }
    rs.sort_unstable();
    gs.sort_unstable();
    bs.sort_unstable();
    let mid = rs.len() / 2;
    [rs[mid] as f64, gs[mid] as f64, bs[mid] as f64]
}

pub fn estimate_border_bg(cap_rgb: &[u8], w: usize, h: usize) -> [f64; 3] {
    if w == 0 || h == 0 {
        return [0.0; 3];
    }
    let mut rs = Vec::with_capacity(2 * (w + h));
    let mut gs = Vec::with_capacity(2 * (w + h));
    let mut bs = Vec::with_capacity(2 * (w + h));
    for y in 0..h {
        for x in 0..w {
            if x == 0 || x + 1 == w || y == 0 || y + 1 == h {
                let o = (y * w + x) * 3;
                rs.push(cap_rgb[o]);
                gs.push(cap_rgb[o + 1]);
                bs.push(cap_rgb[o + 2]);
            }
        }
    }
    median_rgb(&mut rs, &mut gs, &mut bs)
}

/// Estimate a linear top-to-bottom background gradient from the upper and lower border bands
/// of `x0..x1, y0..y1`, detrending card parchment/backdrop gradients without stored templates.
fn estimate_region_vertical_bg(
    cap_rgb: &[u8],
    stride_w: usize,
    x0: usize,
    x1: usize,
    y0: usize,
    y1: usize,
) -> VerticalBg {
    if x1 <= x0 || y1 <= y0 {
        return VerticalBg::flat([0.0; 3]);
    }
    let span = x1 - x0;
    let mut r_top = Vec::with_capacity(span + 6);
    let mut g_top = Vec::with_capacity(span + 6);
    let mut b_top = Vec::with_capacity(span + 6);
    let mut r_bot = Vec::with_capacity(span + 6);
    let mut g_bot = Vec::with_capacity(span + 6);
    let mut b_bot = Vec::with_capacity(span + 6);

    for x in x0..x1 {
        let ot = (y0 * stride_w + x) * 3;
        r_top.push(cap_rgb[ot]);
        g_top.push(cap_rgb[ot + 1]);
        b_top.push(cap_rgb[ot + 2]);

        let ob = ((y1 - 1) * stride_w + x) * 3;
        r_bot.push(cap_rgb[ob]);
        g_bot.push(cap_rgb[ob + 1]);
        b_bot.push(cap_rgb[ob + 2]);
    }

    let side_rows = 3.min((y1 - y0).saturating_sub(1));
    for dy in 1..=side_rows {
        for x in [x0, x1 - 1] {
            let ot = ((y0 + dy) * stride_w + x) * 3;
            r_top.push(cap_rgb[ot]);
            g_top.push(cap_rgb[ot + 1]);
            b_top.push(cap_rgb[ot + 2]);

            let ob = ((y1 - 1 - dy) * stride_w + x) * 3;
            r_bot.push(cap_rgb[ob]);
            g_bot.push(cap_rgb[ob + 1]);
            b_bot.push(cap_rgb[ob + 2]);
        }
    }

    VerticalBg {
        top: median_rgb(&mut r_top, &mut g_top, &mut b_top),
        bot: median_rgb(&mut r_bot, &mut g_bot, &mut b_bot),
    }
}

/// Joint RGB ZNCC minus optional foreground chroma L1 penalty (`chroma_weight > 0` separates
/// same-silhouette recolors in Glow Up without hurting sepia-tinted Sketches cards).
pub fn score_icon(
    cap_rgb: &[u8],
    bg_grad: VerticalBg,
    tpl_rgba: &[u8],
    sz: usize,
    bounds: IconBounds,
    chroma_weight: f64,
) -> f64 {
    let b = bounds.clamped(sz);
    let n = ((b.x1 - b.x0) * (b.y1 - b.y0)) as f64;
    if n <= 1.0 {
        return 0.0;
    }
    let y_span = (b.y1 - 1 - b.y0).max(1) as f64;
    let mut sum_c = [0.0f64; 3];
    let mut sum_t = [0.0f64; 3];
    let mut sq_c = [0.0f64; 3];
    let mut sq_t = [0.0f64; 3];
    let mut dot = [0.0f64; 3];
    let mut chroma_sum = 0.0f64;
    let mut fg_count = 0usize;

    for y in b.y0..b.y1 {
        let bg = bg_grad.at((y - b.y0) as f64 / y_span);
        for x in b.x0..b.x1 {
            let idx = y * sz + x;
            let co = idx * 3;
            let to = idx * 4;
            let cr = cap_rgb[co] as f64;
            let cg = cap_rgb[co + 1] as f64;
            let cb = cap_rgb[co + 2] as f64;

            let a_u8 = tpl_rgba[to + 3];
            let alpha = a_u8 as f64 / 255.0;
            let inv = 1.0 - alpha;
            let tr = tpl_rgba[to] as f64 * alpha + bg[0] * inv;
            let tg = tpl_rgba[to + 1] as f64 * alpha + bg[1] * inv;
            let tb = tpl_rgba[to + 2] as f64 * alpha + bg[2] * inv;

            let c = [cr, cg, cb];
            let t = [tr, tg, tb];
            for ch in 0..3 {
                sum_c[ch] += c[ch];
                sum_t[ch] += t[ch];
                sq_c[ch] += c[ch] * c[ch];
                sq_t[ch] += t[ch] * t[ch];
                dot[ch] += c[ch] * t[ch];
            }

            if chroma_weight > 0.0 && a_u8 >= 200 {
                chroma_sum += ((cr - cg) - (tr - tg)).abs() + ((cr - cb) - (tr - tb)).abs();
                fg_count += 1;
            }
        }
    }

    let mut num = 0.0;
    let mut var_c = 0.0;
    let mut var_t = 0.0;
    for ch in 0..3 {
        num += dot[ch] - (sum_c[ch] * sum_t[ch]) / n;
        var_c += (sq_c[ch] - (sum_c[ch] * sum_c[ch]) / n).max(0.0);
        var_t += (sq_t[ch] - (sum_t[ch] * sum_t[ch]) / n).max(0.0);
    }
    let den = (var_c * var_t).sqrt();
    let zncc = if den > 1e-6 { num / den } else { 0.0 };

    let chroma_penalty = if chroma_weight > 0.0 && fg_count > 0 {
        chroma_weight * (chroma_sum / fg_count as f64)
    } else {
        0.0
    };
    zncc - chroma_penalty
}

/// Match a captured 24x24 RGB icon patch against a slice of catalog items.
pub fn match_items(
    cap_rgb: &[u8],
    items: &[CatalogItem],
    catalog: &ScanCatalog,
    bounds: IconBounds,
    chroma_weight: f64,
) -> Option<IconMatch> {
    if items.is_empty() {
        return None;
    }
    let b = bounds.clamped(catalog.icon_sz);
    let bg = estimate_region_vertical_bg(cap_rgb, catalog.icon_sz, b.x0, b.x1, b.y0, b.y1);
    let mut best_idx = 0usize;
    let mut best_score = f64::NEG_INFINITY;
    let mut second_score = f64::NEG_INFINITY;

    for (idx, item) in items.iter().enumerate() {
        let s = score_icon(
            cap_rgb,
            bg,
            &catalog.icon_pool[item.icon_idx],
            catalog.icon_sz,
            b,
            chroma_weight,
        );
        if s > best_score {
            second_score = best_score;
            best_score = s;
            best_idx = idx;
        } else if s > second_score {
            second_score = s;
        }
    }

    let margin = if second_score.is_finite() {
        best_score - second_score
    } else {
        best_score
    };
    Some(IconMatch {
        item_index: best_idx,
        obfs_id: items[best_idx].obfs_id,
        score: best_score,
        margin,
    })
}

/// Compute full score vector for one captured icon against a candidate slice (used for 1-to-1 resolution).
pub fn score_all_items(
    cap_rgb: &[u8],
    items: &[CatalogItem],
    catalog: &ScanCatalog,
    bounds: IconBounds,
    chroma_weight: f64,
) -> Vec<f64> {
    let b = bounds.clamped(catalog.icon_sz);
    let bg = estimate_region_vertical_bg(cap_rgb, catalog.icon_sz, b.x0, b.x1, b.y0, b.y1);
    items
        .iter()
        .map(|item| {
            score_icon(
                cap_rgb,
                bg,
                &catalog.icon_pool[item.icon_idx],
                catalog.icon_sz,
                b,
                chroma_weight,
            )
        })
        .collect()
}

/// Resolve a category's captured cards 1-to-1 against its catalog items via exact global maximum-weight
/// bipartite matching (Kuhn-Munkres / Hungarian algorithm). Guarantees no two cards in the same category
/// map to the same item ID and avoids greedy local-optimum swaps.
pub fn resolve_unique_matches(
    card_scores: &[Vec<f64>],
    items: &[CatalogItem],
    min_score: f64,
) -> Vec<Option<(u32, f64)>> {
    resolve_unique_matches_with_margins(card_scores, items, min_score, f64::NEG_INFINITY)
        .into_iter()
        .map(|opt| opt.map(|m| (m.obfs_id, m.score)))
        .collect()
}

/// Like `resolve_unique_matches`, and for every matched card whose score is below `margin_score_ceiling`
/// computes its exact 1-to-1 assignment margin: the minimum global objective drop if that `(card, item)`
/// edge is forbidden (covering all unassigned items, 2-swaps, and multi-step alternating chains), also
/// bounded by `score - s_unassigned` for unassigned items below `min_score`.
pub fn resolve_unique_matches_with_margins(
    card_scores: &[Vec<f64>],
    items: &[CatalogItem],
    min_score: f64,
    margin_score_ceiling: f64,
) -> Vec<Option<ResolvedMatch>> {
    let n_cards = card_scores.len();
    let n_items = items.len();
    let mut assigned: Vec<Option<ResolvedMatch>> = vec![None; n_cards];
    if n_cards == 0 || n_items == 0 {
        return assigned;
    }

    let transposed = n_cards > n_items;
    let rows = n_cards.min(n_items);
    let base_cols = n_cards.max(n_items);
    // For square matrices, append 1 zero-weight dummy column so `cols > rows` always holds; this
    // guarantees an unmatched column (`v == 0`) exists, keeping `u[i] <= max_w` and `v[j] <= 0`
    // and allowing `edge_removal_margin` to model leaving a row unmatched cleanly.
    let cols = base_cols + usize::from(n_cards == n_items);
    let min_floor = min_score.max(0.05);

    // Quantize positive eligible weights to exact i64 to eliminate floating-point drift in dual potentials.
    const SCALE: f64 = 1_000_000.0;
    let mut weights = vec![0i64; rows * cols];
    let mut max_w = 0i64;
    for r in 0..rows {
        let base = r * cols;
        for c in 0..base_cols {
            let (card_idx, item_idx) = if transposed { (c, r) } else { (r, c) };
            let raw = card_scores[card_idx]
                .get(item_idx)
                .copied()
                .unwrap_or(f64::NEG_INFINITY);
            if raw.is_finite() && raw >= min_score {
                let w = ((raw - min_score + min_floor) * SCALE).round().max(1.0) as i64;
                weights[base + c] = w;
                if w > max_w {
                    max_w = w;
                }
            }
        }
    }
    if max_w <= 0 {
        return assigned;
    }

    let mut u = vec![0i64; rows + 1];
    let mut v = vec![0i64; cols + 1];
    let mut p = vec![0usize; cols + 1];
    let mut way = vec![0usize; cols + 1];
    let mut minv = vec![0i64; cols + 1];
    let mut used = vec![false; cols + 1];

    for i in 1..=rows {
        p[0] = i;
        let mut j0 = 0usize;
        minv.fill(i64::MAX / 4);
        used.fill(false);

        loop {
            used[j0] = true;
            let i0 = p[j0];
            let mut delta = i64::MAX / 4;
            let mut j1 = 0usize;
            let row_base = (i0 - 1) * cols;
            for j in 1..=cols {
                if !used[j] {
                    let cur = (max_w - weights[row_base + (j - 1)]) - u[i0] - v[j];
                    if cur < minv[j] {
                        minv[j] = cur;
                        way[j] = j0;
                    }
                    if minv[j] < delta {
                        delta = minv[j];
                        j1 = j;
                    }
                }
            }
            for j in 0..=cols {
                if used[j] {
                    u[p[j]] += delta;
                    v[j] -= delta;
                } else {
                    minv[j] -= delta;
                }
            }
            j0 = j1;
            if p[j0] == 0 {
                break;
            }
        }

        loop {
            let j1 = way[j0];
            p[j0] = p[j1];
            j0 = j1;
            if j0 == 0 {
                break;
            }
        }
    }

    let mut match_col = vec![0usize; rows + 1];
    let mut item_owner: Vec<Option<usize>> = vec![None; n_items];
    let mut matched_pairs: Vec<(usize, usize, usize, usize, f64)> = Vec::with_capacity(rows);
    for (j, &i) in p.iter().enumerate().skip(1) {
        if i == 0 {
            continue;
        }
        match_col[i] = j;
        if j > base_cols {
            continue;
        }
        let (card_idx, item_idx) = if transposed {
            (j - 1, i - 1)
        } else {
            (i - 1, j - 1)
        };
        let raw = card_scores[card_idx]
            .get(item_idx)
            .copied()
            .unwrap_or(f64::NEG_INFINITY);
        if raw.is_finite() && raw >= min_score {
            item_owner[item_idx] = Some(card_idx);
            matched_pairs.push((card_idx, item_idx, i, j, raw));
        }
    }

    for (card_idx, item_idx, r0, c0, raw) in matched_pairs {
        let margin = if raw < margin_score_ceiling {
            let drop =
                edge_removal_margin(r0, c0, rows, cols, &weights, max_w, &u, &v, &p, &match_col);
            let mut m = drop as f64 / SCALE;
            for (k, &s_ik) in card_scores[card_idx].iter().enumerate() {
                if k != item_idx && item_owner[k].is_none() && s_ik.is_finite() {
                    m = m.min(raw - s_ik);
                }
            }
            m.max(0.0)
        } else {
            f64::INFINITY
        };
        assigned[card_idx] = Some(ResolvedMatch {
            obfs_id: items[item_idx].obfs_id,
            score: raw,
            margin,
        });
    }

    assigned
}

/// Exact minimum decrease in global Hungarian matching weight when forbidding matched edge `(r0, c0)`
/// (1-based indices into the `(rows x cols)` Hungarian problem with `cols > rows`, optimal duals `u, v`,
/// column matching `p`, and row matching `match_col`).
///
/// The symmetric difference `M Δ M'` is either:
/// 1. An alternating cycle `r0 -> ... -> c0` (`cycle_drop`), or
/// 2. A forward alternating path `r0 -> ... -> unmatched col` (`fwd_unmatched`) combined with a
///    backward alternating path `c0 <- ... <- c_drop` that frees `c_drop` instead of `c0` (`bwd_drop`).
#[allow(clippy::too_many_arguments)]
fn edge_removal_margin(
    r0: usize,
    c0: usize,
    rows: usize,
    cols: usize,
    weights: &[i64],
    max_w: i64,
    u: &[i64],
    v: &[i64],
    p: &[usize],
    match_col: &[usize],
) -> i64 {
    const INF: i64 = i64::MAX / 4;

    // 1. Forward Dijkstra from `r0` (forbidding edge `r0 -> c0`): finds `cycle_drop` and `fwd_unmatched`.
    let mut dist = vec![INF; cols + 1];
    let mut vis = vec![false; cols + 1];
    let r0_base = (r0 - 1) * cols;
    for j in 1..=cols {
        if j != c0 {
            dist[j] = ((max_w - weights[r0_base + (j - 1)]) - u[r0] - v[j]).max(0);
        }
    }

    let mut cycle_drop = INF;
    let mut fwd_unmatched = INF;
    for _ in 0..cols {
        let mut best_j = 0usize;
        let mut best_d = INF;
        for j in 1..=cols {
            if !vis[j] && dist[j] < best_d {
                best_d = dist[j];
                best_j = j;
            }
        }
        if best_j == 0 || best_d >= cycle_drop {
            break;
        }
        vis[best_j] = true;

        if best_j == c0 {
            cycle_drop = cycle_drop.min(best_d);
            continue;
        }
        let i = p[best_j];
        if i == 0 {
            fwd_unmatched = fwd_unmatched.min(best_d);
            continue;
        }

        let row_base = (i - 1) * cols;
        for j2 in 1..=cols {
            if !vis[j2] {
                let rc = ((max_w - weights[row_base + (j2 - 1)]) - u[i] - v[j2]).max(0);
                let cand = best_d + rc;
                if cand < dist[j2] {
                    dist[j2] = cand;
                }
            }
        }
    }

    if fwd_unmatched >= cycle_drop {
        return cycle_drop;
    }

    // 2. Backward Dijkstra from `c0` over matched rows: finds `min (dist_b[i] - v[match_col[i]])`.
    let mut dist_b = vec![INF; rows + 1];
    let mut vis_b = vec![false; rows + 1];
    dist_b[r0] = 0;

    let mut bwd_drop = INF;
    for _ in 0..rows {
        let mut best_i = 0usize;
        let mut best_d = INF;
        for i in 1..=rows {
            if !vis_b[i] && dist_b[i] < best_d {
                best_d = dist_b[i];
                best_i = i;
            }
        }
        if best_i == 0 || best_d >= bwd_drop || fwd_unmatched + best_d >= cycle_drop {
            break;
        }
        vis_b[best_i] = true;

        let col = match_col[best_i];
        bwd_drop = bwd_drop.min((best_d - v[col]).max(0));

        for i2 in 1..=rows {
            if !vis_b[i2] {
                let rc = ((max_w - weights[(i2 - 1) * cols + (col - 1)]) - u[i2] - v[col]).max(0);
                let cand = best_d + rc;
                if cand < dist_b[i2] {
                    dist_b[i2] = cand;
                }
            }
        }
    }

    cycle_drop.min(fwd_unmatched.saturating_add(bwd_drop))
}

fn suit_portrait_interior(w: usize, h: usize, max_y: usize) -> (usize, usize, usize, usize) {
    let y1 = h.min(max_y);
    // Exclude the curved outer arch (`y < 2`) and white vertical card borders (`x == 0`, `x == w - 1`)
    // so low-contrast pastel outfits are not swamped by card-frame edges.
    if w >= 6 && y1 >= 6 {
        (1, w - 1, 2, y1)
    } else {
        (0, w, 0, y1)
    }
}

fn estimate_suit_interior_bg(cap_rgb: &[u8], w: usize, h: usize, max_y: usize) -> VerticalBg {
    let (x0, x1, y0, y1) = suit_portrait_interior(w, h, max_y);
    let mid_y = (y0 + y1) / 2;
    let mut r_top = Vec::new();
    let mut g_top = Vec::new();
    let mut b_top = Vec::new();
    let mut r_bot = Vec::new();
    let mut g_bot = Vec::new();
    let mut b_bot = Vec::new();

    for y in y0..y1 {
        for x in x0..x1 {
            if (x < 4 && y >= 13) || (x >= 12 && y < 4) {
                continue;
            }
            if x == x0 || x + 1 == x1 || y == y0 {
                let o = (y * w + x) * 3;
                if y < mid_y {
                    r_top.push(cap_rgb[o]);
                    g_top.push(cap_rgb[o + 1]);
                    b_top.push(cap_rgb[o + 2]);
                } else {
                    r_bot.push(cap_rgb[o]);
                    g_bot.push(cap_rgb[o + 1]);
                    b_bot.push(cap_rgb[o + 2]);
                }
            }
        }
    }

    if r_top.len() >= 3 && r_bot.len() >= 3 {
        VerticalBg {
            top: median_rgb(&mut r_top, &mut g_top, &mut b_top),
            bot: median_rgb(&mut r_bot, &mut g_bot, &mut b_bot),
        }
    } else {
        r_top.extend_from_slice(&r_bot);
        g_top.extend_from_slice(&g_bot);
        b_top.extend_from_slice(&b_bot);
        if r_top.is_empty() {
            VerticalBg::flat(estimate_border_bg(cap_rgb, w, h))
        } else {
            VerticalBg::flat(median_rgb(&mut r_top, &mut g_top, &mut b_top))
        }
    }
}

pub fn score_suit_portrait(
    cap_rgb: &[u8],
    bg_grad: VerticalBg,
    tpl_rgba: &[u8],
    w: usize,
    h: usize,
    max_y: usize,
) -> f64 {
    let (x0, x1, y0, y1) = suit_portrait_interior(w, h, max_y);
    let y_span = (y1.saturating_sub(1).saturating_sub(y0)).max(1) as f64;
    let mut sum_c = [0.0f64; 3];
    let mut sum_t = [0.0f64; 3];
    let mut sq_c = [0.0f64; 3];
    let mut sq_t = [0.0f64; 3];
    let mut dot = [0.0f64; 3];
    let mut count = 0.0f64;

    for y in y0..y1 {
        let bg = bg_grad.at((y - y0) as f64 / y_span);
        for x in x0..x1 {
            if (x < 4 && y >= 13) || (x >= 12 && y < 4) {
                continue;
            }
            let idx = y * w + x;
            let co = idx * 3;
            let to = idx * 4;
            let alpha = tpl_rgba[to + 3] as f64 / 255.0;
            let inv = 1.0 - alpha;
            let t = [
                tpl_rgba[to] as f64 * alpha + bg[0] * inv,
                tpl_rgba[to + 1] as f64 * alpha + bg[1] * inv,
                tpl_rgba[to + 2] as f64 * alpha + bg[2] * inv,
            ];
            for ch in 0..3 {
                let c = cap_rgb[co + ch] as f64;
                sum_c[ch] += c;
                sum_t[ch] += t[ch];
                sq_c[ch] += c * c;
                sq_t[ch] += t[ch] * t[ch];
                dot[ch] += c * t[ch];
            }
            count += 1.0;
        }
    }
    if count <= 1.0 {
        return 0.0;
    }

    let mut zncc = 0.0;
    for ch in 0..3 {
        let num = dot[ch] - (sum_c[ch] * sum_t[ch]) / count;
        let var_c = (sq_c[ch] - (sum_c[ch] * sum_c[ch]) / count).max(0.0);
        let var_t = (sq_t[ch] - (sum_t[ch] * sum_t[ch]) / count).max(0.0);
        let den = (var_c * var_t).sqrt();
        if den > 1e-6 {
            zncc += num / den;
        }
    }
    zncc / 3.0
}

pub fn match_suit_portrait(
    bgr: &BgrImage,
    rx: f64,
    ry: f64,
    rw: f64,
    rh: f64,
    catalog: &ScanCatalog,
    max_y: usize,
) -> Option<SuitMatch> {
    match_suit_portrait_filtered(bgr, rx, ry, rw, rh, catalog, max_y, None)
}

#[allow(clippy::too_many_arguments)]
pub fn match_suit_portrait_filtered(
    bgr: &BgrImage,
    rx: f64,
    ry: f64,
    rw: f64,
    rh: f64,
    catalog: &ScanCatalog,
    max_y: usize,
    allowed_classes: Option<&[u8]>,
) -> Option<SuitMatch> {
    if catalog.suits.is_empty() {
        return None;
    }
    let cap_rgb = downsample_bgr_to_rgb(bgr, rx, ry, rw, rh, catalog.suit_w, catalog.suit_h);
    let bg = estimate_suit_interior_bg(&cap_rgb, catalog.suit_w, catalog.suit_h, max_y);
    let mut best_idx: Option<usize> = None;
    let mut best_score = f64::NEG_INFINITY;
    let mut second_score = f64::NEG_INFINITY;

    for (idx, suit) in catalog.suits.iter().enumerate() {
        if let Some(classes) = allowed_classes
            && !classes.contains(&suit.classification)
        {
            continue;
        }
        let s = score_suit_portrait(
            &cap_rgb,
            bg,
            &suit.portrait,
            catalog.suit_w,
            catalog.suit_h,
            max_y,
        );
        if s > best_score {
            second_score = best_score;
            best_score = s;
            best_idx = Some(idx);
        } else if s > second_score {
            second_score = s;
        }
    }

    let best_idx = best_idx?;
    let margin = if second_score.is_finite() {
        best_score - second_score
    } else {
        best_score
    };
    Some(SuitMatch {
        suit_index: best_idx,
        obfs_id: catalog.suits[best_idx].obfs_id,
        score: best_score,
        margin,
    })
}

fn zncc_u8(a: &[u8], b: &[u8]) -> f64 {
    let n = a.len().min(b.len());
    if n <= 1 {
        return 0.0;
    }
    let nf = n as f64;
    let mut sa = 0.0;
    let mut sb = 0.0;
    let mut sqa = 0.0;
    let mut sqb = 0.0;
    let mut dot = 0.0;
    for i in 0..n {
        let x = a[i] as f64;
        let y = b[i] as f64;
        sa += x;
        sb += y;
        sqa += x * x;
        sqb += y * y;
        dot += x * y;
    }
    let num = dot - (sa * sb) / nf;
    let va = (sqa - (sa * sa) / nf).max(0.0);
    let vb = (sqb - (sb * sb) / nf).max(0.0);
    let den = (va * vb).sqrt();
    if den > 1e-6 { num / den } else { 0.0 }
}

/// Detect the central '?' placeholder inside a suit crafting component icon box.
pub fn score_make_question(
    bgr: &BgrImage,
    rx: f64,
    ry: f64,
    rw: f64,
    rh: f64,
    catalog: &ScanCatalog,
) -> f64 {
    let rgb = downsample_bgr_to_rgb(bgr, rx, ry, rw, rh, catalog.q_w, catalog.q_h);
    let mut gray = Vec::with_capacity(catalog.q_w * catalog.q_h);
    for px in rgb.as_chunks::<3>().0 {
        let l = (0.299 * px[0] as f64 + 0.587 * px[1] as f64 + 0.114 * px[2] as f64)
            .round()
            .clamp(0.0, 255.0) as u8;
        gray.push(l);
    }
    zncc_u8(&gray, &catalog.make_question)
}

/// Design-space texture statistics (resolution-independent horizontal gradient).
#[derive(Debug, Clone, Copy, Default)]
pub struct RegionTextureStats {
    pub std: f64,
    pub range: f64,
    pub hgrad: f64,
}

#[inline]
fn sample_luma_design(bgr: &BgrImage, ui: &UiTransform, dx: f64, dy: f64) -> f64 {
    let sw = bgr.width() as i32;
    let sh = bgr.height() as i32;
    if sw <= 0 || sh <= 0 {
        return 0.0;
    }
    let ix = (ui.px(dx).round() as i32).clamp(0, sw - 1) as usize;
    let iy = (ui.py(dy).round() as i32).clamp(0, sh - 1) as usize;
    let data = bgr.as_bytes();
    let o = (iy * bgr.width() + ix) * 3;
    0.299 * data[o + 2] as f64 + 0.587 * data[o + 1] as f64 + 0.114 * data[o] as f64
}

/// Resolution-independent luma mean, stddev, range, and horizontal gradient (2 design-px step).
pub fn region_texture_stats(
    bgr: &BgrImage,
    ui: &UiTransform,
    dx: f64,
    dy: f64,
    dw: f64,
    dh: f64,
) -> RegionTextureStats {
    if bgr.width() == 0 || bgr.height() == 0 || dw <= 2.0 || dh <= 0.0 {
        return RegionTextureStats::default();
    }
    let mut sum = 0.0;
    let mut sq = 0.0;
    let mut mn = 255.0f64;
    let mut mx = 0.0f64;
    let mut grad = 0.0;
    let mut count = 0usize;
    let mut grad_count = 0usize;

    let mut y = dy;
    let y_end = dy + dh;
    let x_end = dx + dw;
    while y < y_end {
        let mut x = dx;
        let mut prev_l: Option<f64> = None;
        while x < x_end {
            let l = sample_luma_design(bgr, ui, x, y);
            sum += l;
            sq += l * l;
            if l < mn {
                mn = l;
            }
            if l > mx {
                mx = l;
            }
            if let Some(pl) = prev_l {
                grad += (l - pl).abs();
                grad_count += 1;
            }
            prev_l = Some(l);
            count += 1;
            x += 2.0;
        }
        y += 2.0;
    }

    if count == 0 {
        return RegionTextureStats::default();
    }
    let n = count as f64;
    let mean = sum / n;
    let std = (sq / n - mean * mean).max(0.0).sqrt();
    let hgrad = if grad_count > 0 {
        grad / grad_count as f64
    } else {
        0.0
    };
    RegionTextureStats {
        std,
        range: (mx - mn).max(0.0),
        hgrad,
    }
}

/// Detect whether a Glow Up grid cell contains a card via both its level text band
/// (`y+215..257`) and attribute-pill/star band (`y+278..304`). Requiring both rejects floating 3D
/// background bubbles that happen to cross one band (bubble pill std<=3.5, hgrad<=0.4 vs real
/// cards pill std>=44, hgrad>=7.3).
pub fn has_rejuv_card(
    bgr: &BgrImage,
    ui: &UiTransform,
    card_dx: f64,
    card_dy: f64,
) -> (bool, RegionTextureStats) {
    let stats = region_texture_stats(bgr, ui, card_dx + 36.0, card_dy + 215.0, 192.0, 42.0);
    let pill = region_texture_stats(bgr, ui, card_dx + 16.0, card_dy + 278.0, 210.0, 26.0);
    let present = stats.std >= 14.0 && stats.hgrad >= 4.0 && pill.std >= 16.0 && pill.hgrad >= 2.5;
    (present, stats)
}

/// Detect whether a Sketches item grid cell contains a card via its
/// star/attribute/name band (`y+240..360`). Covers bright uncrafted cards (std>=18, range>=119,
/// hgrad>=4.2) vs empty parchment (std<=5.3, range<=73, hgrad<=2.3).
pub fn has_dress_card(
    bgr: &BgrImage,
    ui: &UiTransform,
    card_dx: f64,
    card_dy: f64,
) -> (bool, RegionTextureStats) {
    let stats = region_texture_stats(bgr, ui, card_dx + 35.0, card_dy + 240.0, 220.0, 120.0);
    let present = stats.std >= 10.0 && stats.range >= 85.0 && stats.hgrad >= 3.1;
    (present, stats)
}

/// Detect whether a Sketches outfit grid cell contains a suit card via its
/// star/attribute/progress band (`y+315..410`). Real cards (completed, in-progress, and locked)
/// have std>=25, range>=148, hgrad>=4.6 vs empty parchment std<=4, range<=75, hgrad<=1.8.
pub fn has_suit_card(
    bgr: &BgrImage,
    ui: &UiTransform,
    card_dx: f64,
    card_dy: f64,
) -> (bool, RegionTextureStats) {
    let stats = region_texture_stats(bgr, ui, card_dx + 30.0, card_dy + 315.0, 240.0, 95.0);
    let present = stats.std >= 11.0 && stats.range >= 90.0 && stats.hgrad >= 2.8;
    (present, stats)
}

/// Visual scrollbar state for vertically scrollable card grids.
#[derive(Debug, Clone, Copy, Default)]
pub struct ScrollbarState {
    pub present: bool,
    pub at_top: bool,
    pub at_bottom: bool,
    pub track_samples: usize,
    pub thumb_samples: usize,
    pub track_below_thumb: usize,
    pub first_thumb_y: f64,
    pub last_thumb_y: f64,
}

/// Detect presence and thumb position of a vertical list scrollbar around `center_x`.
/// Dark translucent track (`sb <= 0.78 * bg && bg - sb >= 18`) and bright thumb (`sb >= 175 && sb - bg >= 10`).
/// Accepts a strong dark track (`>= 15` samples), a track + thumb pair (`>= 5` track and `>= 12` thumb
/// samples), or a long contiguous thumb (`>= 25` samples spanning `>= 45%` of the viewport height)
/// when a barely scrollable list pushes the short remaining dark track into the bottom fade mask.
/// `bottom_y` should be the widget's real viewport bottom (never a faded `p=0` track end), so a thumb
/// dimmed prematurely by the bottom fade mask cannot falsely report `at_bottom`.
pub fn detect_scrollbar(
    bgr: &BgrImage,
    ui: &UiTransform,
    center_x: f64,
    top_y: f64,
    bottom_y: f64,
) -> ScrollbarState {
    if bgr.width() == 0 || bgr.height() == 0 || bottom_y <= top_y + 40.0 {
        return ScrollbarState::default();
    }

    let avg_sb = |x: f64, y: f64| -> f64 {
        (sample_luma_design(bgr, ui, x - 1.0, y)
            + sample_luma_design(bgr, ui, x, y)
            + sample_luma_design(bgr, ui, x + 1.0, y))
            / 3.0
    };
    let bg_at = |x: f64, y: f64| -> f64 {
        // A local glint on one side must not hide a continuous thumb.
        let mut samples =
            [-16.0, -12.0, -8.0, 8.0, 12.0, 16.0].map(|dx| sample_luma_design(bgr, ui, x + dx, y));
        samples.sort_unstable_by(f64::total_cmp);
        (samples[2] + samples[3]) * 0.5
    };

    let mut best_x = center_x;
    let mut best_contrast = -1.0f64;
    for dx in -6..=6 {
        let x = center_x + dx as f64;
        let mut c = 0.0;
        let mut y = top_y + 16.0;
        while y <= bottom_y - 16.0 {
            c += (avg_sb(x, y) - bg_at(x, y)).abs();
            y += 8.0;
        }
        if c > best_contrast {
            best_contrast = c;
            best_x = x;
        }
    }

    let mut track_ys: Vec<f64> = Vec::new();
    let mut raw_thumb_ys: Vec<f64> = Vec::new();
    let mut y = top_y + 10.0;
    while y <= bottom_y - 10.0 {
        let sb = avg_sb(best_x, y);
        let bg = bg_at(best_x, y);
        if sb <= bg * 0.78 && (bg - sb) >= 18.0 {
            track_ys.push(y);
        } else if (sb >= 175.0 && (sb - bg) >= 10.0) || (sb >= 210.0 && (sb - bg) >= 6.0) {
            raw_thumb_ys.push(y);
        }
        y += 4.0;
    }

    // Keep the longest contiguous thumb cluster (tolerating short bright-bg dips) to ignore stray sparkles.
    let mut best_run: &[f64] = &[];
    let mut run_start = 0usize;
    for i in 1..=raw_thumb_ys.len() {
        let split = i == raw_thumb_ys.len() || raw_thumb_ys[i] - raw_thumb_ys[i - 1] > 16.5;
        if split {
            let slice = &raw_thumb_ys[run_start..i];
            if slice.len() > best_run.len() {
                best_run = slice;
            }
            run_start = i;
        }
    }

    let thumb_span = if best_run.len() >= 2 {
        best_run[best_run.len() - 1] - best_run[0]
    } else {
        0.0
    };
    let present = track_ys.len() >= 15
        || (track_ys.len() >= 5 && best_run.len() >= 12)
        || (best_run.len() >= 25 && thumb_span >= (bottom_y - top_y) * 0.45);
    let first_track_y = track_ys.first().copied().unwrap_or(-1.0);
    let last_track_y = track_ys.last().copied().unwrap_or(-1.0);
    let first_thumb_y = best_run.first().copied().unwrap_or(-1.0);
    let last_thumb_y = best_run.last().copied().unwrap_or(-1.0);

    let (track_above_thumb, track_below_thumb) = if best_run.len() >= 2 {
        (
            track_ys.iter().filter(|&&ty| ty < first_thumb_y).count(),
            track_ys.iter().filter(|&&ty| ty > last_thumb_y).count(),
        )
    } else {
        (0, 0)
    };

    // Keep `at_bottom` tight (24d) so even on 1080p a penultimate thumb dimmed by the bottom 7.5%
    // fade never falsely exits early; any missed true-bottom falls through cleanly to the zero-disp probe.
    let at_bottom = present
        && track_below_thumb <= 1
        && if best_run.len() >= 2 {
            last_thumb_y >= bottom_y - 24.0
        } else {
            last_track_y < bottom_y - 24.0
        };
    let at_top = present
        && track_above_thumb <= 1
        && if best_run.len() >= 2 {
            first_thumb_y <= top_y + 44.0
        } else {
            first_track_y > top_y + 44.0
        };

    ScrollbarState {
        present,
        at_top,
        at_bottom,
        track_samples: track_ys.len(),
        thumb_samples: best_run.len(),
        track_below_thumb,
        first_thumb_y,
        last_thumb_y,
    }
}

/// Fraction of sampled pixels in a design-space box `[x, y, w, h]` differing by more than `channel_tol`.
pub fn region_diff_fraction(
    a: &BgrImage,
    b: &BgrImage,
    ui: &UiTransform,
    rect: [f64; 4],
    channel_tol: u8,
) -> f64 {
    let [dx, dy, dw, dh] = rect;
    if a.width() != b.width() || a.height() != b.height() || a.width() == 0 || a.height() == 0 {
        return 1.0;
    }
    let sw = a.width() as i32;
    let sh = a.height() as i32;
    let x0 = (ui.px(dx).floor() as i32).clamp(0, sw);
    let y0 = (ui.py(dy).floor() as i32).clamp(0, sh);
    let x1 = (ui.px(dx + dw).ceil() as i32).clamp(0, sw);
    let y1 = (ui.py(dy + dh).ceil() as i32).clamp(0, sh);
    if x1 <= x0 || y1 <= y0 {
        return 0.0;
    }
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let stride = a.width();
    let tol = channel_tol as i32;
    let mut diff = 0usize;
    let mut total = 0usize;
    let mut y = y0;
    while y < y1 {
        let row = y as usize * stride;
        let mut x = x0;
        while x < x1 {
            let o = (row + x as usize) * 3;
            let db = (ab[o] as i32 - bb[o] as i32).abs();
            let dg = (ab[o + 1] as i32 - bb[o + 1] as i32).abs();
            let dr = (ab[o + 2] as i32 - bb[o + 2] as i32).abs();
            if db.max(dg).max(dr) > tol {
                diff += 1;
            }
            total += 1;
            x += 4;
        }
        y += 4;
    }
    if total == 0 {
        0.0
    } else {
        diff as f64 / total as f64
    }
}

/// Luma mean, stddev, and max inside a design-space box.
pub fn region_luma_stats(
    bgr: &BgrImage,
    ui: &UiTransform,
    dx: f64,
    dy: f64,
    dw: f64,
    dh: f64,
) -> (f64, f64, f64) {
    let sw = bgr.width() as i32;
    let sh = bgr.height() as i32;
    let x0 = (ui.px(dx).floor() as i32).clamp(0, sw);
    let y0 = (ui.py(dy).floor() as i32).clamp(0, sh);
    let x1 = (ui.px(dx + dw).ceil() as i32).clamp(0, sw);
    let y1 = (ui.py(dy + dh).ceil() as i32).clamp(0, sh);
    if x1 <= x0 || y1 <= y0 {
        return (0.0, 0.0, 0.0);
    }
    let data = bgr.as_bytes();
    let stride = bgr.width();
    let mut sum = 0.0;
    let mut sq = 0.0;
    let mut peak = 0.0f64;
    let mut count = 0usize;
    for y in y0..y1 {
        let row = y as usize * stride;
        for x in x0..x1 {
            let o = (row + x as usize) * 3;
            let l =
                0.299 * data[o + 2] as f64 + 0.587 * data[o + 1] as f64 + 0.114 * data[o] as f64;
            sum += l;
            sq += l * l;
            if l > peak {
                peak = l;
            }
            count += 1;
        }
    }
    let n = count as f64;
    let mean = sum / n;
    let std = (sq / n - mean * mean).max(0.0).sqrt();
    (mean, std, peak)
}

fn white_glyph_intensity(r: u8, g: u8, b: u8) -> f64 {
    let mn = r.min(g).min(b) as f64;
    let mx = r.max(g).max(b) as f64;
    (mn - (mx - mn) * 1.6).clamp(0.0, 255.0)
}

fn detect_prop_pill(
    bgr: &BgrImage,
    ui: &UiTransform,
    dx0: f64,
    dy0: f64,
    dw: f64,
    dh: f64,
) -> Option<u8> {
    if dy0 + dh + 4.0 > ui.design_h || bgr.width() == 0 || bgr.height() == 0 {
        return None;
    }
    let sw = bgr.width() as i32;
    let sh = bgr.height() as i32;
    let data = bgr.as_bytes();
    let stride = bgr.width();

    let mut r_sum = 0.0;
    let mut g_sum = 0.0;
    let mut b_sum = 0.0;
    let mut count = 0usize;

    let mut y = dy0;
    while y < dy0 + dh {
        let iy = (ui.py(y).round() as i32).clamp(0, sh - 1) as usize;
        let row = iy * stride;
        let mut x = dx0;
        while x < dx0 + dw {
            let ix = (ui.px(x).round() as i32).clamp(0, sw - 1) as usize;
            let o = (row + ix) * 3;
            let b = data[o] as f64;
            let g = data[o + 1] as f64;
            let r = data[o + 2] as f64;
            let mx = r.max(g).max(b);
            let mn = r.min(g).min(b);
            // Ignore bright neutral white label strokes inside the pill.
            if mx - mn >= 18.0 && !(mn >= 200.0 && mx - mn < 24.0) {
                r_sum += r;
                g_sum += g;
                b_sum += b;
                count += 1;
            }
            x += 2.0;
        }
        y += 2.0;
    }
    if count < 12 {
        return None;
    }

    let n = count as f64;
    let r = r_sum / n;
    let g = g_sum / n;
    let b = b_sum / n;
    let mx = r.max(g).max(b);
    let mn = r.min(g).min(b);
    let delta = mx - mn;
    if delta < 16.0 {
        return None;
    }

    let mut hue = if (mx - r).abs() < 1e-6 {
        60.0 * (((g - b) / delta) % 6.0)
    } else if (mx - g).abs() < 1e-6 {
        60.0 * ((b - r) / delta + 2.0)
    } else {
        60.0 * ((r - g) / delta + 4.0)
    };
    if hue < 0.0 {
        hue += 360.0;
    }

    // Calibrated pill hue centers: 0=Elegant(Gold), 1=Fresh(Green), 2=Sweet(Pink), 3=Sexy(Purple), 4=Cool(Blue).
    const CENTERS: [(u8, f64); 5] = [(0, 34.0), (1, 106.0), (2, 352.0), (3, 282.0), (4, 212.0)];
    let mut best_prop = 0u8;
    let mut best_dist = 360.0f64;
    for (prop, center) in CENTERS {
        let mut d = (hue - center).abs();
        if d > 180.0 {
            d = 360.0 - d;
        }
        if d < best_dist {
            best_dist = d;
            best_prop = prop;
        }
    }
    (best_dist <= 30.0).then_some(best_prop)
}

/// Classify a Glow Up card's style tag (`0=Elegant, 1=Fresh, 2=Sweet, 3=Sexy, 4=Cool`)
/// from the badge's hue (`card_dx + 16..96, card_dy + 280..302`), returning `None` if clipped or low-saturation.
pub fn detect_rejuv_prop(
    bgr: &BgrImage,
    ui: &UiTransform,
    card_dx: f64,
    card_dy: f64,
) -> Option<u8> {
    detect_prop_pill(bgr, ui, card_dx + 16.0, card_dy + 280.0, 80.0, 22.0)
}

/// Classify a Glow Up card's rarity tier (`2..5`, `8`) from its colored divider bar (`card_dy + 258..267`).
/// Returns `None` whenever the bar is clipped, low-contrast, or ambiguous so unusual cards take zero penalty.
pub fn detect_rejuv_quality(
    bgr: &BgrImage,
    ui: &UiTransform,
    card_dx: f64,
    card_dy: f64,
) -> Option<u8> {
    if card_dy + 272.0 > ui.design_h || bgr.width() == 0 || bgr.height() == 0 {
        return None;
    }
    let sw = bgr.width() as i32;
    let sh = bgr.height() as i32;
    let data = bgr.as_bytes();
    let stride = bgr.width();

    let sample_row_rgb = |dy: f64, dx0: f64, dx1: f64| -> ([f64; 3], f64) {
        let iy = (ui.py(card_dy + dy).round() as i32).clamp(0, sh - 1) as usize;
        let row = iy * stride;
        let mut r = 0.0;
        let mut g = 0.0;
        let mut b = 0.0;
        let mut n = 0usize;
        let mut dx = dx0;
        while dx <= dx1 {
            let ix = (ui.px(card_dx + dx).round() as i32).clamp(0, sw - 1) as usize;
            let o = (row + ix) * 3;
            b += data[o] as f64;
            g += data[o + 1] as f64;
            r += data[o + 2] as f64;
            n += 1;
            dx += 4.0;
        }
        if n == 0 {
            return ([0.0; 3], 0.0);
        }
        let nf = n as f64;
        let rgb = [r / nf, g / nf, b / nf];
        let luma = 0.299 * rgb[0] + 0.587 * rgb[1] + 0.114 * rgb[2];
        (rgb, luma)
    };

    // Pick the top-3 brightest scanlines in `258..=267` so edge rows can never bleed dark card bg
    // into the average even under ±2.5d vertical scroll phase error.
    let mut row_lumas: [(f64, f64); 10] = [(0.0, 0.0); 10];
    for (i, off) in (258..=267).enumerate() {
        let dy = off as f64;
        let (_, luma) = sample_row_rgb(dy, 24.0, 226.0);
        row_lumas[i] = (dy, luma);
    }
    row_lumas.sort_by(|a, b| b.1.total_cmp(&a.1));
    let best_luma = row_lumas[0].1;
    let (_, bg_top) = sample_row_rgb(254.0, 24.0, 226.0);
    let (_, bg_bot) = sample_row_rgb(270.0, 24.0, 226.0);
    if best_luma < bg_top.min(bg_bot) + 35.0 {
        return None;
    }

    let top_dys = [row_lumas[0].0, row_lumas[1].0, row_lumas[2].0];
    let avg_band = |dx0: f64, dx1: f64| -> [f64; 3] {
        let mut acc = [0.0f64; 3];
        for dy in top_dys {
            let (rgb, _) = sample_row_rgb(dy, dx0, dx1);
            for ch in 0..3 {
                acc[ch] += rgb[ch];
            }
        }
        [acc[0] / 3.0, acc[1] / 3.0, acc[2] / 3.0]
    };

    let [r, g, b] = avg_band(20.0, 230.0);
    let [lr, lg, _] = avg_band(20.0, 72.0);
    let mx = r.max(g).max(b);
    let mn = r.min(g).min(b);
    let delta = mx - mn;
    if delta < 18.0 {
        return None;
    }

    let mut hue = if (mx - r).abs() < 1e-6 {
        60.0 * (((g - b) / delta) % 6.0)
    } else if (mx - g).abs() < 1e-6 {
        60.0 * ((b - r) / delta + 2.0)
    } else {
        60.0 * ((r - g) / delta + 4.0)
    };
    if hue < 0.0 {
        hue += 360.0;
    }

    // Calibrated divider bar hue centers by rarity tier:
    // 2 (brown 19°), 3 (blue 206°), 4 (purple 279°), 8 (pastel 319°), 5 (pink 349°).
    const CENTERS: [(u8, f64); 5] = [(2, 19.0), (3, 206.0), (4, 279.0), (8, 319.0), (5, 349.0)];
    let mut best_q = 0u8;
    let mut best_dist = 360.0f64;
    for (q, center) in CENTERS {
        let mut d = (hue - center).abs();
        if d > 180.0 {
            d = 360.0 - d;
        }
        if d < best_dist {
            best_dist = d;
            best_q = q;
        }
    }
    if best_dist > 18.0 {
        return None;
    }
    match best_q {
        8 if lg < lr - 20.0 => None,
        5 if lr <= lg + 20.0 => None,
        4 if lr <= lg + 12.0 => None,
        2 if g < b - 2.0 => None,
        _ => Some(best_q),
    }
}

/// Classify a Sketches single-piece (`sketches_rare`) card's style tag (`0..=4`)
/// from its colored badge (`card_dx + 168..240, card_dy + 247..267`).
pub fn detect_dress_prop(
    bgr: &BgrImage,
    ui: &UiTransform,
    card_dx: f64,
    card_dy: f64,
) -> Option<u8> {
    detect_prop_pill(bgr, ui, card_dx + 168.0, card_dy + 247.0, 72.0, 20.0)
}

/// Classify a Sketches single-piece (`sketches_rare`) card's rarity tier (`2..=5`) from its
/// bottom colored rarity ribbon (`card_dy + 279..288`), returning `None` when clipped or ambiguous.
pub fn detect_dress_quality(
    bgr: &BgrImage,
    ui: &UiTransform,
    card_dx: f64,
    card_dy: f64,
) -> Option<u8> {
    if card_dy + 298.0 > ui.design_h || bgr.width() == 0 || bgr.height() == 0 {
        return None;
    }
    let sw = bgr.width() as i32;
    let sh = bgr.height() as i32;
    let data = bgr.as_bytes();
    let stride = bgr.width();

    let sample_row_rgb = |dy: f64| -> [f64; 3] {
        let iy = (ui.py(card_dy + dy).round() as i32).clamp(0, sh - 1) as usize;
        let row = iy * stride;
        let mut r = 0.0;
        let mut g = 0.0;
        let mut b = 0.0;
        let mut n = 0usize;
        let mut dx = 70.0;
        while dx <= 230.0 {
            let ix = (ui.px(card_dx + dx).round() as i32).clamp(0, sw - 1) as usize;
            let o = (row + ix) * 3;
            b += data[o] as f64;
            g += data[o + 1] as f64;
            r += data[o + 2] as f64;
            n += 1;
            dx += 4.0;
        }
        if n == 0 {
            return [0.0; 3];
        }
        let nf = n as f64;
        [r / nf, g / nf, b / nf]
    };

    let bg = sample_row_rgb(294.0);
    let mut rows: [([f64; 3], f64); 10] = [([0.0; 3], 0.0); 10];
    for (i, off) in (279..=288).enumerate() {
        let rgb = sample_row_rgb(off as f64);
        let dist =
            ((rgb[0] - bg[0]).powi(2) + (rgb[1] - bg[1]).powi(2) + (rgb[2] - bg[2]).powi(2)).sqrt();
        rows[i] = (rgb, dist);
    }
    rows.sort_by(|a, b| b.1.total_cmp(&a.1));
    if rows[0].1 < 14.0 {
        return None;
    }

    let r = (rows[0].0[0] + rows[1].0[0] + rows[2].0[0]) / 3.0;
    let g = (rows[0].0[1] + rows[1].0[1] + rows[2].0[1]) / 3.0;
    let b = (rows[0].0[2] + rows[1].0[2] + rows[2].0[2]) / 3.0;
    let mx = r.max(g).max(b);
    let mn = r.min(g).min(b);
    let delta = mx - mn;
    if delta < 14.0 {
        return None;
    }

    let mut hue = if (mx - r).abs() < 1e-6 {
        60.0 * (((g - b) / delta) % 6.0)
    } else if (mx - g).abs() < 1e-6 {
        60.0 * ((b - r) / delta + 2.0)
    } else {
        60.0 * ((r - g) / delta + 4.0)
    };
    if hue < 0.0 {
        hue += 360.0;
    }

    // Calibrated ribbon hue centers: 2 (amber 30°), 3 (blue 205°), 4 (purple 282°), 5 (pink 353°).
    const CENTERS: [(u8, f64); 4] = [(2, 30.0), (3, 205.0), (4, 282.0), (5, 353.0)];
    let mut best_q = 0u8;
    let mut best_dist = 360.0f64;
    for (q, center) in CENTERS {
        let mut d = (hue - center).abs();
        if d > 180.0 {
            d = 360.0 - d;
        }
        if d < best_dist {
            best_dist = d;
            best_q = q;
        }
    }
    if best_dist > 22.0 {
        return None;
    }
    // Parchment sits near ~30°, so require strong saturation before classifying a card as 2-star.
    if best_q == 2 && delta < 42.0 {
        return None;
    }
    Some(best_q)
}

/// Classify a Glow Up card's level (`0..=11`) using gamma-invariant features:
/// - Lv.0..9: sliding-window white-glyph ZNCC across the right half of the level label (checked
///   first so a floating 3D bubble over the top-right corner cannot spoof Lv.10/11 on Lv.0..9 cards).
/// - Lv.10 / Lv.11: top-right star brightness relative to the card header background (label is
///   localized MAX with no digits, so digit ZNCC stays ~0.44..0.48).
pub fn classify_rejuv_level(
    bgr: &BgrImage,
    ui: &UiTransform,
    card_dx: f64,
    card_dy: f64,
    catalog: &ScanCatalog,
) -> LevelReading {
    // Resample level text strip to 1:1 design pixels so digit templates match at any window scale.
    const STRIP_W: usize = 56;
    const STRIP_H: usize = 22;
    let strip_dx = card_dx + 132.0;
    let strip_dy = card_dy + 217.0;
    let rgb = downsample_bgr_to_rgb(
        bgr,
        ui.px(strip_dx),
        ui.py(strip_dy),
        ui.px(STRIP_W as f64),
        ui.py(STRIP_H as f64),
        STRIP_W,
        STRIP_H,
    );

    let mut glyph = vec![0.0f64; STRIP_W * STRIP_H];
    for i in 0..STRIP_W * STRIP_H {
        glyph[i] = white_glyph_intensity(rgb[i * 3], rgb[i * 3 + 1], rgb[i * 3 + 2]);
    }

    let dw = catalog.digit_w;
    let dh = catalog.digit_h;
    let n = (dw * dh) as f64;

    let mut best_digit = 0u8;
    let mut best_score = f64::NEG_INFINITY;

    for sy in 0..=(STRIP_H - dh) {
        for sx in 0..=(STRIP_W - dw) {
            let mut sum_c = 0.0;
            let mut sq_c = 0.0;
            let mut max_c = 0.0f64;
            for y in 0..dh {
                let row = (sy + y) * STRIP_W + sx;
                for x in 0..dw {
                    let v = glyph[row + x];
                    sum_c += v;
                    sq_c += v * v;
                    if v > max_c {
                        max_c = v;
                    }
                }
            }
            let var_c = (sq_c - (sum_c * sum_c) / n).max(0.0);
            if max_c < 90.0 || var_c < 400.0 * n {
                continue;
            }
            let std_c = var_c.sqrt();

            for (d, tpl) in catalog.digits.iter().enumerate() {
                let mut sum_t = 0.0;
                let mut sq_t = 0.0;
                let mut dot = 0.0;
                for y in 0..dh {
                    let row_c = (sy + y) * STRIP_W + sx;
                    let row_t = y * dw;
                    for x in 0..dw {
                        let c = glyph[row_c + x];
                        let t = tpl[row_t + x] as f64;
                        sum_t += t;
                        sq_t += t * t;
                        dot += c * t;
                    }
                }
                let var_t = (sq_t - (sum_t * sum_t) / n).max(0.0);
                let den = std_c * var_t.sqrt();
                if den <= 1e-6 {
                    continue;
                }
                let score = (dot - (sum_c * sum_t) / n) / den;
                if score > best_score {
                    best_score = score;
                    best_digit = d as u8;
                }
            }
        }
    }

    // Real Lv.0..9 digits score >=0.76 (even at 0.5x scale), while localized MAX text has no digit (~0.44..0.48).
    if best_score >= 0.72 {
        return LevelReading {
            level: best_digit,
            confidence: best_score,
        };
    }

    let (center_mean, _, star_peak) =
        region_luma_stats(bgr, ui, card_dx + 216.0, card_dy + 28.0, 12.0, 12.0);
    let (ref_mean, _, _) = region_luma_stats(bgr, ui, card_dx + 165.0, card_dy + 22.0, 30.0, 14.0);
    let star_delta = center_mean - ref_mean;
    if star_delta > 35.0 {
        let level = if star_peak > 230.0 { 11 } else { 10 };
        return LevelReading {
            level,
            confidence: star_delta,
        };
    }

    // 3-star / light-header Lv.10 cards (MAX + unlit star) can have star_delta in ~15..35;
    // verify the star peaks above its immediate surrounding ring.
    let (r1, _, _) = region_luma_stats(bgr, ui, card_dx + 196.0, card_dy + 14.0, 12.0, 12.0);
    let (r2, _, _) = region_luma_stats(bgr, ui, card_dx + 196.0, card_dy + 44.0, 12.0, 12.0);
    let (r3, _, _) = region_luma_stats(bgr, ui, card_dx + 234.0, card_dy + 44.0, 12.0, 12.0);
    let ring = (r1 + r2 + r3) / 3.0;
    let peak_ring = star_peak - ring;
    if star_delta > 12.0 && peak_ring > 12.0 {
        let level = if star_peak > 230.0 { 11 } else { 10 };
        return LevelReading {
            level,
            confidence: star_delta,
        };
    }

    LevelReading {
        level: best_digit,
        confidence: best_score,
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ShiftMeasurement {
    pub disp_px: f64,
    pub score: f64,
    /// Peak ZNCC minus strongest runner-up outside `±row_step_px / 2` (guards against periodic row aliasing).
    pub margin: f64,
}

/// Measure vertical displacement (in native pixels, sub-pixel accurate via parabolic fit) of a
/// horizontal reference strip from `prev` inside `curr` by searching upwards from `strip_y`.
#[allow(clippy::too_many_arguments)]
pub fn measure_vertical_shift(
    prev: &BgrImage,
    curr: &BgrImage,
    strip_x: i32,
    strip_y: i32,
    strip_w: i32,
    strip_h: i32,
    min_y: i32,
    row_step_px: i32,
) -> ShiftMeasurement {
    let sw = prev.width() as i32;
    let sh = prev.height() as i32;
    if curr.width() as i32 != sw || curr.height() as i32 != sh || strip_w <= 8 || strip_h <= 8 {
        return ShiftMeasurement::default();
    }
    let x0 = strip_x.clamp(0, sw - 1);
    let x1 = (strip_x + strip_w).clamp(x0 + 1, sw);
    let y0 = strip_y.clamp(0, sh - strip_h);
    let min_search_y = min_y.clamp(0, y0);
    let max_search_y = (y0 + 4).min(sh - strip_h);

    let prev_bytes = prev.as_bytes();
    let curr_bytes = curr.as_bytes();
    let stride = prev.width();

    let sample_strip = |bytes: &[u8], top_y: i32, step_x: i32, step_y: i32, out: &mut Vec<u8>| {
        out.clear();
        let mut sy = top_y;
        while sy < top_y + strip_h {
            let mut sx = x0;
            while sx < x1 {
                let o = (sy as usize * stride + sx as usize) * 3;
                let l = (0.299 * bytes[o + 2] as f64
                    + 0.587 * bytes[o + 1] as f64
                    + 0.114 * bytes[o] as f64) as u8;
                out.push(l);
                sx += step_x;
            }
            sy += step_y;
        }
    };

    // Coarse search every 2px on a 4x4 grid, recording all candidates to compute anti-aliasing margin.
    let mut tpl = Vec::new();
    sample_strip(prev_bytes, y0, 4, 4, &mut tpl);
    let mut sample = Vec::with_capacity(tpl.len());
    let mut coarse: Vec<(i32, f64)> =
        Vec::with_capacity(((max_search_y - min_search_y) / 2 + 2).max(0) as usize);
    let mut best_y = y0;
    let mut best_score = f64::NEG_INFINITY;

    let mut cand_y = max_search_y;
    while cand_y >= min_search_y {
        sample_strip(curr_bytes, cand_y, 4, 4, &mut sample);
        let s = zncc_u8(&sample, &tpl);
        coarse.push((cand_y, s));
        if s > best_score {
            best_score = s;
            best_y = cand_y;
        }
        cand_y -= 2;
    }

    let excl_radius = (row_step_px / 2).max(16);
    let mut runner_up = f64::NEG_INFINITY;
    for &(cy, s) in &coarse {
        if (cy - best_y).abs() > excl_radius && s > runner_up {
            runner_up = s;
        }
    }

    // Fine 1px search on a 4x2 grid around best_y, keeping neighbors for parabolic sub-pixel fit.
    sample_strip(prev_bytes, y0, 4, 2, &mut tpl);
    let refine_lo = (best_y - 3).max(min_search_y);
    let refine_hi = (best_y + 3).min(max_search_y);
    let mut fine_scores: Vec<(i32, f64)> = Vec::with_capacity((refine_hi - refine_lo + 1) as usize);
    best_score = f64::NEG_INFINITY;
    let mut best_idx = 0usize;
    for cand_y in refine_lo..=refine_hi {
        sample_strip(curr_bytes, cand_y, 4, 2, &mut sample);
        let s = zncc_u8(&sample, &tpl);
        if s > best_score {
            best_score = s;
            best_y = cand_y;
            best_idx = fine_scores.len();
        }
        fine_scores.push((cand_y, s));
    }

    let mut refined_y = best_y as f64;
    if best_idx > 0 && best_idx + 1 < fine_scores.len() {
        let s_prev = fine_scores[best_idx - 1].1;
        let s_mid = fine_scores[best_idx].1;
        let s_next = fine_scores[best_idx + 1].1;
        let denom = s_prev - 2.0 * s_mid + s_next;
        if denom < -1e-6 {
            let delta = (0.5 * (s_prev - s_next) / denom).clamp(-0.5, 0.5);
            refined_y += delta;
        }
    }

    let margin = if runner_up.is_finite() {
        best_score - runner_up
    } else {
        best_score.max(0.0)
    };
    ShiftMeasurement {
        disp_px: y0 as f64 - refined_y,
        score: best_score,
        margin,
    }
}

#[derive(Debug, Clone, Copy)]
pub enum GridPhaseKind {
    /// Bright horizontal rarity divider bar centered at `dy = 261.5`.
    Rejuvenate,
    /// Card bottom frame drop-shadow edge at `dy = 296.0`.
    Dress,
    /// Outfit banner top drop (`dy = 353.8`) + card bottom rise (`dy = 391.8`).
    SuitList,
}

fn refine_phase_offset<F>(range: i32, min_contrast: f64, score_fn: F) -> f64
where
    F: Fn(f64) -> f64,
{
    let count = (2 * range + 1) as usize;
    let mut vals = Vec::with_capacity(count);
    let mut best_idx = 0usize;
    let mut best_val = f64::NEG_INFINITY;
    let mut min_val = f64::INFINITY;
    for (idx, d) in (-range..=range).enumerate() {
        let v = score_fn(d as f64);
        vals.push(v);
        if v > best_val {
            best_val = v;
            best_idx = idx;
        }
        if v < min_val {
            min_val = v;
        }
    }
    if best_val - min_val < min_contrast {
        return 0.0;
    }
    let mut delta = (best_idx as i32 - range) as f64;
    if best_idx > 0 && best_idx + 1 < vals.len() {
        let s0 = vals[best_idx - 1];
        let s1 = vals[best_idx];
        let s2 = vals[best_idx + 1];
        let denom = s0 - 2.0 * s1 + s2;
        if denom < -1e-6 {
            delta += (0.5 * (s0 - s2) / denom).clamp(-0.5, 0.5);
        }
    }
    delta
}

/// Lock the predicted vertical row phase to real card horizontal edges (`±6` design px),
/// eliminating cumulative floating-point drift across long scrolled lists.
pub fn refine_grid_phase(
    bgr: &BgrImage,
    ui: &UiTransform,
    kind: GridPhaseKind,
    x0: f64,
    cols: usize,
    col_step: f64,
    row_ys: &[f64],
) -> f64 {
    if row_ys.is_empty() || cols == 0 || bgr.width() == 0 || bgr.height() == 0 {
        return 0.0;
    }
    let min_contrast = match kind {
        GridPhaseKind::Rejuvenate => 15.0,
        GridPhaseKind::Dress | GridPhaseKind::SuitList => 12.0,
    };
    refine_phase_offset(6, min_contrast, |delta| {
        let mut sum = 0.0;
        let mut n = 0usize;
        for &ry in row_ys {
            for col in 0..cols {
                let cx = x0 + col as f64 * col_step;
                match kind {
                    GridPhaseKind::Rejuvenate => {
                        let y = ry + delta + 261.5;
                        if y - 7.0 < 0.0 || y + 7.0 >= ui.design_h {
                            continue;
                        }
                        let mut dx = 40.0;
                        while dx <= 210.0 {
                            let inner = (sample_luma_design(bgr, ui, cx + dx, y - 2.0)
                                + sample_luma_design(bgr, ui, cx + dx, y)
                                + sample_luma_design(bgr, ui, cx + dx, y + 2.0))
                                / 3.0;
                            let outer = 0.5
                                * (sample_luma_design(bgr, ui, cx + dx, y - 6.5)
                                    + sample_luma_design(bgr, ui, cx + dx, y + 6.5));
                            sum += inner - outer;
                            n += 1;
                            dx += 24.0;
                        }
                    }
                    GridPhaseKind::Dress => {
                        let y = ry + delta + 296.0;
                        if y - 3.0 < 0.0 || y + 3.0 >= ui.design_h {
                            continue;
                        }
                        let mut dx = 80.0;
                        while dx <= 220.0 {
                            sum += sample_luma_design(bgr, ui, cx + dx, y - 2.5)
                                - sample_luma_design(bgr, ui, cx + dx, y + 2.5);
                            n += 1;
                            dx += 20.0;
                        }
                    }
                    GridPhaseKind::SuitList => {
                        let y1 = ry + delta + 353.8;
                        let y2 = ry + delta + 391.8;
                        if y1 - 3.0 < 0.0 || y2 + 3.0 >= ui.design_h {
                            continue;
                        }
                        let mut dx = 60.0;
                        while dx <= 240.0 {
                            sum += (sample_luma_design(bgr, ui, cx + dx, y1 - 2.5)
                                - sample_luma_design(bgr, ui, cx + dx, y1 + 2.5))
                                + (sample_luma_design(bgr, ui, cx + dx, y2 + 2.5)
                                    - sample_luma_design(bgr, ui, cx + dx, y2 - 2.5));
                            n += 1;
                            dx += 24.0;
                        }
                    }
                }
            }
        }
        if n > 0 { sum / n as f64 } else { 0.0 }
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn loads_local_catalog_when_present() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/catalog.bin");
        if !path.is_file() {
            return;
        }
        let cat = load_from_path(&path).expect("load data/catalog.bin");
        assert!(!cat.meta.game_version.is_empty());
        assert!(cat.meta.generated_at > 0);
        assert!(cat.meta.min_exe_version <= AppVersion::current());
        assert_eq!(
            inspect_metadata_from_path(&path),
            CatalogStatus::Ready(cat.meta.clone())
        );
        assert_eq!(cat.icon_sz, 24);
        assert_eq!(cat.suit_w, 16);
        assert_eq!(cat.suit_h, 24);
        assert_eq!(cat.digit_w, 11);
        assert_eq!(cat.digit_h, 18);
        assert_eq!(cat.q_w, 16);
        assert_eq!(cat.q_h, 22);
        assert_eq!(cat.rejuv_categories.len(), 23);
        assert!(cat.suits.len() >= 80);
        assert!(cat.rare_pieces.len() >= 300);
        assert!(cat.aromas.len() >= 15);
        assert!(cat.momo_cloaks.len() >= 30);
        assert!(cat.icon_pool.len() >= 4000);
    }

    #[cfg(test)]
    pub(crate) fn build_synthetic_catalog(
        format_version: u16,
        min_exe: AppVersion,
        max_exe: AppVersion,
        game_version: &str,
        generated_at: u64,
    ) -> Vec<u8> {
        let mut raw = Vec::new();
        // Dimensions: icon_sz=4, suit_w=2, suit_h=3, digit_w=2, digit_h=2, q_w=2, q_h=2
        raw.extend_from_slice(&[4, 2, 3, 2, 2, 2, 2]);
        // 10 digits (2x2 each) + question mark (2x2)
        raw.extend_from_slice(&[128u8; 10 * 4 + 4]);
        // 1 rejuv category (minor=210, 1 item)
        raw.extend_from_slice(&1u16.to_le_bytes());
        raw.extend_from_slice(&210u16.to_le_bytes());
        raw.extend_from_slice(&1u16.to_le_bytes());
        raw.extend_from_slice(&1001u32.to_le_bytes());
        raw.extend_from_slice(&[5, 0]);
        raw.extend_from_slice(&0u32.to_le_bytes());
        // 1 suit (2x3 RGBA portrait, 1 comp)
        raw.extend_from_slice(&1u16.to_le_bytes());
        raw.extend_from_slice(&2001u32.to_le_bytes());
        raw.extend_from_slice(&[2, 5, 1]);
        raw.extend_from_slice(&[64u8; 2 * 3 * 4]);
        raw.push(1);
        raw.extend_from_slice(&2002u32.to_le_bytes());
        raw.extend_from_slice(&0u32.to_le_bytes());
        // Empty rare / aroma / cloak pools
        raw.extend_from_slice(&0u16.to_le_bytes());
        raw.extend_from_slice(&0u16.to_le_bytes());
        raw.extend_from_slice(&0u16.to_le_bytes());
        // Icon pool: 1 RGBA icon (4x4)
        raw.extend_from_slice(&1u32.to_le_bytes());
        raw.extend_from_slice(&[200u8; 4 * 4 * 4]);

        let compressed = miniz_oxide::deflate::compress_to_vec_zlib(&raw, 6);
        let ver_bytes = game_version.as_bytes();
        let mut bytes = Vec::with_capacity(HEADER_FIXED_LEN + ver_bytes.len() + compressed.len());
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&format_version.to_le_bytes());
        bytes.extend_from_slice(&FLAG_ZLIB.to_le_bytes());
        bytes.extend_from_slice(&min_exe.to_le_bytes());
        bytes.extend_from_slice(&max_exe.to_le_bytes());
        bytes.extend_from_slice(&(raw.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&generated_at.to_le_bytes());
        bytes.push(ver_bytes.len() as u8);
        bytes.extend_from_slice(ver_bytes);
        bytes.extend_from_slice(&compressed);
        bytes
    }

    #[test]
    fn parses_valid_zlib_catalog_roundtrip() {
        let generated_at: u64 = 1_796_701_500;
        let bytes = build_synthetic_catalog(
            FORMAT_VERSION,
            AppVersion::new(0, 3, 0),
            AppVersion::ZERO,
            "3.0.1",
            generated_at,
        );

        let cat = parse_catalog(&bytes).expect("parse synthetic catalog");
        assert_eq!(cat.meta.game_version, "3.0.1");
        assert_eq!(cat.meta.generated_at, generated_at);
        assert_eq!(cat.meta.min_exe_version, AppVersion::new(0, 3, 0));
        assert_eq!(cat.meta.max_exe_version, AppVersion::ZERO);
        assert_eq!(cat.icon_sz, 4);
        assert_eq!(cat.rejuv_categories.len(), 1);
        assert_eq!(cat.rejuv_categories[0].minor, 210);
        assert_eq!(cat.rejuv_categories[0].items[0].obfs_id, 1001);
        assert_eq!(cat.suits.len(), 1);
        assert_eq!(cat.suits[0].obfs_id, 2001);
        assert_eq!(cat.suits[0].comps[0].obfs_id, 2002);
        assert_eq!(cat.icon_pool.len(), 1);
    }

    #[test]
    fn enforces_exe_version_range_and_format_version() {
        let v_current = AppVersion::new(0, 3, 0);

        // Inclusive bounds match.
        let exact = build_synthetic_catalog(
            FORMAT_VERSION,
            AppVersion::new(0, 3, 0),
            AppVersion::new(0, 3, 0),
            "3.0.1",
            1_796_701_500,
        );
        assert!(matches!(
            validate_catalog_bytes_for_version(&exact, v_current),
            CatalogValidation::Valid(_)
        ));

        // Current exe below min_exe_version -> ExeTooOld.
        let newer = build_synthetic_catalog(
            FORMAT_VERSION,
            AppVersion::new(0, 4, 0),
            AppVersion::ZERO,
            "3.1.0",
            1_796_701_500,
        );
        match validate_catalog_bytes_for_version(&newer, v_current) {
            CatalogValidation::ExeTooOld(req) => {
                assert_eq!(req.min_version, AppVersion::new(0, 4, 0));
                assert_eq!(req.game_version, "3.1.0");
            }
            other => panic!("expected ExeTooOld, got {other:?}"),
        }

        // Current exe above max_exe_version -> CatalogTooOld.
        let capped = build_synthetic_catalog(
            FORMAT_VERSION,
            AppVersion::new(0, 2, 0),
            AppVersion::new(0, 2, 9),
            "2.9.0",
            1_796_701_500,
        );
        match validate_catalog_bytes_for_version(&capped, v_current) {
            CatalogValidation::CatalogTooOld {
                max_version,
                game_version,
            } => {
                assert_eq!(max_version, AppVersion::new(0, 2, 9));
                assert_eq!(game_version, "2.9.0");
            }
            other => panic!("expected CatalogTooOld, got {other:?}"),
        }

        // Future format version (v3) -> ExeTooOld using prefix min_exe_version.
        let future_fmt = build_synthetic_catalog(
            FORMAT_VERSION + 1,
            AppVersion::new(0, 5, 0),
            AppVersion::ZERO,
            "4.0.0",
            1_796_701_500,
        );
        match validate_catalog_bytes_for_version(&future_fmt, v_current) {
            CatalogValidation::ExeTooOld(req) => {
                assert_eq!(req.min_version, AppVersion::new(0, 5, 0));
            }
            other => panic!("expected ExeTooOld for future format, got {other:?}"),
        }

        // Old format version (v1) -> Invalid (no backwards compatibility).
        let legacy_v1 = build_synthetic_catalog(
            1,
            AppVersion::new(0, 3, 0),
            AppVersion::ZERO,
            "3.0.1",
            1_796_701_500,
        );
        assert!(matches!(
            validate_catalog_bytes_for_version(&legacy_v1, v_current),
            CatalogValidation::Invalid(_)
        ));

        // Inverted range (min > max) -> Invalid.
        let inverted = build_synthetic_catalog(
            FORMAT_VERSION,
            AppVersion::new(0, 5, 0),
            AppVersion::new(0, 4, 0),
            "3.0.1",
            1_796_701_500,
        );
        assert!(matches!(
            validate_catalog_bytes_for_version(&inverted, v_current),
            CatalogValidation::Invalid(_)
        ));
    }

    #[test]
    fn rejects_invalid_catalog_header() {
        assert!(parse_catalog(b"NOPE012345678901234567890123456789").is_err());
        // Legacy v1 header (21 + 5 bytes) must be rejected.
        assert!(
            parse_catalog(
                b"N5CM\x01\x00\x01\x00\x00\x00\x00\x00\x01\x00\x00\x00\x00\x00\x00\x00\x053.0.1"
            )
            .is_err()
        );
        // Zero generated_at.
        let mut zero_ts = build_synthetic_catalog(
            FORMAT_VERSION,
            AppVersion::new(0, 3, 0),
            AppVersion::ZERO,
            "3.0.1",
            1,
        );
        zero_ts[24..32].fill(0);
        assert!(parse_catalog(&zero_ts).is_err());
        // Empty game version.
        let empty_ver = build_synthetic_catalog(
            FORMAT_VERSION,
            AppVersion::new(0, 3, 0),
            AppVersion::ZERO,
            "",
            1,
        );
        assert!(parse_catalog(&empty_ver).is_err());
    }

    #[test]
    fn formats_timestamps_accurately() {
        assert_eq!(format_utc_timestamp(0), "1970-01-01 00:00");
        assert_eq!(format_utc_timestamp(951_782_400), "2000-02-29 00:00");
        assert_eq!(format_utc_timestamp(1_709_251_199), "2024-02-29 23:59");
        assert_eq!(format_utc_timestamp(1_796_701_500), "2026-12-08 03:45");
        let local = format_local_timestamp(1_796_701_500);
        assert_eq!(local.len(), 16);
        assert_eq!(&local[4..5], "-");
        assert_eq!(&local[7..8], "-");
        assert_eq!(&local[10..11], " ");
        assert_eq!(&local[13..14], ":");
    }

    #[test]
    fn hungarian_unique_matching_beats_greedy_and_handles_rectangular_matrices() {
        let mk_items = |n: usize| -> Vec<CatalogItem> {
            (0..n)
                .map(|i| CatalogItem {
                    obfs_id: 100 + i as u32,
                    quality: 5,
                    prop: 0,
                    icon_idx: 0,
                })
                .collect()
        };

        // Case 1: Greedy locks Card 0 -> Item 0 (largest margin 0.35), starving Card 2.
        // Global Hungarian assigns 0->2 (0.30), 1->0 (0.60), 2->1 (0.58) -> all 3 matched (sum 1.48 vs 1.23).
        let items3 = mk_items(3);
        let scores_greedy_trap = vec![
            vec![0.65, 0.30, 0.30],
            vec![0.60, 0.58, 0.00],
            vec![0.60, 0.58, 0.00],
        ];
        let matched = resolve_unique_matches(&scores_greedy_trap, &items3, 0.15);
        assert_eq!(matched[0].map(|(id, _)| id), Some(102));
        let pair_ids: std::collections::HashSet<u32> = [matched[1], matched[2]]
            .into_iter()
            .flatten()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(pair_ids, [100, 101].into_iter().collect());

        // Case 2: Unknown card (Card 1, weak match 0.18 on Item 0) must NOT steal Item 0 from true match (0.92).
        let items2 = mk_items(2);
        let scores_unknown = vec![vec![0.92, 0.18], vec![0.18, 0.05]];
        let matched2 = resolve_unique_matches(&scores_unknown, &items2, 0.15);
        assert_eq!(matched2[0].map(|(id, _)| id), Some(100));
        assert!(matched2[1].is_none());

        // Case 3: More cards than items (n_cards > n_items, exercises transpose path).
        let scores_tall = vec![vec![0.80, 0.10], vec![0.85, 0.70], vec![0.20, 0.10]];
        let matched_tall = resolve_unique_matches(&scores_tall, &items2, 0.15);
        assert_eq!(matched_tall[0].map(|(id, _)| id), Some(100));
        assert_eq!(matched_tall[1].map(|(id, _)| id), Some(101));
        assert!(matched_tall[2].is_none());

        // Case 4: Performance sanity on realistic category size (460 cards x 600 items).
        let items600 = mk_items(600);
        let mut big = vec![vec![0.05f64; 600]; 460];
        for (i, row) in big.iter_mut().enumerate() {
            row[i] = 0.85;
            row[(i + 1) % 600] = 0.72;
        }
        let started = std::time::Instant::now();
        let res_big = resolve_unique_matches(&big, &items600, 0.15);
        assert_eq!(res_big.iter().filter(|x| x.is_some()).count(), 460);
        assert!(
            started.elapsed().as_millis() < 2000,
            "Hungarian took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn hungarian_assignment_margins_match_exact_oracle_and_avoid_claimed_item_false_positives() {
        let mk_items = |n: usize| -> Vec<CatalogItem> {
            (0..n)
                .map(|i| CatalogItem {
                    obfs_id: 100 + i as u32,
                    quality: 5,
                    prop: 0,
                    icon_idx: 0,
                })
                .collect()
        };

        // Scenario A: Low-scoring card (0.18 on Item 0) whose single-card top1 is Item 1 (0.27),
        // which is confidently owned by Card 1 (0.92). Unowned Item 2 scores 0.05 on Card 0.
        // True 1-to-1 margin must be `0.18 - 0.05 = 0.13` (NOT naive `-0.09`).
        let items3 = mk_items(3);
        let scores_a = vec![vec![0.18, 0.27, 0.05], vec![0.02, 0.92, 0.04]];
        let res_a = resolve_unique_matches_with_margins(&scores_a, &items3, 0.15, 0.28);
        let m0 = res_a[0].expect("card 0 matched");
        assert_eq!(m0.obfs_id, 100);
        assert!(
            (m0.margin - 0.13).abs() < 1e-5,
            "expected margin 0.13, got {}",
            m0.margin
        );
        assert!(res_a[1].unwrap().margin.is_infinite());

        // Scenario B: Low-scoring card nearly tied with an UNASSIGNED item (0.18 vs 0.17) -> margin 0.01.
        let scores_b = vec![vec![0.18, 0.27, 0.17], vec![0.02, 0.92, 0.04]];
        let res_b = resolve_unique_matches_with_margins(&scores_b, &items3, 0.15, 0.28);
        let mb = res_b[0].unwrap();
        assert!(
            (mb.margin - 0.01).abs() < 1e-5,
            "expected unassigned margin 0.01, got {}",
            mb.margin
        );

        // Scenario C: Two cards nearly tied in a 2-swap -> margin 0.01.
        let items2 = mk_items(2);
        let scores_c = vec![vec![0.24, 0.235], vec![0.235, 0.24]];
        let res_c = resolve_unique_matches_with_margins(&scores_c, &items2, 0.15, 0.28);
        for (i, m) in res_c.iter().enumerate() {
            let m = m.unwrap();
            assert!(
                (m.margin - 0.01).abs() < 1e-5,
                "card {i} expected 2-swap margin 0.01, got {}",
                m.margin
            );
        }

        // Scenario D: 3-step alternating chain (Card 0 -> Item 1, Card 1 -> unassigned Item 2).
        // Optimal: 0->0 (0.18), 1->1 (0.90) = 1.08. Chain: 0->1 (0.27), 1->2 (0.80) = 1.07 -> drop 0.01.
        let scores_d = vec![vec![0.18, 0.27, 0.02], vec![0.01, 0.90, 0.80]];
        let res_d = resolve_unique_matches_with_margins(&scores_d, &items3, 0.15, 0.28);
        let md = res_d[0].unwrap();
        assert!(
            (md.margin - 0.01).abs() < 1e-5,
            "expected 3-step chain margin 0.01, got {}",
            md.margin
        );

        // Scenario E: Randomized differential test against exact brute-force re-solve oracle
        // across wide, square, and tall matrices (with sparse < min_score entries and ties).
        let mut seed = 0x5EED_CAFE_1234_5678u64;
        let mut next_u64 = || -> u64 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let shapes = [
            (1, 1),
            (2, 2),
            (4, 4),
            (5, 5),
            (3, 6),
            (4, 7),
            (6, 3),
            (7, 4),
        ];
        let min_score = 0.15;
        for &(n_cards, n_items) in &shapes {
            let items = mk_items(n_items);
            for trial in 0..8 {
                let mut scores = vec![vec![0.0f64; n_items]; n_cards];
                for row in &mut scores {
                    for cell in row.iter_mut() {
                        let r = (next_u64() % 100) as i32;
                        *cell = if r < 25 {
                            -0.05 + (r as f64) * 0.008 // below min_score
                        } else {
                            ((r - 10) as f64) / 100.0
                        };
                    }
                }
                let res =
                    resolve_unique_matches_with_margins(&scores, &items, min_score, f64::INFINITY);
                let opt_sum: f64 = res.iter().flatten().map(|m| m.score).sum();
                let mut owned_items = vec![false; n_items];
                for m in res.iter().flatten() {
                    owned_items[(m.obfs_id - 100) as usize] = true;
                }

                for (card_idx, opt_m) in res.iter().enumerate() {
                    let Some(m) = opt_m else { continue };
                    let item_idx = (m.obfs_id - 100) as usize;
                    let mut without = scores.clone();
                    without[card_idx][item_idx] = -1.0;
                    let opt_without: f64 = resolve_unique_matches(&without, &items, min_score)
                        .into_iter()
                        .flatten()
                        .map(|(_, s)| s)
                        .sum();
                    let mut expected = (opt_sum - opt_without).max(0.0);
                    for (k, &s_ik) in scores[card_idx].iter().enumerate() {
                        if k != item_idx && !owned_items[k] {
                            expected = expected.min((m.score - s_ik).max(0.0));
                        }
                    }
                    assert!(
                        (m.margin - expected).abs() < 1e-4,
                        "shape=({n_cards},{n_items}) trial={trial} card={card_idx}: got {:.6} vs oracle {:.6}",
                        m.margin,
                        expected
                    );
                }
            }
        }
    }

    #[test]
    fn inset_bounds_ignore_card_frame_borders_on_faint_icons_and_portraits() {
        // 24x24 card patch: uniform tan interior (155) + bright white side/bottom borders (200)
        // + small subtle golden necklace pixels inside the interior.
        let sz = 24usize;
        let mut cap = vec![155u8; sz * sz * 3];
        for y in 0..sz {
            for x in 0..sz {
                if x == 0 || x == sz - 1 || y == sz - 1 {
                    let o = (y * sz + x) * 3;
                    cap[o] = 200;
                    cap[o + 1] = 195;
                    cap[o + 2] = 185;
                }
            }
        }
        let mut tpl_true = vec![0u8; sz * sz * 4];
        for &(x, y) in &[(7, 14), (8, 14), (7, 15), (8, 15), (12, 9), (13, 9)] {
            let co = (y * sz + x) * 3;
            cap[co] = 190;
            cap[co + 1] = 178;
            cap[co + 2] = 148;
            let to = (y * sz + x) * 4;
            tpl_true[to] = 190;
            tpl_true[to + 1] = 178;
            tpl_true[to + 2] = 148;
            tpl_true[to + 3] = 255;
        }
        let mut tpl_dark_bar = vec![0u8; sz * sz * 4];
        for y in 9..15 {
            for x in 5..19 {
                let to = (y * sz + x) * 4;
                tpl_dark_bar[to] = 70;
                tpl_dark_bar[to + 1] = 65;
                tpl_dark_bar[to + 2] = 60;
                tpl_dark_bar[to + 3] = 255;
            }
        }

        let inset = IconBounds::new(2, 22, 1, 22);
        let bg = estimate_region_vertical_bg(&cap, sz, inset.x0, inset.x1, inset.y0, inset.y1);
        let s_true = score_icon(&cap, bg, &tpl_true, sz, inset, 0.0);
        let s_bar = score_icon(&cap, bg, &tpl_dark_bar, sz, inset, 0.0);
        assert!(
            s_true > 0.95 && s_true - s_bar > 0.80,
            "inset icon match failed: true={s_true:.3}, distractor={s_bar:.3}"
        );

        // 16x24 portrait patch: dark arch top (y < 2) + bright vertical frames (x = 0, 15)
        // + subtle pastel silhouette inside the card interior.
        let (pw, ph) = (16usize, 24usize);
        let mut pcap = vec![205u8; pw * ph * 3];
        for y in 0..ph {
            for x in 0..pw {
                let o = (y * pw + x) * 3;
                if y < 2 {
                    pcap[o] = 140;
                    pcap[o + 1] = 130;
                    pcap[o + 2] = 120;
                } else if x == 0 || x == pw - 1 {
                    pcap[o] = 235;
                    pcap[o + 1] = 232;
                    pcap[o + 2] = 225;
                }
            }
        }
        let mut ptpl = vec![0u8; pw * ph * 4];
        for y in 4..17 {
            for x in 5..11 {
                let co = (y * pw + x) * 3;
                pcap[co] = 222;
                pcap[co + 1] = 216;
                pcap[co + 2] = 214;
                let to = (y * pw + x) * 4;
                ptpl[to] = 222;
                ptpl[to + 1] = 216;
                ptpl[to + 2] = 214;
                ptpl[to + 3] = 255;
            }
        }
        let pbg = estimate_suit_interior_bg(&pcap, pw, ph, 17);
        let ps = score_suit_portrait(&pcap, pbg, &ptpl, pw, ph, 17);
        assert!(
            ps > 0.99,
            "pastel portrait with arch/borders should score > 0.99, got {ps:.3}"
        );
    }

    #[test]
    fn vertical_bg_detrends_card_gradient_on_faint_icons() {
        let sz = 24usize;
        let mut cap = vec![0u8; sz * sz * 3];
        for y in 0..sz {
            let base = (195.0 - y as f64 * 2.0).round() as u8;
            for x in 0..sz {
                let o = (y * sz + x) * 3;
                cap[o] = base;
                cap[o + 1] = base.saturating_sub(10);
                cap[o + 2] = base.saturating_sub(20);
            }
        }
        let mut tpl = vec![0u8; sz * sz * 4];
        for &(x, y) in &[(10, 10), (11, 10), (10, 11), (11, 11), (12, 12), (13, 12)] {
            let co = (y * sz + x) * 3;
            cap[co] = 235;
            cap[co + 1] = 210;
            cap[co + 2] = 150;
            let to = (y * sz + x) * 4;
            tpl[to] = 235;
            tpl[to + 1] = 210;
            tpl[to + 2] = 150;
            tpl[to + 3] = 255;
        }
        let inset = IconBounds::new(2, 22, 1, 22);
        let grad_bg = estimate_region_vertical_bg(&cap, sz, inset.x0, inset.x1, inset.y0, inset.y1);
        let flat_bg = VerticalBg::flat(estimate_border_bg(&cap, sz, sz));
        let s_grad = score_icon(&cap, grad_bg, &tpl, sz, inset, 0.0);
        let s_flat = score_icon(&cap, flat_bg, &tpl, sz, inset, 0.0);
        assert!(
            s_grad > 0.98 && s_grad > s_flat + 0.20,
            "gradient bg should beat flat bg on faint icon: grad={s_grad:.3}, flat={s_flat:.3}"
        );
    }

    #[test]
    fn scrollbar_thumb_stays_continuous_beside_a_glint_in_a_tall_viewport() {
        let ui = UiTransform::new(960, 3840);
        let (w, h) = (ui.width as usize, ui.height as usize);
        let bottom_y = ui.design_h - 67.0;

        for (thumb_end, at_bottom) in [(7214, false), (7594, true)] {
            let mut raw = vec![190; w * h * 3];
            for y in 63..=thumb_end / 2 {
                let value = if y < 2399 { 145 } else { 214 };
                for x in 939..=941 {
                    let start = (y * w + x) * 3;
                    raw[start..start + 3].fill(value);
                }
            }
            // The glint is brighter than the thumb but does not overlap it.
            for y in 3700..=3711 {
                let start = (y * w + 933) * 3;
                raw[start..start + 9].fill(234);
            }

            let image = BgrImage::from_raw(w, h, raw);
            let sb = detect_scrollbar(&image, &ui, 1879.0, 100.0, bottom_y);
            assert!(sb.present);
            assert_eq!(sb.last_thumb_y, thumb_end as f64);
            assert_eq!(sb.at_bottom, at_bottom);
        }
    }

    #[test]
    fn scrollbar_handles_faded_bottom_track_and_long_thumb_and_phase_lock() {
        let ui = UiTransform::new(960, 2000); // 1920x4000 design space
        let w = ui.width as usize;
        let h = ui.height as usize;

        // Paint dark backdrop + scrollbar where bottom fade dims everything below y=3700 unless at true bottom.
        let paint_sb = |thumb_y0: f64, thumb_y1: f64, track_end: f64| -> BgrImage {
            let mut raw = vec![110u8; w * h * 3];
            let x_mid = ui.px(1881.0).round() as usize;
            for y in 0..h {
                let dy = y as f64 / ui.scale;
                if !(136.0..=track_end).contains(&dy) {
                    continue;
                }
                let val = if dy >= thumb_y0 && dy <= thumb_y1 {
                    215u8
                } else {
                    60u8
                };
                for x in (x_mid.saturating_sub(2))..=(x_mid + 2).min(w - 1) {
                    let o = (y * w + x) * 3;
                    raw[o] = val;
                    raw[o + 1] = val;
                    raw[o + 2] = val;
                }
            }
            BgrImage::from_raw(w, h, raw)
        };

        // Barely scrollable list (~1.05 pages): long bright thumb ends in bottom fade with 0 visible dark track.
        // Must report `present = true, at_top = true, at_bottom = false` so bottom fade is respected and it scrolls.
        let barely_scrollable = paint_sb(146.0, 3720.0, 3720.0);
        let sb_bare = detect_scrollbar(&barely_scrollable, &ui, 1881.0, 136.0, ui.design_h - 4.0);
        assert!(sb_bare.present && sb_bare.at_top && !sb_bare.at_bottom);

        // Non-scrollable screen with a short bright UI highlight (120d) and 0 dark track must stay `present = false`.
        let mut stray_glow_raw = vec![110u8; w * h * 3];
        let x_mid = ui.px(1881.0).round() as usize;
        for y in 0..h {
            let dy = y as f64 / ui.scale;
            if (3800.0..=3920.0).contains(&dy) {
                for x in (x_mid.saturating_sub(2))..=(x_mid + 2).min(w - 1) {
                    let o = (y * w + x) * 3;
                    stray_glow_raw[o] = 215;
                    stray_glow_raw[o + 1] = 215;
                    stray_glow_raw[o + 2] = 215;
                }
            }
        }
        let sb_glow = detect_scrollbar(
            &BgrImage::from_raw(w, h, stray_glow_raw),
            &ui,
            1881.0,
            136.0,
            ui.design_h - 4.0,
        );
        assert!(!sb_glow.present);

        // Non-scrollable screen with a floating 3D bubble crossing the scrollbar x (~20d dark + ~20d bright rim):
        // must stay `present = false` instead of triggering false scroll attempts.
        let mut bubble_raw = vec![110u8; w * h * 3];
        for y in 0..h {
            let dy = y as f64 / ui.scale;
            let val = if (3400.0..=3420.0).contains(&dy) {
                Some(60u8)
            } else if (3424.0..=3444.0).contains(&dy) {
                Some(215u8)
            } else {
                None
            };
            if let Some(v) = val {
                for x in (x_mid.saturating_sub(2))..=(x_mid + 2).min(w - 1) {
                    let o = (y * w + x) * 3;
                    bubble_raw[o] = v;
                    bubble_raw[o + 1] = v;
                    bubble_raw[o + 2] = v;
                }
            }
        }
        let sb_bubble = detect_scrollbar(
            &BgrImage::from_raw(w, h, bubble_raw),
            &ui,
            1881.0,
            136.0,
            ui.design_h - 4.0,
        );
        assert!(!sb_bubble.present);

        // Penultimate page where bottom fade cuts thumb at y=3720 and hides track below (below=0):
        // must NOT falsely report `at_bottom = true` when viewport bottom is 3996.
        let penult = paint_sb(2600.0, 3720.0, 3720.0);
        let sb_penult = detect_scrollbar(&penult, &ui, 1881.0, 136.0, ui.design_h - 4.0);
        assert!(sb_penult.present && !sb_penult.at_bottom);

        // True bottom: bottom fade turns off and bright thumb reaches 3986 (within 24d of 3996).
        let at_bot = paint_sb(2860.0, 3986.0, 3986.0);
        let sb_bot = detect_scrollbar(&at_bot, &ui, 1881.0, 136.0, ui.design_h - 4.0);
        assert!(sb_bot.present && sb_bot.at_bottom && sb_bot.track_below_thumb == 0);

        // Standard 1080p penultimate page: 7.5% fade cuts thumb at ~1037 while real bottom is 1066 (sb_bot=1076).
        let ui_1080 = UiTransform::new(1920, 1080);
        let paint_1080 = |thumb_y0: f64, thumb_y1: f64| -> BgrImage {
            let mut raw = vec![110u8; 1920 * 1080 * 3];
            for y in 136..=(thumb_y1 as usize).min(1079) {
                let val = if (y as f64) >= thumb_y0 { 215u8 } else { 60u8 };
                for x in 1879..=1883 {
                    let o = (y * 1920 + x) * 3;
                    raw[o] = val;
                    raw[o + 1] = val;
                    raw[o + 2] = val;
                }
            }
            BgrImage::from_raw(1920, 1080, raw)
        };
        let sb_1080_penult =
            detect_scrollbar(&paint_1080(800.0, 1037.0), &ui_1080, 1881.0, 136.0, 1076.0);
        assert!(sb_1080_penult.present && !sb_1080_penult.at_bottom);
        let sb_1080_bot =
            detect_scrollbar(&paint_1080(830.0, 1066.0), &ui_1080, 1881.0, 136.0, 1076.0);
        assert!(sb_1080_bot.present && sb_1080_bot.at_bottom);

        // Phase-lock test: draw bright horizontal divider bars at true_y + 261.5 (Rejuvenate).
        let mut grid_raw = vec![50u8; w * h * 3];
        let true_y = 140.0;
        for row in 0..4 {
            let bar_y = true_y + row as f64 * 368.0 + 261.5;
            for y in 0..h {
                let dy = y as f64 / ui.scale;
                if (dy - bar_y).abs() <= 2.5 {
                    for x in 120..900 {
                        let o = (y * w + x) * 3;
                        grid_raw[o] = 220;
                        grid_raw[o + 1] = 220;
                        grid_raw[o + 2] = 220;
                    }
                }
            }
        }
        let grid_img = BgrImage::from_raw(w, h, grid_raw);
        let perturbed_rows: Vec<f64> = (0..4).map(|r| true_y + 4.0 + r as f64 * 368.0).collect();
        let corr = refine_grid_phase(
            &grid_img,
            &ui,
            GridPhaseKind::Rejuvenate,
            238.0,
            6,
            264.0,
            &perturbed_rows,
        );
        assert!(
            (corr + 4.0).abs() <= 0.6,
            "expected phase correction ~-4.0, got {corr:.2}"
        );
    }

    #[test]
    fn detect_dress_quality_classifies_rarity_ribbons_and_rejects_parchment() {
        let ui = UiTransform::new(960, 2000);
        let w = ui.width as usize;
        let h = ui.height as usize;

        let make_card = |ribbon_rgb: [u8; 3]| -> BgrImage {
            let mut raw = vec![0u8; w * h * 3];
            for y in 0..h {
                let dy = y as f64 / ui.scale;
                let rgb = if (379.0..=388.0).contains(&dy) {
                    ribbon_rgb
                } else {
                    [220, 205, 185] // warm parchment
                };
                for x in 0..w {
                    let o = (y * w + x) * 3;
                    raw[o] = rgb[2];
                    raw[o + 1] = rgb[1];
                    raw[o + 2] = rgb[0];
                }
            }
            BgrImage::from_raw(w, h, raw)
        };

        // Card at (303, 100) -> ribbon at y=379..388 (card_dy + 279..288)
        assert_eq!(
            detect_dress_quality(&make_card([244, 166, 176]), &ui, 303.0, 100.0),
            Some(5)
        );
        assert_eq!(
            detect_dress_quality(&make_card([194, 171, 205]), &ui, 303.0, 100.0),
            Some(4)
        );
        assert_eq!(
            detect_dress_quality(&make_card([180, 196, 212]), &ui, 303.0, 100.0),
            Some(3)
        );
        assert_eq!(
            detect_dress_quality(&make_card([206, 168, 132]), &ui, 303.0, 100.0),
            Some(2)
        );
        assert_eq!(
            detect_dress_quality(&make_card([220, 205, 185]), &ui, 303.0, 100.0),
            None
        );
    }

    #[test]
    fn measure_vertical_shift_reports_margin_against_periodic_rows() {
        let (w, h) = (320usize, 600usize);
        let row_step = 100i32;

        // Distinct non-repeating texture across rows -> strong positive margin.
        let mut prev_unique = vec![128u8; w * h * 3];
        let mut curr_unique = vec![128u8; w * h * 3];
        let shift = 140usize;
        for y in 0..h {
            for x in 0..w {
                let v = (((x * 13 + y * 29 + (y / 40) * 97 + (x * y) / 17) % 200) + 20) as u8;
                let o = (y * w + x) * 3;
                prev_unique[o] = v;
                prev_unique[o + 1] = v;
                prev_unique[o + 2] = v;
                if y >= shift {
                    let dst = ((y - shift) * w + x) * 3;
                    curr_unique[dst] = v;
                    curr_unique[dst + 1] = v;
                    curr_unique[dst + 2] = v;
                }
            }
        }
        let m_unique = measure_vertical_shift(
            &BgrImage::from_raw(w, h, prev_unique),
            &BgrImage::from_raw(w, h, curr_unique),
            20,
            300,
            280,
            120,
            40,
            row_step,
        );
        assert!(
            (m_unique.disp_px - shift as f64).abs() <= 1.0
                && m_unique.score > 0.98
                && m_unique.margin > 0.40,
            "unexpected unique shift: {m_unique:?}"
        );

        // Strictly periodic pattern every `row_step` -> runner-up ties peak (margin ~ 0).
        let mut periodic = vec![0u8; w * h * 3];
        for y in 0..h {
            let py = y % (row_step as usize);
            for x in 0..w {
                let v = (((x * 17 + py * 31) % 200) + 20) as u8;
                let o = (y * w + x) * 3;
                periodic[o] = v;
                periodic[o + 1] = v;
                periodic[o + 2] = v;
            }
        }
        let img_p = BgrImage::from_raw(w, h, periodic);
        let m_periodic = measure_vertical_shift(&img_p, &img_p, 20, 300, 280, 120, 40, row_step);
        assert!(
            m_periodic.score > 0.98 && m_periodic.margin < 0.02,
            "periodic pattern should report near-zero margin: {m_periodic:?}"
        );
    }

    #[test]
    fn classify_rejuv_level_prefers_crisp_digit_over_top_right_bubble() {
        let mut digits = [[0u8; 4]; 10];
        // Synthetic 2x2 templates where digit 0 has an active diagonal.
        digits[0] = [255, 10, 10, 255];
        for (idx, tpl) in digits.iter_mut().enumerate().skip(1) {
            *tpl = [10, 255, if idx % 2 == 0 { 255 } else { 10 }, 10];
        }
        let catalog = ScanCatalog {
            meta: CatalogMetadata::default(),
            icon_sz: 1,
            suit_w: 1,
            suit_h: 1,
            digit_w: 2,
            digit_h: 2,
            q_w: 1,
            q_h: 1,
            digits: std::array::from_fn(|i| digits[i].to_vec()),
            make_question: vec![0],
            icon_pool: Vec::new(),
            rejuv_categories: Vec::new(),
            suits: Vec::new(),
            rare_pieces: Vec::new(),
            aromas: Vec::new(),
            momo_cloaks: Vec::new(),
        };

        let ui = UiTransform::new(1920, 1080);
        let (w, h) = (1920usize, 1080usize);
        let (card_dx, card_dy) = (238.0, 136.0);
        let mut raw = vec![60u8; w * h * 3];

        // Paint a bright 3D bubble over the top-right star box (star_delta = 140 >> 35).
        for y in (card_dy as usize + 28)..(card_dy as usize + 40) {
            for x in (card_dx as usize + 216)..(card_dx as usize + 228) {
                let o = (y * w + x) * 3;
                raw[o..o + 3].copy_from_slice(&[200, 200, 200]);
            }
        }

        // Without any digit (localized MAX), top-right star classifies as Lv.10.
        let img_max = BgrImage::from_raw(w, h, raw.clone());
        let r_max = classify_rejuv_level(&img_max, &ui, card_dx, card_dy, &catalog);
        assert_eq!(r_max.level, 10);

        // With digit 0 present in the level strip, digit match beats the top-right bubble.
        let gx = card_dx as usize + 145;
        let gy = card_dy as usize + 224;
        for dy in 0..2 {
            for dx in 0..2 {
                let v = digits[0][dy * 2 + dx];
                let o = ((gy + dy) * w + (gx + dx)) * 3;
                raw[o..o + 3].copy_from_slice(&[v, v, v]);
            }
        }
        let img_lv0 = BgrImage::from_raw(w, h, raw);
        let r_lv0 = classify_rejuv_level(&img_lv0, &ui, card_dx, card_dy, &catalog);
        assert_eq!(r_lv0.level, 0);
        assert!(r_lv0.confidence > 0.99);
    }
}
