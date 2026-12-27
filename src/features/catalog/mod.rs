pub mod update;

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::SYSTEMTIME;
use windows::Win32::System::Time::SystemTimeToTzSpecificLocalTime;

use crate::core::{AppVersion, Error, arg, error, error_with, with_detail};
use crate::utils::file;
use crate::vision::BgrImage;

const MAGIC: &[u8; 4] = b"N5CM";
const FORMAT_VERSION: u16 = 3;
const FLAG_ZLIB: u16 = 1;
const HEADER_PREFIX_LEN: usize = 20;
const HEADER_FIXED_LEN: usize = 33;
const MAX_GAME_VERSION_LEN: usize = 64;

/// zh, zh-Hant, en, ja-JP, ko, de, es, fr, id, it, pt, th.
pub const LANG_COUNT: usize = 12;

/// Glyph families in catalog order: zh/en, zh-Hant, ja-JP, ko, de/es/fr/id/it/pt, th.
pub const ASCII_FAMILY_COUNT: usize = 6;

pub const fn ascii_family_for_lang(lang: usize) -> usize {
    match lang {
        1 => 1,
        3 => 2,
        4 => 3,
        5..=10 => 4,
        11 => 5,
        _ => 0,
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

#[derive(Debug, Clone, Default)]
pub struct PackedTextMask {
    pub w: u16,
    pub h: u16,
    pub active_w: u16,
    pub pixels: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct ProportionalGlyph {
    pub ch: char,
    pub advance: f32,
    pub xmin: i16,
    pub ymin: i16,
    pub w: u16,
    pub h: u16,
    pub bitmap: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct CourseBookEntry {
    pub ach_id: u8,
    pub tab_index: u8,
    pub special_index: u8,
    pub digit_family: u8,
    pub themes: Vec<CourseThemeEntry>,
}

#[derive(Debug, Clone)]
pub struct CourseThemeEntry {
    pub obfs_theme_id: u32,
    pub slot_index: u8,
    pub icon_idx: usize,
    pub stories: Vec<CourseStoryEntry>,
}

#[derive(Debug, Clone)]
pub struct CourseStoryEntry {
    pub tasks: Vec<CourseTaskEntry>,
}

#[derive(Debug, Clone)]
pub struct CourseTaskEntry {
    pub obfs_task_id: u32,
    pub display_index: u16,
    pub total_stage: u8,
    pub column: u8,
    pub is_full_hidden: bool,
    pub stage_points: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct ReadableRegionEntry {
    pub masks: [PackedTextMask; LANG_COUNT],
}

#[derive(Debug, Clone)]
pub struct ReadableBookEntry {
    pub edition_id: String,
    pub province_id: u8,
    pub region_idx: u8,
    pub dep_book_idx: Option<u16>,
    pub title_masks: [PackedTextMask; LANG_COUNT],
}

#[derive(Debug, Clone)]
pub struct RecordAlbumEntry {
    pub obfs_album_id: u32,
    pub cover_icon_idx: usize,
    pub tracks: Vec<RecordTrackEntry>,
}

#[derive(Debug, Clone)]
pub struct RecordTrackEntry {
    pub obfs_track_id: u32,
    pub sort: i32,
    pub duration_secs: i16,
    pub title_masks: [PackedTextMask; LANG_COUNT],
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

#[derive(Debug, Clone, Default)]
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
    pub anchor_w: usize,
    pub anchor_h: usize,
    pub ui_anchors_readables: [PackedTextMask; LANG_COUNT],
    pub ui_anchors_gramophone: [PackedTextMask; LANG_COUNT],
    pub course_digit_w: usize,
    pub course_digit_h: usize,
    pub course_digits: [[Vec<u8>; 10]; 4],
    pub course_books: Vec<CourseBookEntry>,
    pub region_mask_w: usize,
    pub region_mask_h: usize,
    pub readable_regions: Vec<ReadableRegionEntry>,
    pub book_mask_w: usize,
    pub book_mask_h: usize,
    pub readable_books: Vec<ReadableBookEntry>,
    pub track_mask_w: usize,
    pub track_mask_h: usize,
    pub record_albums: Vec<RecordAlbumEntry>,
    pub duration_glyphs: [Vec<ProportionalGlyph>; ASCII_FAMILY_COUNT],
    pub header_count_glyphs: [Vec<ProportionalGlyph>; ASCII_FAMILY_COUNT],
    pub course_pct_cu_glyphs: [Vec<ProportionalGlyph>; ASCII_FAMILY_COUNT],
    pub course_pct_18_glyphs: [Vec<ProportionalGlyph>; ASCII_FAMILY_COUNT],
    pub course_pct_24_glyphs: [Vec<ProportionalGlyph>; ASCII_FAMILY_COUNT],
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
        "missing catalog file",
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

    fn string(&mut self) -> Result<String, Error> {
        let len = self.u16()? as usize;
        String::from_utf8(self.take(len)?.to_vec()).map_err(|_| error("error.catalog.unavailable"))
    }

    fn mask_size(&mut self) -> Result<(usize, usize), Error> {
        let w = self.u16()? as usize;
        let h = self.u16()? as usize;
        if w == 0 || !w.is_multiple_of(4) || h == 0 {
            return Err(error("error.catalog.unavailable"));
        }
        Ok((w, h))
    }

    fn masks(&mut self, w: usize, h: usize) -> Result<[PackedTextMask; LANG_COUNT], Error> {
        let mut masks: [PackedTextMask; LANG_COUNT] = Default::default();
        for mask in &mut masks {
            let active_w = self.u16()?;
            if active_w as usize > w {
                return Err(error("error.catalog.unavailable"));
            }
            let data = self.take(w * h / 4)?;
            let mut pixels = Vec::with_capacity(w * h);
            for &b in data {
                pixels.extend([b & 3, (b >> 2) & 3, (b >> 4) & 3, b >> 6].map(|q| q * 85));
            }
            *mask = PackedTextMask {
                w: w as u16,
                h: h as u16,
                active_w,
                pixels,
            };
        }
        Ok(masks)
    }

    fn glyphs(&mut self) -> Result<Vec<ProportionalGlyph>, Error> {
        let mut glyphs = Vec::new();
        for _ in 0..self.u8()? {
            let ch =
                char::from_u32(self.u32()?).ok_or_else(|| error("error.catalog.unavailable"))?;
            let advance = self.u16()? as f32 / 256.0;
            let xmin = self.u16()? as i16;
            let ymin = self.u16()? as i16;
            let w = self.u16()?;
            let h = self.u16()?;
            let bitmap = self.take(w as usize * h as usize)?.to_vec();
            glyphs.push(ProportionalGlyph {
                ch,
                advance,
                xmin,
                ymin,
                w,
                h,
                bitmap,
            });
        }
        Ok(glyphs)
    }

    fn glyph_families(&mut self) -> Result<[Vec<ProportionalGlyph>; ASCII_FAMILY_COUNT], Error> {
        let mut out: [Vec<ProportionalGlyph>; ASCII_FAMILY_COUNT] = Default::default();
        for slot in &mut out {
            *slot = self.glyphs()?;
        }
        Ok(out)
    }

    fn course_books(&mut self) -> Result<Vec<CourseBookEntry>, Error> {
        let mut books = Vec::new();
        for _ in 0..self.u8()? {
            let ach_id = self.u8()?;
            let tab_index = self.u8()?;
            let special_index = self.u8()?;
            let digit_family = self.u8()?;
            if digit_family >= 4 {
                return Err(error("error.catalog.unavailable"));
            }

            let mut themes = Vec::new();
            for _ in 0..self.u8()? {
                let obfs_theme_id = self.u32()?;
                let slot_index = self.u8()?;
                let icon_idx = self.u32()? as usize;
                let mut stories = Vec::new();
                for _ in 0..self.u8()? {
                    let mut tasks = Vec::new();
                    for _ in 0..self.u16()? {
                        let obfs_task_id = self.u32()?;
                        let display_index = self.u16()?;
                        let total_stage = self.u8()?;
                        let column = self.u8()?;
                        let hidden_flag = self.u8()?;
                        if hidden_flag > 1 {
                            return Err(error("error.catalog.unavailable"));
                        }
                        let stage_points = self.take(usize::from(total_stage))?.to_vec();
                        tasks.push(CourseTaskEntry {
                            obfs_task_id,
                            display_index,
                            total_stage,
                            column,
                            is_full_hidden: hidden_flag != 0,
                            stage_points,
                        });
                    }
                    stories.push(CourseStoryEntry { tasks });
                }
                themes.push(CourseThemeEntry {
                    obfs_theme_id,
                    slot_index,
                    icon_idx,
                    stories,
                });
            }
            books.push(CourseBookEntry {
                ach_id,
                tab_index,
                special_index,
                digit_family,
                themes,
            });
        }
        Ok(books)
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

    let (anchor_w, anchor_h) = r.mask_size()?;
    let ui_anchors_readables = r.masks(anchor_w, anchor_h)?;
    let ui_anchors_gramophone = r.masks(anchor_w, anchor_h)?;

    let course_digit_w = r.u8()? as usize;
    let course_digit_h = r.u8()? as usize;
    if course_digit_w == 0 || course_digit_h == 0 {
        return Err(error("error.catalog.unavailable"));
    }
    let mut course_digits: [[Vec<u8>; 10]; 4] = Default::default();
    for digit in course_digits.iter_mut().flatten() {
        *digit = r.take(course_digit_w * course_digit_h)?.to_vec();
    }
    let course_books = r.course_books()?;

    let (region_mask_w, region_mask_h) = r.mask_size()?;
    let mut readable_regions = Vec::new();
    for _ in 0..r.u8()? {
        readable_regions.push(ReadableRegionEntry {
            masks: r.masks(region_mask_w, region_mask_h)?,
        });
    }

    let (book_mask_w, book_mask_h) = r.mask_size()?;
    let book_count = r.u16()?;
    let mut readable_books = Vec::new();
    for _ in 0..book_count {
        let edition_id = r.string()?;
        let province_id = r.u8()?;
        let region_idx = r.u8()?;
        let dep = r.u16()?;
        if region_idx as usize >= readable_regions.len() || (dep != u16::MAX && dep >= book_count) {
            return Err(error("error.catalog.unavailable"));
        }
        readable_books.push(ReadableBookEntry {
            edition_id,
            province_id,
            region_idx,
            dep_book_idx: (dep != u16::MAX).then_some(dep),
            title_masks: r.masks(book_mask_w, book_mask_h)?,
        });
    }

    let (track_mask_w, track_mask_h) = r.mask_size()?;
    let mut record_albums = Vec::new();
    for _ in 0..r.u16()? {
        let obfs_album_id = r.u32()?;
        let cover_icon_idx = r.u32()? as usize;

        let mut tracks = Vec::new();
        for _ in 0..r.u16()? {
            tracks.push(RecordTrackEntry {
                obfs_track_id: r.u32()?,
                sort: r.u32()? as i32,
                duration_secs: r.u16()? as i16,
                title_masks: r.masks(track_mask_w, track_mask_h)?,
            });
        }
        record_albums.push(RecordAlbumEntry {
            obfs_album_id,
            cover_icon_idx,
            tracks,
        });
    }

    let duration_glyphs = r.glyph_families()?;
    let header_count_glyphs = r.glyph_families()?;
    let course_pct_cu_glyphs = r.glyph_families()?;
    let course_pct_18_glyphs = r.glyph_families()?;
    let course_pct_24_glyphs = r.glyph_families()?;

    if r.pos != payload.len()
        || course_books
            .iter()
            .flat_map(|b| &b.themes)
            .any(|t| t.icon_idx >= pool_count)
        || record_albums.iter().any(|a| a.cover_icon_idx >= pool_count)
    {
        return Err(error("error.catalog.unavailable"));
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
        anchor_w,
        anchor_h,
        ui_anchors_readables,
        ui_anchors_gramophone,
        course_digit_w,
        course_digit_h,
        course_digits,
        course_books,
        region_mask_w,
        region_mask_h,
        readable_regions,
        book_mask_w,
        book_mask_h,
        readable_books,
        track_mask_w,
        track_mask_h,
        record_albums,
        duration_glyphs,
        header_count_glyphs,
        course_pct_cu_glyphs,
        course_pct_18_glyphs,
        course_pct_24_glyphs,
    })
}

/// Project before averaging: a saturated backdrop and a neutral foreground can
/// otherwise average to the same color as an antialiased stroke.
pub fn extract_soft_ink(
    bgr: &BgrImage,
    rect: [i32; 4],
    bg_rgb: [f32; 3],
    fg_rgb: [f32; 3],
    out_w: usize,
    out_h: usize,
) -> Vec<u8> {
    let [left, top, right, bottom] = rect;
    let mut out = vec![0; out_w * out_h];
    let axis: [f32; 3] = std::array::from_fn(|c| bg_rgb[c] - fg_rgb[c]);
    let norm = axis.iter().map(|v| v * v).sum::<f32>();
    if norm < 1.0 || right <= left || bottom <= top || out.is_empty() {
        return out;
    }

    let sx = (right - left) as f32 / out_w as f32;
    let sy = (bottom - top) as f32 / out_h as f32;
    for (j, row) in out.chunks_exact_mut(out_w).enumerate() {
        let y0 = top as f32 + j as f32 * sy;
        let y1 = y0 + sy;
        for (i, value) in row.iter_mut().enumerate() {
            let x0 = left as f32 + i as f32 * sx;
            let x1 = x0 + sx;
            let mut sum = 0.0;
            for y in y0.floor() as usize..(y1.ceil() as usize).min(bgr.height()) {
                let wy = y1.min((y + 1) as f32) - y0.max(y as f32);
                for x in x0.floor() as usize..(x1.ceil() as usize).min(bgr.width()) {
                    let wx = x1.min((x + 1) as f32) - x0.max(x as f32);
                    let offset = (y * bgr.width() + x) * 3;
                    let mut dot = 0.0;
                    let mut dist = 0.0;
                    for c in 0..3 {
                        let delta = bg_rgb[c] - bgr.as_bytes()[offset + 2 - c] as f32;
                        dot += delta * axis[c];
                        dist += delta * delta;
                    }
                    let alpha = (dot / norm).clamp(0.0, 1.0);
                    let residual = (dist - 2.0 * alpha * dot + alpha * alpha * norm).max(0.0);
                    sum += wx * wy * alpha / (1.0 + residual / (0.04 * norm + 64.0));
                }
            }
            *value = (sum * 255.0 / (sx * sy)).round() as u8;
        }
    }
    out
}

pub fn match_text_mask(
    observed_ink: &[u8],
    obs_w: usize,
    obs_h: usize,
    mask: &PackedTextMask,
    max_dx: i32,
    max_dy: i32,
) -> f32 {
    if obs_w == 0 || observed_ink.len() != obs_w * obs_h || mask.active_w == 0 || mask.w == 0 {
        return 0.0;
    }

    let width = (usize::from(mask.active_w.max(16)) + 8 + max_dx.max(0) as usize).min(obs_w);
    let mut strokes = Vec::new();
    let mut energy = 0u64;
    for (y, row) in mask.pixels.chunks_exact(mask.w as usize).enumerate() {
        for (x, &v) in row.iter().take(width).enumerate() {
            if v != 0 {
                strokes.push((x as i32, y as i32, v as u64));
                energy += u64::from(v).pow(2);
            }
        }
    }

    // Keep the norm independent of offset, including any unexplained suffix.
    let observed = observed_ink
        .iter()
        .map(|&v| u64::from(v).pow(2))
        .sum::<u64>();
    if energy == 0 || observed == 0 {
        return 0.0;
    }

    let mut best = 0;
    for dy in -max_dy..=max_dy {
        for dx in -max_dx..=max_dx {
            let mut dot = 0;
            for &(x, y, v) in &strokes {
                let (x, y) = ((x + dx) as usize, (y + dy) as usize);
                if x < width && y < obs_h {
                    dot += v * observed_ink[y * obs_w + x] as u64;
                }
            }
            best = best.max(dot);
        }
    }
    best as f32 / (energy as f32 * observed as f32).sqrt()
}

pub fn detect_language_from_anchors(
    observed_ink: &[u8],
    obs_w: usize,
    obs_h: usize,
    anchors: &[PackedTextMask; LANG_COUNT],
) -> (usize, f32) {
    let mut best = (0, 0.0);
    for (i, mask) in anchors.iter().enumerate() {
        let score = match_text_mask(observed_ink, obs_w, obs_h, mask, 3, 2);
        if score > best.1 {
            best = (i, score);
        }
    }
    best
}

/// The catalog rasterizes from the left edge at half scale. The button labels
/// are centered, so center each candidate by its measured text advance.
pub(crate) fn centered_anchor(
    bgr: &BgrImage,
    center: [i32; 2],
    bg: [f32; 3],
    fg: [f32; 3],
    anchors: &[PackedTextMask; LANG_COUNT],
) -> (usize, f32) {
    let mut best = (0, 0.0);
    for (lang, mask) in anchors.iter().enumerate() {
        let w = mask.w as usize;
        let h = mask.h as usize;
        let left = center[0] - i32::from(mask.active_w);
        let top = center[1] - h as i32;
        let rect = [left, top, left + 2 * w as i32, top + 2 * h as i32];
        let mut ink = extract_soft_ink(bgr, rect, bg, fg, w, h);
        for row in ink.chunks_exact_mut(w) {
            row[(mask.active_w as usize + 6).min(w)..].fill(0);
        }
        let score = match_text_mask(&ink, w, h, mask, 4, 3);
        if score > best.1 {
            best = (lang, score);
        }
    }
    best
}

/// Choose a common baseline and a path through pen positions. A blank column
/// leaves its full squared error in the result; each glyph must reduce it.
pub fn read_proportional_ascii(
    observed_ink: &[u8],
    obs_w: usize,
    obs_h: usize,
    glyphs: &[ProportionalGlyph],
    allowed: &str,
) -> Option<(String, f32)> {
    if obs_w == 0 || observed_ink.len() != obs_w * obs_h {
        return None;
    }

    let bottom = observed_ink
        .chunks_exact(obs_w)
        .rposition(|row| row.iter().any(|&v| v >= 96))?
        + 1;
    let energy = observed_ink
        .iter()
        .map(|&v| i64::from(v).pow(2))
        .sum::<i64>();
    let glyphs: Vec<_> = glyphs
        .iter()
        .filter(|g| allowed.contains(g.ch) && g.w > 0 && g.h > 0)
        .map(|g| {
            (
                g,
                g.bitmap.iter().map(|&v| i64::from(v).pow(2)).sum::<i64>(),
            )
        })
        .collect();
    let min_y = glyphs.iter().map(|(g, _)| g.ymin).min()? as i32;
    let max_y = glyphs.iter().map(|(g, _)| g.ymin).max()? as i32;

    let mut best = None;
    let mut best_gain = 0;
    let mut gains = vec![0i64; obs_w + 1];
    let mut path = vec![(0, None); obs_w + 1];
    for baseline in
        (bottom as i32 + min_y - 5).max(4)..=(bottom as i32 + max_y + 2).min(obs_h as i32)
    {
        gains.fill(0);
        for x in 0..obs_w {
            if gains[x] >= gains[x + 1] {
                gains[x + 1] = gains[x];
                path[x + 1] = (x, None);
            }
            for &(g, glyph_energy) in &glyphs {
                let left = x as i32 + g.xmin as i32;
                let top = baseline - g.ymin as i32 - g.h as i32;
                if left < 0
                    || top < 0
                    || left + g.w as i32 > obs_w as i32
                    || top + g.h as i32 > obs_h as i32
                {
                    continue;
                }
                let mut dot = 0i64;
                for (y, stroke) in g.bitmap.chunks_exact(g.w as usize).enumerate() {
                    let start = (top as usize + y) * obs_w + left as usize;
                    for (&v, &p) in stroke.iter().zip(&observed_ink[start..]) {
                        dot += i64::from(v) * i64::from(p);
                    }
                }
                let gain = 2 * dot - glyph_energy;
                if gain <= glyph_energy / 10 {
                    continue;
                }

                for kern in -1i32..=1 {
                    let advance = (g.advance.round() as i32 + kern).max(1);
                    let end = (x + advance as usize).min(obs_w);
                    let score = gains[x] + gain - i64::from(kern.abs()) * glyph_energy / 50;
                    if score > gains[end] {
                        gains[end] = score;
                        path[end] = (x, Some(g.ch));
                    }
                }
            }
        }

        if gains[obs_w] > best_gain {
            best_gain = gains[obs_w];
            let mut chars = Vec::new();
            let mut x = obs_w;
            while x > 0 {
                let (prev, ch) = path[x];
                if let Some(ch) = ch {
                    chars.push(ch);
                }
                x = prev;
            }
            best = Some((
                chars.into_iter().rev().collect(),
                (best_gain as f32 / energy as f32).min(1.0),
            ));
        }
    }
    best
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn soft_ink_keeps_coverage_and_rejects_colored_noise() {
        let frame = BgrImage::from_raw(4, 1, vec![0, 0, 0, 255, 255, 255, 0, 255, 0, 0, 255, 0]);
        let ink = extract_soft_ink(&frame, [0, 0, 4, 1], [255.0; 3], [0.0; 3], 2, 1);
        assert_eq!(ink[0], 128);
        assert!(ink[1] < 32);
    }

    #[test]
    fn mask_matching_penalizes_unexplained_suffixes() {
        let mut mask = PackedTextMask {
            w: 32,
            h: 1,
            active_w: 2,
            pixels: vec![0; 32],
        };
        mask.pixels[..2].fill(255);
        let mut obs = vec![0; 32];
        obs[2..4].fill(255);
        assert!(match_text_mask(&obs, 32, 1, &mask, 2, 0) > 0.99);
        obs[25..28].fill(255);
        assert!(match_text_mask(&obs, 32, 1, &mask, 2, 0) < 0.7);
    }

    #[test]
    fn proportional_text_handles_bearings_and_kerning() {
        let glyphs = [
            ProportionalGlyph {
                ch: '1',
                advance: 3.0,
                xmin: 1,
                ymin: 0,
                w: 1,
                h: 3,
                bitmap: vec![255; 3],
            },
            ProportionalGlyph {
                ch: '.',
                advance: 2.0,
                xmin: 0,
                ymin: 0,
                w: 1,
                h: 1,
                bitmap: vec![255],
            },
        ];
        let mut ink = vec![0; 8 * 5];
        for y in 1..4 {
            ink[y * 8 + 1] = 255;
            ink[y * 8 + 7] = 255;
        }
        ink[3 * 8 + 4] = 255;
        let (text, score) = read_proportional_ascii(&ink, 8, 5, &glyphs, "1.").unwrap();
        assert_eq!(text, "1.1");
        assert!(score > 0.99);
        assert!(read_proportional_ascii(&[0; 40], 8, 5, &glyphs, "1.").is_none());
    }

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
        assert!(!cat.course_books.is_empty());
        assert!(!cat.readable_books.is_empty());
        assert!(!cat.record_albums.is_empty());
        assert!(cat.duration_glyphs[0].iter().any(|g| g.ch == ':'));
        assert!(cat.header_count_glyphs[0].iter().any(|g| g.ch == '/'));
        assert!(cat.course_pct_cu_glyphs[0].iter().any(|g| g.ch == '%'));
        assert!(cat.course_pct_18_glyphs[0].iter().any(|g| g.ch == '%'));
        assert!(cat.course_pct_24_glyphs[0].iter().any(|g| g.ch == '%'));
        assert!(
            cat.course_books
                .iter()
                .flat_map(|b| &b.themes)
                .flat_map(|t| &t.stories)
                .flat_map(|s| &s.tasks)
                .all(|task| task.stage_points.len() == usize::from(task.total_stage))
        );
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

        raw.extend([4, 0, 1, 0]);
        for _ in 0..2 * LANG_COUNT {
            raw.extend([4, 0, 0b11100100]);
        }
        raw.extend([1, 1]);
        raw.extend([0; 40]);
        raw.push(0); // Course books
        raw.extend([4, 0, 1, 0, 0]); // Regions
        raw.extend([4, 0, 1, 0, 0, 0]); // Readable books
        raw.extend([4, 0, 1, 0, 0, 0]); // Albums
        raw.extend([0; 5 * ASCII_FAMILY_COUNT]); // Five empty glyph sets per family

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
        assert_eq!(cat.ui_anchors_gramophone[11].pixels, [0, 85, 170, 255]);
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
