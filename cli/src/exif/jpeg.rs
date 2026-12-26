//! Fast JPEG segment scanner and atomic APP1 Exif patcher.

use std::fs::{self, File, FileTimes, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::error::{CliError, Result};
use crate::exif::{malformed, tiff, FileKind, GpsWriteData, PhotoMeta};

/// Minimal little-endian classic TIFF with an empty IFD0 at offset 8.
const MINIMAL_TIFF: &[u8] = &[
    0x49, 0x49, 0x2A, 0x00, // II, magic 42
    0x08, 0x00, 0x00, 0x00, // IFD0 offset = 8
    0x00, 0x00, // 0 entries
    0x00, 0x00, 0x00, 0x00, // next IFD = 0
];

const EXIF_HEADER: &[u8; 6] = b"Exif\0\0";
const MAX_APP1_PAYLOAD: usize = 65533;

fn read_exact_at(file: &mut File, offset: u64, buf: &mut [u8]) -> Result<()> {
    file.seek(SeekFrom::Start(offset))?;
    file.read_exact(buf).map_err(|e| {
        malformed(format!(
            "Invalid JPEG: truncated data at offset {offset}: {e}"
        ))
    })?;
    Ok(())
}

fn read_u8_at(file: &mut File, offset: u64) -> Result<u8> {
    let mut b = [0u8; 1];
    read_exact_at(file, offset, &mut b)?;
    Ok(b[0])
}

/// Stream-scan JPEG segments until the first `APP1` whose payload starts with `Exif\0\0`.
pub fn read_jpeg_meta(path: &Path, fallback_tz_offset_sec: i32) -> Result<PhotoMeta> {
    let mut file = File::open(path)?;
    read_jpeg_meta_file(path, &mut file, fallback_tz_offset_sec)
}

pub(crate) fn read_jpeg_meta_file(
    path: &Path,
    file: &mut File,
    fallback_tz_offset_sec: i32,
) -> Result<PhotoMeta> {
    let empty = || PhotoMeta {
        path: path.to_path_buf(),
        kind: FileKind::Jpeg,
        capture_utc_ms: None,
        raw_datetime: None,
        offset_str: None,
        subsec: None,
        has_gps: false,
    };

    let file_len = file.metadata()?.len();
    if file_len < 4 {
        return Ok(empty());
    }
    let mut soi = [0u8; 2];
    read_exact_at(file, 0, &mut soi)?;
    if soi != [0xFF, 0xD8] {
        return Err(malformed("Invalid JPEG: missing SOI marker"));
    }

    let mut pos: u64 = 2;
    while pos < file_len {
        if read_u8_at(file, pos)? != 0xFF {
            break;
        }
        pos += 1;
        let mut marker = read_u8_at(file, pos)?;
        while marker == 0xFF {
            pos += 1;
            if pos >= file_len {
                return Ok(empty());
            }
            marker = read_u8_at(file, pos)?;
        }
        pos += 1; // consume marker code
        if marker == 0xD9 || marker == 0xDA {
            break; // EOI or SOS: no metadata after entropy-coded data
        }
        if marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            continue; // standalone markers without length
        }
        if pos + 2 > file_len {
            break;
        }
        let mut len_b = [0u8; 2];
        read_exact_at(file, pos, &mut len_b)?;
        let seg_len = u16::from_be_bytes(len_b) as u64;
        if seg_len < 2 {
            break;
        }
        let payload_start = pos + 2;
        let payload_end = pos + seg_len;
        if payload_end > file_len {
            break;
        }
        if marker == 0xE1 && payload_end - payload_start >= 6 {
            let mut prefix = [0u8; 6];
            read_exact_at(file, payload_start, &mut prefix)?;
            if &prefix == EXIF_HEADER {
                let tiff_len = (payload_end - payload_start - 6) as usize;
                let mut tiff_buf = vec![0u8; tiff_len];
                read_exact_at(file, payload_start + 6, &mut tiff_buf)?;
                let mut cursor = std::io::Cursor::new(tiff_buf.as_slice());
                let tm = tiff::read_tiff_meta(&mut cursor, 0, fallback_tz_offset_sec)?;
                return Ok(PhotoMeta {
                    path: path.to_path_buf(),
                    kind: FileKind::Jpeg,
                    capture_utc_ms: tm.capture_utc_ms,
                    raw_datetime: tm.raw_datetime,
                    offset_str: tm.offset_str,
                    subsec: tm.subsec,
                    has_gps: tm.has_gps,
                });
            }
        }
        pos = payload_end;
    }
    Ok(empty())
}

/// Locate the first `APP1 Exif\0\0` segment. Returns `(marker_start, payload_start, payload_end)`.
fn find_exif_app1(bytes: &[u8]) -> Option<(usize, usize, usize)> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut pos = 2usize;
    while pos + 1 < bytes.len() {
        if bytes[pos] != 0xFF {
            return None;
        }
        let marker_start = pos;
        while pos < bytes.len() && bytes[pos] == 0xFF {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        let marker = bytes[pos];
        pos += 1;
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        if marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            continue;
        }
        if pos + 2 > bytes.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as usize;
        if seg_len < 2 {
            break;
        }
        let payload_start = pos + 2;
        let payload_end = pos + seg_len;
        if payload_end > bytes.len() {
            break;
        }
        if marker == 0xE1
            && payload_end - payload_start >= 6
            && &bytes[payload_start..payload_start + 6] == EXIF_HEADER
        {
            return Some((marker_start, payload_start, payload_end));
        }
        pos = payload_end;
    }
    None
}

fn app1_segment(tiff_bytes: &[u8]) -> Result<Vec<u8>> {
    let payload_len = EXIF_HEADER.len() + tiff_bytes.len();
    if payload_len > MAX_APP1_PAYLOAD {
        return Err(malformed("JPEG APP1 payload overflow"));
    }
    let seg_len = (payload_len + 2) as u16;
    let mut seg = Vec::with_capacity(2 + payload_len);
    seg.push(0xFF);
    seg.push(0xE1);
    seg.extend_from_slice(&seg_len.to_be_bytes());
    seg.extend_from_slice(EXIF_HEADER);
    seg.extend_from_slice(tiff_bytes);
    Ok(seg)
}

/// Patch (or synthesize) the `APP1 Exif\0\0` segment of a JPEG atomically.
///
/// Returns `Ok(false)` when the resulting APP1 payload would exceed 65533 bytes,
/// signalling the caller to fall back to ExifTool.
pub fn patch_jpeg_file(path: &Path, gps: &GpsWriteData, preserve_mtime: bool) -> Result<bool> {
    let times = if preserve_mtime {
        let md = fs::metadata(path)?;
        let mut ft = FileTimes::new();
        if let Ok(a) = md.accessed() {
            ft = ft.set_accessed(a);
        }
        if let Ok(m) = md.modified() {
            ft = ft.set_modified(m);
        }
        Some(ft)
    } else {
        None
    };

    let bytes = fs::read(path)?;
    if bytes.len() < 2 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return Err(malformed("Invalid JPEG: missing SOI marker"));
    }

    let output: Vec<u8> = if let Some((marker_start, payload_start, payload_end)) =
        find_exif_app1(&bytes)
    {
        let tiff_slice = &bytes[payload_start + EXIF_HEADER.len()..payload_end];
        let new_tiff = tiff::patch_tiff_bytes(tiff_slice, gps)?;
        let payload_len = EXIF_HEADER.len() + new_tiff.len();
        if payload_len > MAX_APP1_PAYLOAD {
            return Ok(false);
        }
        let seg = app1_segment(&new_tiff)?;
        let mut out = Vec::with_capacity(bytes.len() - (payload_end - marker_start) + seg.len());
        out.extend_from_slice(&bytes[..marker_start]);
        out.extend_from_slice(&seg);
        out.extend_from_slice(&bytes[payload_end..]);
        out
    } else {
        let new_tiff = tiff::patch_tiff_bytes(MINIMAL_TIFF, gps)?;
        if EXIF_HEADER.len() + new_tiff.len() > MAX_APP1_PAYLOAD {
            return Ok(false);
        }
        let seg = app1_segment(&new_tiff)?;
        let mut out = Vec::with_capacity(bytes.len() + seg.len());
        out.extend_from_slice(&bytes[..2]); // SOI
        out.extend_from_slice(&seg); // APP1 right after SOI
        out.extend_from_slice(&bytes[2..]);
        out
    };

    write_atomically(path, &output)?;

    if let Some(ft) = times {
        OpenOptions::new().write(true).open(path)?.set_times(ft)?;
    }
    Ok(true)
}

fn create_temp_sibling(path: &Path) -> Result<(PathBuf, File)> {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    let dir = parent.unwrap_or_else(|| Path::new("."));
    let pid = std::process::id();
    let mut last_err: Option<std::io::Error> = None;
    for _ in 0..32 {
        let name = format!(".traceveil_tmp_{}_{}", pid, rand::random::<u32>());
        let candidate = dir.join(name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(f) => return Ok((candidate, f)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                last_err = Some(e);
                continue;
            }
            Err(e) => return Err(CliError::Io(e)),
        }
    }
    Err(CliError::Message(format!(
        "Could not create temporary file next to {}: {}",
        path.display(),
        last_err
            .map(|e| e.to_string())
            .unwrap_or_else(|| "unknown error".to_string())
    )))
}

fn write_atomically(path: &Path, data: &[u8]) -> Result<()> {
    let (tmp_path, mut file) = create_temp_sibling(path)?;
    let write_res = file.write_all(data).and_then(|_| file.flush());
    drop(file);
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(CliError::Io(e));
    }
    if let Err(e) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(CliError::Io(e));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exif::tiff::{build_synthetic_tiff, test_read_gps_info};
    use crate::exif::{parse_exif_datetime_ms, probe_photo, TestTempDir};
    use chrono::{TimeZone, Utc};
    use std::fs;

    fn sample_gps() -> GpsWriteData {
        let utc_ms = Utc
            .with_ymd_and_hms(2025, 6, 15, 4, 30, 45)
            .unwrap()
            .timestamp_millis()
            + 250;
        GpsWriteData {
            lat: 31.2,
            lon: -121.5,
            alt: Some(12.34),
            utc_ms,
        }
    }

    fn append_segment(jpeg: &mut Vec<u8>, marker: u8, payload: &[u8]) {
        assert!(payload.len() + 2 <= u16::MAX as usize);
        jpeg.push(0xFF);
        jpeg.push(marker);
        jpeg.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
        jpeg.extend_from_slice(payload);
    }

    fn build_jpeg(with_exif: bool, big_endian: bool) -> Vec<u8> {
        let mut jpeg = Vec::new();
        jpeg.extend_from_slice(&[0xFF, 0xD8]); // SOI
                                               // APP0 JFIF
        let app0 = [b'J', b'F', b'I', b'F', 0, 1, 1, 0, 0, 1, 0, 1, 0, 0];
        append_segment(&mut jpeg, 0xE0, &app0);
        if with_exif {
            let tiff = build_synthetic_tiff(big_endian, false);
            let mut payload = EXIF_HEADER.to_vec();
            payload.extend_from_slice(&tiff);
            append_segment(&mut jpeg, 0xE1, &payload);
        }
        // SOS + fake entropy-coded bytes
        let sos = [0x01, 0x01, 0x00, 0x00, 0x3F, 0x00];
        append_segment(&mut jpeg, 0xDA, &sos);
        jpeg.extend_from_slice(&[0x12, 0x34, 0x56, 0x78]);
        jpeg.extend_from_slice(&[0xFF, 0xD9]); // EOI
        jpeg
    }

    fn build_overflow_jpeg() -> Vec<u8> {
        // Valid classic TIFF with one huge ASCII field (~65.5 KB) so patching overflows APP1.
        let payload_len: usize = 65470;
        let data_off: u32 = 26;
        let tiff_len = data_off as usize + payload_len;
        let mut tiff = Vec::with_capacity(tiff_len);
        tiff.extend_from_slice(b"II");
        tiff.extend_from_slice(&42u16.to_le_bytes());
        tiff.extend_from_slice(&8u32.to_le_bytes());
        // IFD0: 1 entry, tag 0x0132 ASCII count payload_len, offset data_off
        tiff.extend_from_slice(&1u16.to_le_bytes());
        tiff.extend_from_slice(&0x0132u16.to_le_bytes());
        tiff.extend_from_slice(&2u16.to_le_bytes());
        tiff.extend_from_slice(&(payload_len as u32).to_le_bytes());
        tiff.extend_from_slice(&data_off.to_le_bytes());
        tiff.extend_from_slice(&0u32.to_le_bytes()); // next IFD
        tiff.extend_from_slice(b"2025:06:15 12:30:45\0");
        while tiff.len() < tiff_len {
            tiff.push(b'A');
        }
        assert_eq!(tiff.len(), tiff_len);

        let mut jpeg = Vec::new();
        jpeg.extend_from_slice(&[0xFF, 0xD8]);
        let mut payload = EXIF_HEADER.to_vec();
        payload.extend_from_slice(&tiff);
        assert!(payload.len() <= MAX_APP1_PAYLOAD);
        append_segment(&mut jpeg, 0xE1, &payload);
        append_segment(&mut jpeg, 0xDA, &[0x01, 0x01, 0x00, 0x00, 0x3F, 0x00]);
        jpeg.extend_from_slice(&[0xAA, 0xBB, 0xFF, 0xD9]);
        jpeg
    }

    #[test]
    fn probe_reads_existing_app1_and_missing_exif() {
        let dir = TestTempDir::new("jpeg_probe");
        for big in [false, true] {
            let data = build_jpeg(true, big);
            let path = dir.path().join(format!("with_exif_{big}.jpg"));
            fs::write(&path, &data).unwrap();
            let meta = probe_photo(&path, 0).unwrap();
            assert_eq!(meta.kind, FileKind::Jpeg);
            let expected =
                parse_exif_datetime_ms("2025:06:15 12:30:45", Some("+08:00"), Some("243"), 0)
                    .unwrap();
            assert_eq!(meta.capture_utc_ms, Some(expected));
            assert!(!meta.has_gps);
        }

        let data = build_jpeg(false, false);
        let path = dir.path().join("no_exif.jpg");
        fs::write(&path, &data).unwrap();
        let meta = probe_photo(&path, 0).unwrap();
        assert_eq!(meta.kind, FileKind::Jpeg);
        assert!(meta.capture_utc_ms.is_none());
        assert!(!meta.has_gps);
    }

    #[test]
    fn patches_jpeg_with_existing_app1_le_and_be() {
        let dir = TestTempDir::new("jpeg_existing");
        let gps = sample_gps();
        for big in [false, true] {
            let original = build_jpeg(true, big);
            let path = dir.path().join(format!("existing_{big}.jpg"));
            fs::write(&path, &original).unwrap();
            let fixed = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
            OpenOptions::new()
                .write(true)
                .open(&path)
                .unwrap()
                .set_times(FileTimes::new().set_accessed(fixed).set_modified(fixed))
                .unwrap();
            let before_mtime = fs::metadata(&path).unwrap().modified().unwrap();

            let patched_native = patch_jpeg_file(&path, &gps, true).unwrap();
            assert!(patched_native);
            let out = fs::read(&path).unwrap();
            // SOI and EOI preserved.
            assert_eq!(&out[0..2], &[0xFF, 0xD8]);
            assert_eq!(&out[out.len() - 2..], &[0xFF, 0xD9]);
            // Original bytes before APP1 untouched (SOI + APP0).
            let orig_seg = find_exif_app1(&original).unwrap();
            assert_eq!(&out[..orig_seg.0], &original[..orig_seg.0]);

            // Re-read metadata.
            let meta = read_jpeg_meta(&path, 0).unwrap();
            let expected =
                parse_exif_datetime_ms("2025:06:15 12:30:45", Some("+08:00"), Some("243"), 0)
                    .unwrap();
            assert_eq!(meta.capture_utc_ms, Some(expected));
            assert!(meta.has_gps);

            // Verify GPS payload inside APP1.
            let patched = fs::read(&path).unwrap();
            let (_, ps, pe) = find_exif_app1(&patched).unwrap();
            let tiff_bytes = &patched[ps + 6..pe];
            let info = test_read_gps_info(tiff_bytes).unwrap();
            assert_eq!(info.lat_ref, "N");
            assert_eq!(info.lon_ref, "W");
            assert_eq!(info.lat_dms, vec![(31, 1), (12, 1), (0, 10_000)]);
            assert_eq!(info.alt_ref, Some(0));
            assert_eq!(info.alt_rat, Some((123, 10)));
            assert_eq!(info.date, "2025:06:15");
            assert_eq!(info.time_rat, vec![(4, 1), (30, 1), (45_250, 1000)]);

            // mtime preserved.
            assert_eq!(
                fs::metadata(&path).unwrap().modified().unwrap(),
                before_mtime
            );
        }
    }

    #[test]
    fn patches_jpeg_without_app1_creating_minimal_tiff() {
        let dir = TestTempDir::new("jpeg_noapp1");
        let gps = sample_gps();
        let original = build_jpeg(false, false);
        let path = dir.path().join("no_exif_patch.jpg");
        fs::write(&path, &original).unwrap();

        let patched_native = patch_jpeg_file(&path, &gps, false).unwrap();
        assert!(patched_native);
        let out = fs::read(&path).unwrap();
        assert_eq!(&out[0..2], &[0xFF, 0xD8]);
        assert_eq!(&out[out.len() - 2..], &[0xFF, 0xD9]);
        // Tail after the newly inserted APP1 equals original bytes after SOI.
        let (mstart, ps, pe) = find_exif_app1(&out).unwrap();
        assert_eq!(mstart, 2);
        assert_eq!(&out[pe..], &original[2..]);

        let meta = read_jpeg_meta(&path, 0).unwrap();
        assert!(meta.has_gps);
        assert!(meta.capture_utc_ms.is_none());

        let tiff_bytes = &out[ps + 6..pe];
        let info = test_read_gps_info(tiff_bytes).unwrap();
        assert_eq!(info.lat_ref, "N");
        assert_eq!(info.lon_ref, "W");
        assert_eq!(info.lon_dms, vec![(121, 1), (30, 1), (0, 10_000)]);
        assert_eq!(info.alt_ref, Some(0));
        assert_eq!(info.time_rat, vec![(4, 1), (30, 1), (45_250, 1000)]);
    }

    #[test]
    fn returns_false_for_overflowing_app1_and_leaves_file_untouched() {
        let dir = TestTempDir::new("jpeg_overflow");
        let original = build_overflow_jpeg();
        let path = dir.path().join("overflow.jpg");
        fs::write(&path, &original).unwrap();

        let result = patch_jpeg_file(&path, &sample_gps(), false).unwrap();
        assert!(!result);
        assert_eq!(fs::read(&path).unwrap(), original);

        // No temporary sibling files left behind.
        let leftovers: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".traceveil_tmp_")
            })
            .collect();
        assert!(leftovers.is_empty());
    }
}
