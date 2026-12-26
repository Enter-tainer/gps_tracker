//! Native EXIF/TIFF/JPEG probing and GPS write helpers.
//!
//! Three write engines are supported:
//! - `TiffAppend`: zero-copy, append-only IFD0 relocation for classic TIFF / RAW files.
//! - `JpegApp1`: rewrite the embedded `APP1 Exif\0\0` TIFF payload (or synthesize one).
//! - `ExifToolFallback`: persistent `exiftool -stay_open` session for formats we do not
//!   parse natively (CR3, HEIC, RAF, ...) or JPEGs whose APP1 segment would overflow.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::str::FromStr;

use chrono::{FixedOffset, NaiveDateTime};
use serde::Serialize;

use crate::error::{CliError, Result};

pub mod fallback;
pub mod jpeg;
pub mod tiff;

pub use fallback::ExifToolSession;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum FileKind {
    TiffRaw,
    Jpeg,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum WriteEngine {
    TiffAppend,
    JpegApp1,
    ExifToolFallback,
}

#[derive(Debug, Clone)]
pub struct PhotoMeta {
    pub path: PathBuf,
    pub kind: FileKind,
    pub capture_utc_ms: Option<i64>,
    pub raw_datetime: Option<String>,
    pub offset_str: Option<String>,
    pub subsec: Option<String>,
    pub has_gps: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct GpsWriteData {
    pub lat: f64,
    pub lon: f64,
    pub alt: Option<f64>,
    /// UTC epoch milliseconds written into `GPSDateStamp` + `GPSTimeStamp`.
    pub utc_ms: i64,
}

/// Detect a file kind from an open reader (consumes up to 4 bytes).
fn detect_file_kind_reader<R: Read>(r: &mut R) -> Result<FileKind> {
    let mut buf = [0u8; 4];
    let mut filled = 0usize;
    while filled < buf.len() {
        let n = r.read(&mut buf[filled..])?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    if filled >= 4 && (&buf == b"II\x2a\x00" || &buf == b"MM\x00\x2a") {
        return Ok(FileKind::TiffRaw);
    }
    if filled >= 2 && buf[0] == 0xFF && buf[1] == 0xD8 {
        return Ok(FileKind::Jpeg);
    }
    Ok(FileKind::Other)
}

/// Detect a file kind from its leading magic bytes (extension is never consulted here).
pub fn detect_file_kind(path: &Path) -> Result<FileKind> {
    let mut f = File::open(path)?;
    detect_file_kind_reader(&mut f)
}

/// Filter known photo / RAW extensions (case-insensitive).
pub fn is_candidate_photo_ext(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "arw"
            | "dng"
            | "nef"
            | "nrw"
            | "cr2"
            | "cr3"
            | "orf"
            | "rw2"
            | "pef"
            | "srw"
            | "raf"
            | "jpg"
            | "jpeg"
            | "tif"
            | "tiff"
            | "heic"
            | "heif"
            | "webp"
            | "3fr"
            | "rwl"
            | "iiq"
            | "x3f"
            | "png"
    )
}

/// Probe a photo's capture timestamp and existing-GPS status with a single file open.
pub fn probe_photo(path: &Path, fallback_tz_offset_sec: i32) -> Result<PhotoMeta> {
    let mut f = File::open(path)?;
    let kind = detect_file_kind_reader(&mut f)?;
    match kind {
        FileKind::TiffRaw => {
            f.seek(SeekFrom::Start(0))?;
            let tm = tiff::read_tiff_meta(&mut f, 0, fallback_tz_offset_sec)?;
            Ok(PhotoMeta {
                path: path.to_path_buf(),
                kind,
                capture_utc_ms: tm.capture_utc_ms,
                raw_datetime: tm.raw_datetime,
                offset_str: tm.offset_str,
                subsec: tm.subsec,
                has_gps: tm.has_gps,
            })
        }
        FileKind::Jpeg => {
            f.seek(SeekFrom::Start(0))?;
            jpeg::read_jpeg_meta_file(path, &mut f, fallback_tz_offset_sec)
        }
        FileKind::Other => Ok(PhotoMeta {
            path: path.to_path_buf(),
            kind,
            capture_utc_ms: None,
            raw_datetime: None,
            offset_str: None,
            subsec: None,
            has_gps: false,
        }),
    }
}

/// Parse a timezone offset (`+08:00`, `-0530`, `+08`, `Z`, `UTC`) into `chrono::FixedOffset`.
pub fn parse_fixed_offset(raw: &str) -> std::result::Result<FixedOffset, String> {
    let t = raw.trim();
    if t.eq_ignore_ascii_case("z") || t.eq_ignore_ascii_case("utc") {
        return Ok(FixedOffset::east_opt(0).unwrap());
    }
    if let Ok(off) = FixedOffset::from_str(t) {
        return Ok(off);
    }
    if t.len() == 5 && (t.starts_with('+') || t.starts_with('-')) {
        let with_colon = format!("{}:{}", &t[..3], &t[3..]);
        if let Ok(off) = FixedOffset::from_str(&with_colon) {
            return Ok(off);
        }
    }
    if (t.starts_with('+') || t.starts_with('-')) && (t.len() == 2 || t.len() == 3) {
        if let Ok(hours) = t.parse::<i32>() {
            if (-23..=23).contains(&hours) {
                return FixedOffset::east_opt(hours * 3600)
                    .ok_or_else(|| format!("Timezone offset out of range: \"{t}\""));
            }
        }
    }
    Err(format!(
        "Invalid timezone offset \"{t}\". Expected e.g. +08:00, -05:00, +0900, or Z."
    ))
}

/// Parse an EXIF timezone offset such as `+08:00`, `-0530`, `+08` or `Z` into seconds.
pub fn parse_offset_seconds(offset: &str) -> Option<i32> {
    parse_fixed_offset(offset).ok().map(|o| o.local_minus_utc())
}

/// Parse fractional-second digits (e.g. `"243"`, `"07"`) into milliseconds.
fn parse_subsec_ms(subsec: Option<&str>) -> Option<i64> {
    let s = subsec?.trim();
    let digits: Vec<u8> = s
        .bytes()
        .take_while(|b| b.is_ascii_digit())
        .take(3)
        .collect();
    if digits.is_empty() {
        return None;
    }
    let mut ms = 0i64;
    for i in 0..3 {
        let d = digits.get(i).map(|b| (b - b'0') as i64).unwrap_or(0);
        ms = ms * 10 + d;
    }
    Some(ms)
}

/// Split a trailing timezone designator (`Z` or `+HH:MM`) off a datetime string.
fn split_trailing_offset(raw: &str) -> (&str, Option<&str>) {
    let bytes = raw.as_bytes();
    let len = bytes.len();
    if len > 1 && (bytes[len - 1] == b'Z' || bytes[len - 1] == b'z') {
        return (&raw[..len - 1], Some(&raw[len - 1..]));
    }
    if len >= 6 {
        let tail = &bytes[len - 6..];
        if (tail[0] == b'+' || tail[0] == b'-')
            && tail[1].is_ascii_digit()
            && tail[2].is_ascii_digit()
            && tail[3] == b':'
            && tail[4].is_ascii_digit()
            && tail[5].is_ascii_digit()
        {
            return (&raw[..len - 6], Some(&raw[len - 6..]));
        }
    }
    (raw, None)
}

/// Parse an EXIF datetime string (with optional offset / subseconds) into UTC milliseconds.
pub fn parse_exif_datetime_ms(
    dt_str: &str,
    offset_str: Option<&str>,
    subsec: Option<&str>,
    fallback_tz_offset_sec: i32,
) -> Option<i64> {
    let raw = dt_str.trim().trim_matches('\0').trim();
    if raw.is_empty() {
        return None;
    }
    let (body, trailing_offset) = split_trailing_offset(raw);
    let ndt = [
        "%Y:%m:%d %H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y:%m:%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y:%m:%d %H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
    ]
    .iter()
    .find_map(|fmt| NaiveDateTime::parse_from_str(body, fmt).ok())?;

    let offset_sec = offset_str
        .and_then(parse_offset_seconds)
        .or_else(|| trailing_offset.and_then(parse_offset_seconds))
        .unwrap_or(fallback_tz_offset_sec);

    let frac_ms =
        parse_subsec_ms(subsec).unwrap_or_else(|| ndt.and_utc().timestamp_subsec_millis() as i64);
    let local_secs = ndt.and_utc().timestamp();
    let utc_secs = local_secs.checked_sub(offset_sec as i64)?;
    utc_secs.checked_mul(1000)?.checked_add(frac_ms)
}

/// Return a descriptive error for malformed files.
pub(crate) fn malformed(msg: impl Into<String>) -> CliError {
    CliError::Message(msg.into())
}

/// Test-only temporary directory rooted under the workspace `target/` directory.
///
/// Some sandboxed Windows test runners deny directory creation under `%TEMP%`; writing
/// under `target/` keeps unit tests hermetic and writable.
#[cfg(test)]
pub(crate) struct TestTempDir {
    path: PathBuf,
}

#[cfg(test)]
impl TestTempDir {
    pub(crate) fn new(tag: &str) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let base = std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join("target")
            .join("traceveil-test-tmp");
        let _ = std::fs::create_dir_all(&base);
        let path = base.join(format!("{}_{}_{}", tag, std::process::id(), n));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create test temp dir");
        Self { path }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(test)]
impl Drop for TestTempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    #[test]
    fn parses_exif_datetime_with_offset_and_subsec() {
        // 2025-06-15 12:30:45.243 +08:00 == 2025-06-15 04:30:45.243 UTC
        let ms =
            parse_exif_datetime_ms("2025:06:15 12:30:45", Some("+08:00"), Some("243"), 0).unwrap();
        let expected = chrono::DateTime::parse_from_rfc3339("2025-06-15T04:30:45.243Z")
            .unwrap()
            .timestamp_millis();
        assert_eq!(ms, expected);
    }

    #[test]
    fn parses_exif_datetime_with_fallback_offset_and_short_subsec() {
        let ms =
            parse_exif_datetime_ms("2025:06:15 12:30:45", None, Some("07"), -5 * 3600).unwrap();
        let expected = chrono::DateTime::parse_from_rfc3339("2025-06-15T17:30:45.070Z")
            .unwrap()
            .timestamp_millis();
        assert_eq!(ms, expected);
    }

    #[test]
    fn parses_trailing_offset_in_datetime_string() {
        let ms = parse_exif_datetime_ms("2025:06:15 12:30:45+08:00", None, None, 0).unwrap();
        assert_eq!(
            ms,
            chrono::DateTime::parse_from_rfc3339("2025-06-15T04:30:45Z")
                .unwrap()
                .timestamp_millis()
        );
    }

    #[test]
    fn rejects_invalid_datetime_and_offsets() {
        assert!(parse_exif_datetime_ms("not a date", None, None, 0).is_none());
        assert!(parse_exif_datetime_ms("2025:13:40 12:30:45", None, None, 0).is_none());
        assert_eq!(parse_offset_seconds("+08:00"), Some(8 * 3600));
        assert_eq!(parse_offset_seconds("-0530"), Some(-(5 * 3600 + 30 * 60)));
        assert_eq!(parse_offset_seconds("Z"), Some(0));
        assert_eq!(parse_offset_seconds("+25:00"), None);
        assert_eq!(parse_offset_seconds("bogus"), None);
    }

    #[test]
    fn candidate_extension_filter() {
        assert!(is_candidate_photo_ext(Path::new("a.ARW")));
        assert!(is_candidate_photo_ext(Path::new("a.jpg")));
        assert!(is_candidate_photo_ext(Path::new("a.jpeg")));
        assert!(is_candidate_photo_ext(Path::new("a.CR3")));
        assert!(is_candidate_photo_ext(Path::new("a.heic")));
        assert!(is_candidate_photo_ext(Path::new("a.tiff")));
        assert!(!is_candidate_photo_ext(Path::new("a.xmp")));
        assert!(!is_candidate_photo_ext(Path::new("a.thm")));
        assert!(!is_candidate_photo_ext(Path::new("a.mov")));
        assert!(!is_candidate_photo_ext(Path::new("a.json")));
        assert!(!is_candidate_photo_ext(Path::new("DS_Store")));
    }

    #[test]
    fn unix_epoch_conversion_sanity() {
        let _ = UNIX_EPOCH + Duration::from_secs(0);
        let ms = parse_exif_datetime_ms("1970:01:01 00:00:00", None, None, 0).unwrap();
        assert_eq!(ms, 0);
    }
}
