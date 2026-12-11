pub mod update;

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::System::Time::SystemTimeToTzSpecificLocalTime;

use crate::core::{AppVersion, Error, arg, error, error_with, with_detail};
use crate::utils::file;
use crate::utils::string::path_utf8;

const MAGIC: &[u8; 4] = b"N5CM";
const FORMAT_VERSION: u16 = 2;
const FLAG_ZLIB: u16 = 1;
const HEADER_PREFIX_LEN: usize = 20;
const HEADER_FIXED_LEN: usize = 33;
const MAX_GAME_VERSION_LEN: usize = 64;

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
        assert!(
            parse_catalog(
                b"N5CM\x01\x00\x01\x00\x00\x00\x00\x00\x01\x00\x00\x00\x00\x00\x00\x00\x053.0.1"
            )
            .is_err()
        );
        let mut zero_ts = build_synthetic_catalog(
            FORMAT_VERSION,
            AppVersion::new(0, 3, 0),
            AppVersion::ZERO,
            "3.0.1",
            1,
        );
        zero_ts[24..32].fill(0);
        assert!(parse_catalog(&zero_ts).is_err());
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
}
