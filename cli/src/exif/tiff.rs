//! Classic TIFF (II/MM, magic 42) reader and append-only IFD0 relocation writer.

use std::fs::{FileTimes, OpenOptions};
use std::io::{BufWriter, Cursor, Read, Seek, SeekFrom, Write};
use std::path::Path;

use chrono::{DateTime, Datelike, Timelike, Utc};

use crate::error::{CliError, Result};
use crate::exif::{malformed, parse_exif_datetime_ms, GpsWriteData};

#[derive(Debug, Clone, Default)]
pub struct TiffMeta {
    pub capture_utc_ms: Option<i64>,
    pub raw_datetime: Option<String>,
    pub offset_str: Option<String>,
    pub subsec: Option<String>,
    pub has_gps: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Endian {
    Little,
    Big,
}

impl Endian {
    #[inline]
    fn u16(self, b: [u8; 2]) -> u16 {
        match self {
            Endian::Little => u16::from_le_bytes(b),
            Endian::Big => u16::from_be_bytes(b),
        }
    }

    #[inline]
    fn u32(self, b: [u8; 4]) -> u32 {
        match self {
            Endian::Little => u32::from_le_bytes(b),
            Endian::Big => u32::from_be_bytes(b),
        }
    }

    #[inline]
    fn pack_u16(self, v: u16) -> [u8; 2] {
        match self {
            Endian::Little => v.to_le_bytes(),
            Endian::Big => v.to_be_bytes(),
        }
    }

    #[inline]
    fn pack_u32(self, v: u32) -> [u8; 4] {
        match self {
            Endian::Little => v.to_le_bytes(),
            Endian::Big => v.to_be_bytes(),
        }
    }

    #[inline]
    fn is_big(self) -> bool {
        matches!(self, Endian::Big)
    }

    fn put_u16(self, out: &mut Vec<u8>, v: u16) {
        out.extend_from_slice(&self.pack_u16(v));
    }

    fn put_u32(self, out: &mut Vec<u8>, v: u32) {
        out.extend_from_slice(&self.pack_u32(v));
    }
}

#[derive(Debug, Clone, Copy)]
struct TiffEntry {
    tag: u16,
    typ: u16,
    count: u32,
    value_field: [u8; 4],
}

fn tiff_err(msg: impl Into<String>) -> CliError {
    malformed(format!("Invalid TIFF: {}", msg.into()))
}

fn type_size(typ: u16) -> Option<u64> {
    match typ {
        1 | 2 | 6 | 7 => Some(1),   // BYTE, ASCII, SBYTE, UNDEFINED
        3 | 8 => Some(2),           // SHORT, SSHORT
        4 | 9 | 11 | 13 => Some(4), // LONG, SLONG, FLOAT, IFD
        5 | 10 | 12 => Some(8),     // RATIONAL, SRATIONAL, DOUBLE
        _ => None,
    }
}

fn read_exact_at<R: Read + Seek>(r: &mut R, abs: u64, buf: &mut [u8]) -> Result<()> {
    r.seek(SeekFrom::Start(abs))?;
    r.read_exact(buf)
        .map_err(|e| tiff_err(format!("truncated data at offset {abs}: {e}")))?;
    Ok(())
}

fn stream_len<R: Read + Seek>(r: &mut R) -> Result<u64> {
    let pos = r.stream_position()?;
    let len = r.seek(SeekFrom::End(0))?;
    r.seek(SeekFrom::Start(pos))?;
    Ok(len)
}

fn parse_header<R: Read + Seek>(
    r: &mut R,
    base_offset: u64,
    file_len: u64,
) -> Result<(Endian, u32)> {
    if base_offset.checked_add(8).is_none_or(|e| e > file_len) {
        return Err(tiff_err("header out of bounds"));
    }
    let mut h = [0u8; 8];
    read_exact_at(r, base_offset, &mut h)?;
    let endian = match &h[0..2] {
        b"II" => Endian::Little,
        b"MM" => Endian::Big,
        _ => return Err(tiff_err("bad byte-order mark")),
    };
    let magic = endian.u16([h[2], h[3]]);
    if magic != 42 {
        return Err(tiff_err(format!("bad magic {magic}")));
    }
    let ifd0 = endian.u32([h[4], h[5], h[6], h[7]]);
    Ok((endian, ifd0))
}

fn read_ifd<R: Read + Seek>(
    r: &mut R,
    base_offset: u64,
    file_len: u64,
    endian: Endian,
    ifd_off: u32,
) -> Result<(Vec<TiffEntry>, u32)> {
    let ifd_abs = base_offset
        .checked_add(ifd_off as u64)
        .ok_or_else(|| tiff_err("IFD offset overflow"))?;
    if ifd_abs.checked_add(2).is_none_or(|e| e > file_len) {
        return Err(tiff_err("IFD out of bounds"));
    }
    let mut cnt_b = [0u8; 2];
    read_exact_at(r, ifd_abs, &mut cnt_b)?;
    let count = endian.u16(cnt_b) as usize;
    if count > 4096 {
        return Err(tiff_err("too many IFD entries"));
    }
    let table_len = (count as u64)
        .checked_mul(12)
        .and_then(|v| v.checked_add(4))
        .ok_or_else(|| tiff_err("IFD table size overflow"))?;
    let table_end = ifd_abs
        .checked_add(2)
        .and_then(|v| v.checked_add(table_len))
        .ok_or_else(|| tiff_err("IFD bounds overflow"))?;
    if table_end > file_len {
        return Err(tiff_err("IFD exceeds file size"));
    }
    let mut buf = vec![0u8; count * 12 + 4];
    read_exact_at(r, ifd_abs + 2, &mut buf)?;
    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        let e = &buf[i * 12..i * 12 + 12];
        entries.push(TiffEntry {
            tag: endian.u16([e[0], e[1]]),
            typ: endian.u16([e[2], e[3]]),
            count: endian.u32([e[4], e[5], e[6], e[7]]),
            value_field: [e[8], e[9], e[10], e[11]],
        });
    }
    let next_base = count * 12;
    let next_off = endian.u32([
        buf[next_base],
        buf[next_base + 1],
        buf[next_base + 2],
        buf[next_base + 3],
    ]);
    Ok((entries, next_off))
}

fn entry_raw_bytes<R: Read + Seek>(
    r: &mut R,
    base_offset: u64,
    file_len: u64,
    endian: Endian,
    entry: &TiffEntry,
) -> Result<Vec<u8>> {
    let size = type_size(entry.typ)
        .ok_or_else(|| tiff_err(format!("unknown IFD field type {}", entry.typ)))?;
    let total = (entry.count as u64)
        .checked_mul(size)
        .ok_or_else(|| tiff_err("IFD value size overflow"))?;
    if total > 1_048_576 {
        return Err(tiff_err("IFD value too large"));
    }
    let total_usize = total as usize;
    if total_usize <= 4 {
        return Ok(entry.value_field[..total_usize].to_vec());
    }
    let off = endian.u32(entry.value_field) as u64;
    let abs = base_offset
        .checked_add(off)
        .ok_or_else(|| tiff_err("IFD value offset overflow"))?;
    if abs.checked_add(total).is_none_or(|e| e > file_len) {
        return Err(tiff_err("IFD value out of bounds"));
    }
    let mut buf = vec![0u8; total_usize];
    read_exact_at(r, abs, &mut buf)?;
    Ok(buf)
}

fn entry_string<R: Read + Seek>(
    r: &mut R,
    base_offset: u64,
    file_len: u64,
    endian: Endian,
    entry: &TiffEntry,
) -> Result<Option<String>> {
    // Date/time and offset tags are ASCII (occasionally UNDEFINED/BYTE in the wild).
    if !matches!(entry.typ, 1 | 2 | 7) {
        return Ok(None);
    }
    let bytes = entry_raw_bytes(r, base_offset, file_len, endian, entry)?;
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let s = String::from_utf8_lossy(&bytes[..end]).trim().to_string();
    if s.is_empty() {
        Ok(None)
    } else {
        Ok(Some(s))
    }
}

fn entry_pointer(endian: Endian, entry: &TiffEntry) -> Option<u32> {
    match entry.typ {
        4 | 9 | 13 => Some(endian.u32(entry.value_field)),
        3 | 8 => Some(endian.u16([entry.value_field[0], entry.value_field[1]]) as u32),
        _ => None,
    }
}

/// Read capture time, timezone offset and GPS-presence metadata from a TIFF stream.
///
/// `base_offset` is the absolute position of the TIFF header (0 for standalone files,
/// or the offset of the embedded TIFF payload elsewhere).
pub fn read_tiff_meta<R: Read + Seek>(
    r: &mut R,
    base_offset: u64,
    fallback_tz_offset_sec: i32,
) -> Result<TiffMeta> {
    let file_len = stream_len(r)?;
    let (endian, ifd0_off) = parse_header(r, base_offset, file_len)?;
    if ifd0_off == 0 {
        return Ok(TiffMeta::default());
    }
    let (ifd0_entries, _next_ifd) = read_ifd(r, base_offset, file_len, endian, ifd0_off)?;

    let mut exif_entries: Vec<TiffEntry> = Vec::new();
    let mut gps_off: Option<u32> = None;
    for e in &ifd0_entries {
        if e.tag == 0x8769 {
            if let Some(off) = entry_pointer(endian, e) {
                if off != 0 {
                    if let Ok((entries, _)) = read_ifd(r, base_offset, file_len, endian, off) {
                        exif_entries = entries;
                    }
                }
            }
        } else if e.tag == 0x8825 {
            gps_off = entry_pointer(endian, e);
        }
    }

    let layers: [&[TiffEntry]; 2] = [&exif_entries, &ifd0_entries];
    let find_entry = |tags: &[u16]| -> Option<TiffEntry> {
        for &tag in tags {
            for layer in layers.iter() {
                if let Some(e) = layer.iter().find(|e| e.tag == tag) {
                    return Some(*e);
                }
            }
        }
        None
    };

    let dt_entry = find_entry(&[0x9003, 0x9004, 0x0132]);
    let offset_entry = find_entry(&[0x9011, 0x9012, 0x9010]);
    let subsec_entry = find_entry(&[0x9291, 0x9292, 0x9290]);

    let raw_datetime = match dt_entry {
        Some(e) => entry_string(r, base_offset, file_len, endian, &e)?,
        None => None,
    };
    let offset_str = match offset_entry {
        Some(e) => entry_string(r, base_offset, file_len, endian, &e)?,
        None => None,
    };
    let subsec = match subsec_entry {
        Some(e) => entry_string(r, base_offset, file_len, endian, &e)?,
        None => None,
    };

    let capture_utc_ms = raw_datetime.as_deref().and_then(|dt| {
        parse_exif_datetime_ms(
            dt,
            offset_str.as_deref(),
            subsec.as_deref(),
            fallback_tz_offset_sec,
        )
    });

    let mut has_gps = false;
    if let Some(goff) = gps_off {
        if goff != 0 {
            if let Ok((gps_entries, _)) = read_ifd(r, base_offset, file_len, endian, goff) {
                has_gps = gps_entries.iter().any(|e| e.tag == 0x0002 && e.count == 3);
            }
        }
    }

    Ok(TiffMeta {
        capture_utc_ms,
        raw_datetime,
        offset_str,
        subsec,
        has_gps,
    })
}

fn encode_rational(endian: Endian, num: u32, den: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity(8);
    endian.put_u32(&mut v, num);
    endian.put_u32(&mut v, den);
    v
}

fn dms_rationals(endian: Endian, value: f64) -> Vec<u8> {
    let abs = value.abs();
    let mut deg = abs.floor() as u32;
    let min_total = ((abs - deg as f64) * 60.0).max(0.0);
    let mut min = min_total.floor() as u32;
    let mut sec_10000 = ((min_total - min as f64) * 60.0 * 10000.0).round() as u32;
    if sec_10000 >= 600_000 {
        sec_10000 -= 600_000;
        min += 1;
        if min >= 60 {
            min -= 60;
            deg += 1;
        }
    }
    let mut v = Vec::with_capacity(24);
    v.extend_from_slice(&encode_rational(endian, deg, 1));
    v.extend_from_slice(&encode_rational(endian, min, 1));
    v.extend_from_slice(&encode_rational(endian, sec_10000, 10_000));
    v
}

fn utc_date_time_strings(utc_ms: i64) -> (String, u32, u32, u32, u32, u32) {
    let dt = DateTime::<Utc>::from_timestamp_millis(utc_ms)
        .unwrap_or_else(|| DateTime::<Utc>::from_timestamp(0, 0).expect("epoch is valid"));
    let date = format!("{:04}:{:02}:{:02}", dt.year(), dt.month(), dt.day());
    (
        date,
        dt.hour(),
        dt.minute(),
        dt.second(),
        dt.timestamp_subsec_millis(),
        dt.year() as u32,
    )
}

/// Build a complete GPS IFD (entries + out-of-line data + trailing next-IFD=0) for an IFD
/// that will be placed at `base_offset` inside the TIFF stream.
pub fn build_gps_ifd(big_endian: bool, base_offset: u32, gps: &GpsWriteData) -> Vec<u8> {
    let endian = if big_endian {
        Endian::Big
    } else {
        Endian::Little
    };

    // (tag, type, count, full value bytes)
    let mut entries: Vec<(u16, u16, u32, Vec<u8>)> = Vec::new();

    // 0x0000 GPSVersionID BYTE[4] = 2.3.0.0
    entries.push((0x0000, 1, 4, vec![2, 3, 0, 0]));

    // 0x0001 GPSLatitudeRef
    let lat_ref: &[u8] = if gps.lat < 0.0 { b"S\0" } else { b"N\0" };
    entries.push((0x0001, 2, 2, lat_ref.to_vec()));

    // 0x0002 GPSLatitude RATIONAL[3]
    entries.push((0x0002, 5, 3, dms_rationals(endian, gps.lat)));

    // 0x0003 GPSLongitudeRef
    let lon_ref: &[u8] = if gps.lon < 0.0 { b"W\0" } else { b"E\0" };
    entries.push((0x0003, 2, 2, lon_ref.to_vec()));

    // 0x0004 GPSLongitude RATIONAL[3]
    entries.push((0x0004, 5, 3, dms_rationals(endian, gps.lon)));

    // 0x0005 / 0x0006 GPSAltitudeRef + GPSAltitude (optional)
    if let Some(alt) = gps.alt {
        let alt_ref = if alt < 0.0 { 1u8 } else { 0u8 };
        entries.push((0x0005, 1, 1, vec![alt_ref]));
        let abs_alt = alt.abs();
        let rounded = (abs_alt * 10.0).round();
        let num = if rounded.is_finite() && rounded >= 0.0 {
            rounded.min(u32::MAX as f64) as u32
        } else {
            0
        };
        entries.push((0x0006, 5, 1, encode_rational(endian, num, 10)));
    }

    // 0x0007 GPSTimeStamp RATIONAL[3]
    let (date_str, hour, minute, second, subsec_ms, _year) = utc_date_time_strings(gps.utc_ms);
    let mut time_bytes = Vec::with_capacity(24);
    time_bytes.extend_from_slice(&encode_rational(endian, hour, 1));
    time_bytes.extend_from_slice(&encode_rational(endian, minute, 1));
    if subsec_ms != 0 {
        time_bytes.extend_from_slice(&encode_rational(endian, second * 1000 + subsec_ms, 1000));
    } else {
        time_bytes.extend_from_slice(&encode_rational(endian, second, 1));
    }
    entries.push((0x0007, 5, 3, time_bytes));

    // 0x0012 GPSMapDatum ASCII[7] = "WGS-84\0"
    entries.push((0x0012, 2, 7, b"WGS-84\0".to_vec()));

    // 0x001D GPSDateStamp ASCII[11] = "YYYY:MM:DD\0"
    let date_bytes = format!("{date_str}\0").into_bytes();
    entries.push((0x001D, 2, 11, date_bytes));

    // Sanity: strictly ascending tags.
    debug_assert!(entries.windows(2).all(|w| w[0].0 < w[1].0));

    let table_size = 2 + entries.len() * 12 + 4;
    let mut out = Vec::with_capacity(table_size + 64);
    endian.put_u16(&mut out, entries.len() as u16);

    let mut data_area: Vec<u8> = Vec::new();
    for (tag, typ, count, bytes) in entries {
        let mut value_field = [0u8; 4];
        if bytes.len() <= 4 {
            value_field[..bytes.len()].copy_from_slice(&bytes);
        } else {
            let rel_off = table_size + data_area.len();
            let abs_off = base_offset as u64 + rel_off as u64;
            let abs_u32 = u32::try_from(abs_off).unwrap_or(u32::MAX);
            value_field = endian.pack_u32(abs_u32);
            data_area.extend_from_slice(&bytes);
            if data_area.len() % 2 != 0 {
                data_area.push(0);
            }
        }
        endian.put_u16(&mut out, tag);
        endian.put_u16(&mut out, typ);
        endian.put_u32(&mut out, count);
        out.extend_from_slice(&value_field);
    }
    // next IFD offset = 0
    endian.put_u32(&mut out, 0);
    out.extend_from_slice(&data_area);
    out
}

struct RelocationPlan {
    new_ifd0_off: u32,
    pad_to_eof: Vec<u8>,
    new_ifd0: Vec<u8>,
    gap: Vec<u8>,
    gps_ifd: Vec<u8>,
}

fn align_up(v: u64, align: u64) -> u64 {
    if align == 0 {
        return v;
    }
    let rem = v % align;
    if rem == 0 {
        v
    } else {
        v + (align - rem)
    }
}

fn plan_relocation<R: Read + Seek>(
    r: &mut R,
    original_len: u64,
    endian: Endian,
    ifd0_off: u32,
    gps: &GpsWriteData,
) -> Result<RelocationPlan> {
    if ifd0_off == 0 {
        return Err(tiff_err("IFD0 offset is zero"));
    }
    let ifd_abs = ifd0_off as u64;
    if ifd_abs.checked_add(2).is_none_or(|e| e > original_len) {
        return Err(tiff_err("IFD0 out of bounds"));
    }
    let mut cnt_b = [0u8; 2];
    read_exact_at(r, ifd_abs, &mut cnt_b)?;
    let count = endian.u16(cnt_b) as usize;
    if count > 4096 {
        return Err(tiff_err("too many IFD0 entries"));
    }
    let table_len = (count as u64)
        .checked_mul(12)
        .and_then(|v| v.checked_add(4))
        .ok_or_else(|| tiff_err("IFD0 table overflow"))?;
    if ifd_abs
        .checked_add(2)
        .and_then(|v| v.checked_add(table_len))
        .is_none_or(|e| e > original_len)
    {
        return Err(tiff_err("IFD0 exceeds file size"));
    }

    let mut table = vec![0u8; count * 12 + 4];
    read_exact_at(r, ifd_abs + 2, &mut table)?;
    let mut raw_entries: Vec<[u8; 12]> = Vec::with_capacity(count + 1);
    for i in 0..count {
        let mut raw = [0u8; 12];
        raw.copy_from_slice(&table[i * 12..i * 12 + 12]);
        let tag = endian.u16([raw[0], raw[1]]);
        if tag != 0x8825 {
            raw_entries.push(raw);
        }
    }
    let next_base = count * 12;
    let next_ifd = endian.u32([
        table[next_base],
        table[next_base + 1],
        table[next_base + 2],
        table[next_base + 3],
    ]);

    let aligned_eof = align_up(original_len, 4);
    let pad_len = aligned_eof - original_len;
    let new_ifd0_off_u64 = aligned_eof;
    let new_ifd0_size = 2u64 + (raw_entries.len() as u64 + 1) * 12 + 4;
    let gps_ifd_off_u64 = align_up(new_ifd0_off_u64 + new_ifd0_size, 4);
    let gap_len = gps_ifd_off_u64 - (new_ifd0_off_u64 + new_ifd0_size);

    if gps_ifd_off_u64 >= u32::MAX as u64 {
        return Err(tiff_err("file too large for 32-bit TIFF offsets"));
    }
    let new_ifd0_off = new_ifd0_off_u64 as u32;
    let gps_ifd_off = gps_ifd_off_u64 as u32;

    let gps_ifd = build_gps_ifd(endian.is_big(), gps_ifd_off, gps);

    // Insert/replace the GPSInfo pointer entry.
    let mut new_entry = [0u8; 12];
    new_entry[0..2].copy_from_slice(&endian.pack_u16(0x8825));
    new_entry[2..4].copy_from_slice(&endian.pack_u16(4)); // LONG
    new_entry[4..8].copy_from_slice(&endian.pack_u32(1));
    new_entry[8..12].copy_from_slice(&endian.pack_u32(gps_ifd_off));
    raw_entries.push(new_entry);
    raw_entries.sort_by_key(|raw| endian.u16([raw[0], raw[1]]));

    if raw_entries.len() > u16::MAX as usize {
        return Err(tiff_err("too many IFD0 entries"));
    }
    let mut new_ifd0 = Vec::with_capacity(new_ifd0_size as usize);
    endian.put_u16(&mut new_ifd0, raw_entries.len() as u16);
    for raw in &raw_entries {
        new_ifd0.extend_from_slice(raw);
    }
    endian.put_u32(&mut new_ifd0, next_ifd);

    let final_len = aligned_eof + new_ifd0.len() as u64 + gap_len + gps_ifd.len() as u64;
    if final_len >= u32::MAX as u64 {
        return Err(tiff_err("resulting TIFF exceeds 4 GiB limit"));
    }

    Ok(RelocationPlan {
        new_ifd0_off,
        pad_to_eof: vec![0u8; pad_len as usize],
        new_ifd0,
        gap: vec![0u8; gap_len as usize],
        gps_ifd,
    })
}

/// Append-only in-place patcher for a standalone TIFF / RAW file.
///
/// Original bytes before EOF are preserved except bytes 4..8 (the IFD0 pointer), which
/// are updated to point at the relocated IFD0 written after EOF.
pub fn patch_tiff_file_append_only(
    path: &Path,
    gps: &GpsWriteData,
    preserve_mtime: bool,
) -> Result<()> {
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    let metadata = file.metadata()?;
    let saved_times = if preserve_mtime {
        let mut ft = FileTimes::new();
        if let Ok(a) = metadata.accessed() {
            ft = ft.set_accessed(a);
        }
        if let Ok(m) = metadata.modified() {
            ft = ft.set_modified(m);
        }
        Some(ft)
    } else {
        None
    };
    let file_len = metadata.len();
    if file_len
        .checked_add(2048)
        .is_none_or(|v| v >= u32::MAX as u64)
    {
        return Err(tiff_err("file too large for classic TIFF 4 GiB limit"));
    }
    let (endian, ifd0_off) = parse_header(&mut file, 0, file_len)?;
    let plan = plan_relocation(&mut file, file_len, endian, ifd0_off, gps)?;

    file.seek(SeekFrom::Start(file_len))?;
    {
        let mut writer = BufWriter::new(&mut file);
        writer.write_all(&plan.pad_to_eof)?;
        writer.write_all(&plan.new_ifd0)?;
        writer.write_all(&plan.gap)?;
        writer.write_all(&plan.gps_ifd)?;
        writer.flush()?;
    }
    file.seek(SeekFrom::Start(4))?;
    file.write_all(&endian.pack_u32(plan.new_ifd0_off))?;
    file.flush()?;
    if let Some(ft) = saved_times {
        file.set_times(ft)?;
    }
    Ok(())
}

/// Append-only relocation of the TIFF payload inside an in-memory buffer.
///
/// Used by `jpeg.rs` to patch the TIFF body embedded in a JPEG `APP1` segment.
pub fn patch_tiff_bytes(tiff_bytes: &[u8], gps: &GpsWriteData) -> Result<Vec<u8>> {
    let len = tiff_bytes.len() as u64;
    if len.checked_add(2048).is_none_or(|v| v >= u32::MAX as u64) {
        return Err(tiff_err("TIFF buffer too large for classic 4 GiB limit"));
    }
    if len < 8 {
        return Err(tiff_err("buffer too small for TIFF header"));
    }
    let mut cursor = Cursor::new(tiff_bytes);
    let (endian, ifd0_off) = parse_header(&mut cursor, 0, len)?;
    let plan = plan_relocation(&mut cursor, len, endian, ifd0_off, gps)?;

    let extra = plan.pad_to_eof.len() + plan.new_ifd0.len() + plan.gap.len() + plan.gps_ifd.len();
    let mut out = Vec::with_capacity(tiff_bytes.len() + extra);
    out.extend_from_slice(tiff_bytes);
    out.extend_from_slice(&plan.pad_to_eof);
    out.extend_from_slice(&plan.new_ifd0);
    out.extend_from_slice(&plan.gap);
    out.extend_from_slice(&plan.gps_ifd);
    let off_bytes = endian.pack_u32(plan.new_ifd0_off);
    out[4..8].copy_from_slice(&off_bytes);
    Ok(out)
}

#[cfg(test)]
pub(crate) struct TestGpsInfo {
    pub big_endian: bool,
    pub lat_ref: String,
    pub lon_ref: String,
    pub lat_dms: Vec<(u32, u32)>,
    pub lon_dms: Vec<(u32, u32)>,
    pub alt_ref: Option<u8>,
    pub alt_rat: Option<(u32, u32)>,
    pub date: String,
    pub time_rat: Vec<(u32, u32)>,
    pub map_datum: String,
    pub tag_order: Vec<u16>,
    pub next_ifd: u32,
}

#[cfg(test)]
pub(crate) fn parse_rational_list(bytes: &[u8], big: bool) -> Vec<(u32, u32)> {
    let e = if big { Endian::Big } else { Endian::Little };
    let mut out = Vec::new();
    let mut i = 0;
    while i + 8 <= bytes.len() {
        let num = e.u32([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
        let den = e.u32([bytes[i + 4], bytes[i + 5], bytes[i + 6], bytes[i + 7]]);
        out.push((num, den));
        i += 8;
    }
    out
}

/// Test-only helper that reads the GPS IFD out of a standalone TIFF buffer.
#[cfg(test)]
pub(crate) fn test_read_gps_info(tiff: &[u8]) -> Option<TestGpsInfo> {
    fn get_bytes(
        cursor: &mut Cursor<&[u8]>,
        entries: &[TiffEntry],
        len: u64,
        endian: Endian,
        tag: u16,
    ) -> Option<Vec<u8>> {
        let e = entries.iter().find(|e| e.tag == tag).copied()?;
        entry_raw_bytes(cursor, 0, len, endian, &e).ok()
    }
    fn string_of(
        cursor: &mut Cursor<&[u8]>,
        entries: &[TiffEntry],
        len: u64,
        endian: Endian,
        tag: u16,
    ) -> Option<String> {
        let bytes = get_bytes(cursor, entries, len, endian, tag)?;
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        Some(String::from_utf8_lossy(&bytes[..end]).to_string())
    }
    fn rats_of(
        cursor: &mut Cursor<&[u8]>,
        entries: &[TiffEntry],
        len: u64,
        endian: Endian,
        tag: u16,
    ) -> Option<Vec<(u32, u32)>> {
        let bytes = get_bytes(cursor, entries, len, endian, tag)?;
        Some(parse_rational_list(&bytes, endian.is_big()))
    }

    let len = tiff.len() as u64;
    let mut cursor = Cursor::new(tiff);
    let (endian, ifd0_off) = parse_header(&mut cursor, 0, len).ok()?;
    let (ifd0_entries, _) = read_ifd(&mut cursor, 0, len, endian, ifd0_off).ok()?;
    let gps_off = ifd0_entries
        .iter()
        .find(|e| e.tag == 0x8825)
        .and_then(|e| entry_pointer(endian, e))?;
    let (gps_entries, next_ifd) = read_ifd(&mut cursor, 0, len, endian, gps_off).ok()?;
    let tag_order: Vec<u16> = gps_entries.iter().map(|e| e.tag).collect();

    let alt_ref = get_bytes(&mut cursor, &gps_entries, len, endian, 0x0005)
        .and_then(|bytes| bytes.first().copied());

    Some(TestGpsInfo {
        big_endian: endian.is_big(),
        lat_ref: string_of(&mut cursor, &gps_entries, len, endian, 0x0001)?,
        lon_ref: string_of(&mut cursor, &gps_entries, len, endian, 0x0003)?,
        lat_dms: rats_of(&mut cursor, &gps_entries, len, endian, 0x0002)?,
        lon_dms: rats_of(&mut cursor, &gps_entries, len, endian, 0x0004)?,
        alt_ref,
        alt_rat: rats_of(&mut cursor, &gps_entries, len, endian, 0x0006)
            .and_then(|v| v.first().copied()),
        date: string_of(&mut cursor, &gps_entries, len, endian, 0x001D)?,
        time_rat: rats_of(&mut cursor, &gps_entries, len, endian, 0x0007)?,
        map_datum: string_of(&mut cursor, &gps_entries, len, endian, 0x0012)?,
        tag_order,
        next_ifd,
    })
}

#[cfg(test)]
pub(crate) struct TestEntry {
    pub tag: u16,
    pub typ: u16,
    pub count: u32,
    pub data: Vec<u8>,
}

#[cfg(test)]
fn test_ifd_block_size(entries: &[TestEntry]) -> u64 {
    let table = 2u64 + entries.len() as u64 * 12 + 4;
    let mut data = 0u64;
    for e in entries {
        if e.data.len() > 4 {
            data += e.data.len() as u64;
            if data % 2 != 0 {
                data += 1;
            }
        }
    }
    table + data
}

#[cfg(test)]
fn test_build_ifd(
    entries: &[TestEntry],
    next_ifd: u32,
    base_offset: u32,
    big_endian: bool,
) -> Vec<u8> {
    let e = if big_endian {
        Endian::Big
    } else {
        Endian::Little
    };
    let table_size = 2 + entries.len() * 12 + 4;
    let mut out = Vec::new();
    e.put_u16(&mut out, entries.len() as u16);
    let mut data_area = Vec::new();
    for entry in entries {
        let mut field = [0u8; 4];
        if entry.data.len() <= 4 {
            field[..entry.data.len()].copy_from_slice(&entry.data);
        } else {
            let off = base_offset as u64 + (table_size + data_area.len()) as u64;
            field = e.pack_u32(off as u32);
            data_area.extend_from_slice(&entry.data);
            if data_area.len() % 2 != 0 {
                data_area.push(0);
            }
        }
        e.put_u16(&mut out, entry.tag);
        e.put_u16(&mut out, entry.typ);
        e.put_u32(&mut out, entry.count);
        out.extend_from_slice(&field);
    }
    e.put_u32(&mut out, next_ifd);
    out.extend_from_slice(&data_area);
    out
}

/// Build a valid synthetic classic TIFF (LE or BE) with optional GPSInfo IFD and an IFD1.
#[cfg(test)]
pub(crate) fn build_synthetic_tiff(big_endian: bool, with_gps: bool) -> Vec<u8> {
    let e = if big_endian {
        Endian::Big
    } else {
        Endian::Little
    };
    let dt_str = "2025:06:15 12:30:45\0"; // 20 bytes
    let offset_str = "+08:00\0"; // 7 bytes
    let subsec = "243\0"; // 4 bytes inline

    let exif_entries = vec![
        TestEntry {
            tag: 0x9003,
            typ: 2,
            count: dt_str.len() as u32,
            data: dt_str.as_bytes().to_vec(),
        },
        TestEntry {
            tag: 0x9011,
            typ: 2,
            count: offset_str.len() as u32,
            data: offset_str.as_bytes().to_vec(),
        },
        TestEntry {
            tag: 0x9291,
            typ: 2,
            count: subsec.len() as u32,
            data: subsec.as_bytes().to_vec(),
        },
    ];

    let gps_entries = if with_gps {
        let mut lat = Vec::new();
        lat.extend_from_slice(&encode_rational(e, 1, 1));
        lat.extend_from_slice(&encode_rational(e, 2, 1));
        lat.extend_from_slice(&encode_rational(e, 3, 10_000));
        let mut lon = Vec::new();
        lon.extend_from_slice(&encode_rational(e, 4, 1));
        lon.extend_from_slice(&encode_rational(e, 5, 1));
        lon.extend_from_slice(&encode_rational(e, 6, 10_000));
        vec![
            TestEntry {
                tag: 0x0000,
                typ: 1,
                count: 4,
                data: vec![2, 3, 0, 0],
            },
            TestEntry {
                tag: 0x0001,
                typ: 2,
                count: 2,
                data: b"N\0".to_vec(),
            },
            TestEntry {
                tag: 0x0002,
                typ: 5,
                count: 3,
                data: lat,
            },
            TestEntry {
                tag: 0x0003,
                typ: 2,
                count: 2,
                data: b"E\0".to_vec(),
            },
            TestEntry {
                tag: 0x0004,
                typ: 5,
                count: 3,
                data: lon,
            },
        ]
    } else {
        Vec::new()
    };

    // IFD0 has: ImageLength (0x0101), DateTime (0x0132), ExifIFD (0x8769), optional GPSInfo.
    let dummy_entries = build_ifd0_entries(e, with_gps, dt_str.as_bytes().to_vec(), 0, 0, 0);
    let ifd0_size = test_ifd_block_size(&dummy_entries);
    let exif_off = 8u64 + ifd0_size;
    let exif_size = test_ifd_block_size(&exif_entries);
    let gps_off = exif_off + exif_size;
    let gps_size = if with_gps {
        test_ifd_block_size(&gps_entries)
    } else {
        0
    };
    let ifd1_off = gps_off + gps_size;
    let ifd1 = test_build_ifd(&[], 0, ifd1_off as u32, big_endian);

    let ifd0_entries = build_ifd0_entries(
        e,
        with_gps,
        dt_str.as_bytes().to_vec(),
        exif_off as u32,
        gps_off as u32,
        ifd1_off as u32,
    );
    let ifd0 = test_build_ifd(&ifd0_entries, ifd1_off as u32, 8, big_endian);
    let exif_ifd = test_build_ifd(&exif_entries, 0, exif_off as u32, big_endian);
    let gps_ifd = if with_gps {
        test_build_ifd(&gps_entries, 0, gps_off as u32, big_endian)
    } else {
        Vec::new()
    };

    let mut out = Vec::new();
    out.extend_from_slice(if big_endian { b"MM" } else { b"II" });
    out.extend_from_slice(&e.pack_u16(42));
    out.extend_from_slice(&e.pack_u32(8));
    out.extend_from_slice(&ifd0);
    out.extend_from_slice(&exif_ifd);
    out.extend_from_slice(&gps_ifd);
    out.extend_from_slice(&ifd1);
    out
}

#[cfg(test)]
fn build_ifd0_entries(
    e: Endian,
    with_gps: bool,
    dt_bytes: Vec<u8>,
    exif_off: u32,
    gps_off: u32,
    _ifd1_off: u32,
) -> Vec<TestEntry> {
    let mut entries = vec![
        TestEntry {
            tag: 0x0101,
            typ: 4,
            count: 1,
            data: e.pack_u32(480).to_vec(),
        },
        TestEntry {
            tag: 0x0132,
            typ: 2,
            count: dt_bytes.len() as u32,
            data: dt_bytes,
        },
        TestEntry {
            tag: 0x8769,
            typ: 4,
            count: 1,
            data: e.pack_u32(exif_off).to_vec(),
        },
    ];
    if with_gps {
        entries.push(TestEntry {
            tag: 0x8825,
            typ: 4,
            count: 1,
            data: e.pack_u32(gps_off).to_vec(),
        });
    }
    entries.sort_by_key(|e| e.tag);
    entries
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exif::TestTempDir;
    use chrono::TimeZone;
    use std::fs;

    fn sample_gps(utc_ms: i64) -> GpsWriteData {
        GpsWriteData {
            lat: 31.2, // exact DMS carry edge: 31 deg 12 min 0 sec
            lon: -121.5,
            alt: Some(-5.5),
            utc_ms,
        }
    }

    fn sample_utc_ms() -> i64 {
        Utc.with_ymd_and_hms(2025, 6, 15, 4, 30, 45)
            .unwrap()
            .timestamp_millis()
            + 250
    }

    fn expected_meta() -> i64 {
        Utc.with_ymd_and_hms(2025, 6, 15, 4, 30, 45)
            .unwrap()
            .timestamp_millis()
            + 243
    }

    #[test]
    fn reads_little_and_big_endian_synthetic_tiffs() {
        for big in [false, true] {
            let with_gps = build_synthetic_tiff(big, true);
            let mut c = Cursor::new(with_gps.as_slice());
            let meta = read_tiff_meta(&mut c, 0, 0).unwrap();
            assert_eq!(meta.raw_datetime.as_deref(), Some("2025:06:15 12:30:45"));
            assert_eq!(meta.offset_str.as_deref(), Some("+08:00"));
            assert_eq!(meta.subsec.as_deref(), Some("243"));
            assert_eq!(meta.capture_utc_ms, Some(expected_meta()));
            assert!(meta.has_gps);

            let without_gps = build_synthetic_tiff(big, false);
            let mut c2 = Cursor::new(without_gps.as_slice());
            let meta2 = read_tiff_meta(&mut c2, 0, 0).unwrap();
            assert_eq!(meta2.capture_utc_ms, Some(expected_meta()));
            assert!(!meta2.has_gps);
        }
    }

    #[test]
    fn reads_with_nonzero_base_offset() {
        let tiff = build_synthetic_tiff(false, false);
        let mut embedded = vec![0xAAu8; 37];
        embedded.extend_from_slice(&tiff);
        let mut c = Cursor::new(embedded.as_slice());
        let meta = read_tiff_meta(&mut c, 37, 0).unwrap();
        assert_eq!(meta.capture_utc_ms, Some(expected_meta()));
    }

    #[test]
    fn patch_tiff_file_append_only_le_and_be_preserves_original_bytes_and_mtime() {
        for big in [false, true] {
            for with_gps in [false, true] {
                let original = build_synthetic_tiff(big, with_gps);
                let dir = TestTempDir::new("tiff");
                let path = dir.path().join(format!("img_{big}_{with_gps}.tif"));
                fs::write(&path, &original).unwrap();

                // Set a known mtime and capture it as the OS reports it.
                let fixed = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
                OpenOptions::new()
                    .write(true)
                    .open(&path)
                    .unwrap()
                    .set_times(FileTimes::new().set_accessed(fixed).set_modified(fixed))
                    .unwrap();
                let before_meta = fs::metadata(&path).unwrap();
                let before_mtime = before_meta.modified().unwrap();

                let utc_ms = sample_utc_ms();
                let gps = sample_gps(utc_ms);
                patch_tiff_file_append_only(&path, &gps, true).unwrap();

                let patched = fs::read(&path).unwrap();
                assert!(patched.len() > original.len());

                // Everything before original EOF must be untouched except bytes 4..8.
                assert_eq!(&patched[0..4], &original[0..4]);
                assert_eq!(&patched[8..original.len()], &original[8..original.len()]);
                // bytes 4..8 updated to point to relocated IFD0 right after aligned EOF.
                let expected_new_ifd0_off = align_up(original.len() as u64, 4) as u32;
                let e = if big { Endian::Big } else { Endian::Little };
                assert_eq!(
                    e.u32([patched[4], patched[5], patched[6], patched[7]]),
                    expected_new_ifd0_off
                );

                // Re-read metadata: time preserved, GPS now present.
                let mut c = Cursor::new(patched.as_slice());
                let meta = read_tiff_meta(&mut c, 0, 0).unwrap();
                assert_eq!(meta.capture_utc_ms, Some(expected_meta()));
                assert!(meta.has_gps);

                // Verify exact GPS IFD bytes.
                let info = test_read_gps_info(&patched).unwrap();
                assert_eq!(info.big_endian, big);
                assert_eq!(
                    info.tag_order,
                    vec![
                        0x0000, 0x0001, 0x0002, 0x0003, 0x0004, 0x0005, 0x0006, 0x0007, 0x0012,
                        0x001D
                    ]
                );
                assert_eq!(info.lat_ref, "N");
                assert_eq!(info.lon_ref, "W");
                assert_eq!(info.lat_dms, vec![(31, 1), (12, 1), (0, 10_000)]);
                assert_eq!(info.lon_dms, vec![(121, 1), (30, 1), (0, 10_000)]);
                assert_eq!(info.alt_ref, Some(1));
                assert_eq!(info.alt_rat, Some((55, 10)));
                assert_eq!(info.date, "2025:06:15");
                assert_eq!(info.time_rat, vec![(4, 1), (30, 1), (45_250, 1000)]);
                assert_eq!(info.map_datum, "WGS-84");
                assert_eq!(info.next_ifd, 0);

                // IFD1 pointer from original IFD0 is preserved.
                let (_, orig_next) = read_ifd(
                    &mut Cursor::new(original.as_slice()),
                    0,
                    original.len() as u64,
                    if big { Endian::Big } else { Endian::Little },
                    8,
                )
                .unwrap();
                let (new_ifd0_entries, new_next) = read_ifd(
                    &mut Cursor::new(patched.as_slice()),
                    0,
                    patched.len() as u64,
                    if big { Endian::Big } else { Endian::Little },
                    expected_new_ifd0_off,
                )
                .unwrap();
                assert_eq!(new_next, orig_next);
                assert!(new_ifd0_entries.iter().any(|x| x.tag == 0x8825));
                assert!(new_ifd0_entries.iter().any(|x| x.tag == 0x0101));
                assert!(new_ifd0_entries.iter().any(|x| x.tag == 0x8769));

                // mtime preserved.
                let after_meta = fs::metadata(&path).unwrap();
                assert_eq!(after_meta.modified().unwrap(), before_mtime);
            }
        }
    }

    #[test]
    fn patch_tiff_bytes_appends_valid_gps_without_mutating_original_prefix() {
        let original = build_synthetic_tiff(false, false);
        let gps = GpsWriteData {
            lat: -33.868819,
            lon: 151.209296,
            alt: Some(12.34),
            utc_ms: Utc
                .with_ymd_and_hms(2025, 1, 2, 3, 4, 5)
                .unwrap()
                .timestamp_millis(),
        };
        let patched = patch_tiff_bytes(&original, &gps).unwrap();
        assert!(patched.len() > original.len());
        assert_eq!(&patched[..4], &original[..4]);
        assert_eq!(&patched[8..original.len()], &original[8..original.len()]);

        let mut c = Cursor::new(patched.as_slice());
        let meta = read_tiff_meta(&mut c, 0, 0).unwrap();
        assert!(meta.has_gps);
        assert_eq!(meta.capture_utc_ms, Some(expected_meta()));

        let info = test_read_gps_info(&patched).unwrap();
        assert_eq!(info.lat_ref, "S");
        assert_eq!(info.lon_ref, "E");
        assert_eq!(info.alt_ref, Some(0));
        assert_eq!(info.alt_rat, Some((123, 10)));
        assert_eq!(info.date, "2025:01:02");
        assert_eq!(info.time_rat, vec![(3, 1), (4, 1), (5, 1)]);
    }

    #[test]
    fn rejects_bad_tiff_header() {
        let mut c = Cursor::new(&b"XX\x2a\x00\x08\x00\x00\x00"[..]);
        assert!(read_tiff_meta(&mut c, 0, 0).is_err());
        let mut c2 = Cursor::new(&b"II\x2b\x00\x08\x00\x00\x00"[..]);
        assert!(read_tiff_meta(&mut c2, 0, 0).is_err());
    }
}
