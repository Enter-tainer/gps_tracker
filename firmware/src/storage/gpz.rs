//! GPZ v1 varint/ZigZag track point encoder, byte-by-byte stream decoder, and date/path utilities.

use chrono::{DateTime, Datelike};
use libm::{round, roundf};

pub const ENCODER_BUFFER_SIZE: usize = 64;
pub const FULL_BLOCK_INTERVAL: usize = 64;

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpxPointInternal {
    pub timestamp: u32,
    pub latitude_scaled_1e5: i32,
    pub longitude_scaled_1e5: i32,
    pub altitude_m_scaled_1e1: i32,
}

impl GpxPointInternal {
    pub fn from_raw(timestamp: u32, lat: f64, lon: f64, alt_m: f32) -> Self {
        Self {
            timestamp,
            latitude_scaled_1e5: round(lat * 100_000.0) as i32,
            longitude_scaled_1e5: round(lon * 100_000.0) as i32,
            altitude_m_scaled_1e1: roundf(alt_m * 10.0) as i32,
        }
    }
}

pub struct GpsDataEncoder {
    buffer: [u8; ENCODER_BUFFER_SIZE],
    buffer_len: usize,
    previous_point: GpxPointInternal,
    full_block_interval: usize,
    points_since_last_full_block: usize,
    is_first_point: bool,
}

impl GpsDataEncoder {
    pub fn new(full_block_interval: usize) -> Self {
        Self {
            buffer: [0; ENCODER_BUFFER_SIZE],
            buffer_len: 0,
            previous_point: GpxPointInternal::default(),
            full_block_interval: full_block_interval.max(1),
            points_since_last_full_block: 0,
            is_first_point: true,
        }
    }

    pub fn clear(&mut self) {
        *self = Self::new(self.full_block_interval);
    }

    pub fn buffer(&self) -> &[u8] {
        &self.buffer[..self.buffer_len]
    }

    pub fn encode(&mut self, point: GpxPointInternal) -> usize {
        self.buffer_len = 0;
        let mut use_full = false;

        // An interval of 1 makes every point a full block: saturating_sub(1) is 0
        // and the counter check below is always true.
        if self.is_first_point
            || self.points_since_last_full_block >= self.full_block_interval.saturating_sub(1)
        {
            use_full = true;
        }

        if use_full {
            self.write_u8(0xFF);
            self.write_u32_le(point.timestamp);
            self.write_i32_le(point.latitude_scaled_1e5);
            self.write_i32_le(point.longitude_scaled_1e5);
            self.write_i32_le(point.altitude_m_scaled_1e1);
            self.points_since_last_full_block = 0;
            self.is_first_point = false;
        } else {
            let delta_timestamp =
                (point.timestamp as i32).wrapping_sub(self.previous_point.timestamp as i32);
            let delta_latitude = point
                .latitude_scaled_1e5
                .wrapping_sub(self.previous_point.latitude_scaled_1e5);
            let delta_longitude = point
                .longitude_scaled_1e5
                .wrapping_sub(self.previous_point.longitude_scaled_1e5);
            let delta_altitude = point
                .altitude_m_scaled_1e1
                .wrapping_sub(self.previous_point.altitude_m_scaled_1e1);

            let mut header = 0u8;
            if delta_timestamp != 0 {
                header |= 1 << 3;
            }
            if delta_latitude != 0 {
                header |= 1 << 2;
            }
            if delta_longitude != 0 {
                header |= 1 << 1;
            }
            if delta_altitude != 0 {
                header |= 1 << 0;
            }

            self.write_u8(header);
            if delta_timestamp != 0 {
                self.write_varint_s32(delta_timestamp);
            }
            if delta_latitude != 0 {
                self.write_varint_s32(delta_latitude);
            }
            if delta_longitude != 0 {
                self.write_varint_s32(delta_longitude);
            }
            if delta_altitude != 0 {
                self.write_varint_s32(delta_altitude);
            }
            self.points_since_last_full_block += 1;
        }

        self.previous_point = point;
        self.buffer_len
    }

    fn write_u8(&mut self, value: u8) {
        if self.buffer_len < self.buffer.len() {
            self.buffer[self.buffer_len] = value;
            self.buffer_len += 1;
        }
    }

    fn write_u32_le(&mut self, value: u32) {
        if self.buffer_len + 4 <= self.buffer.len() {
            let bytes = value.to_le_bytes();
            self.buffer[self.buffer_len..self.buffer_len + 4].copy_from_slice(&bytes);
            self.buffer_len += 4;
        }
    }

    fn write_i32_le(&mut self, value: i32) {
        self.write_u32_le(value as u32);
    }

    fn write_varint_s32(&mut self, value: i32) {
        let mut zz = ((value as u32) << 1) ^ ((value >> 31) as u32);
        while zz >= 0x80 && self.buffer_len < self.buffer.len() {
            self.write_u8((zz as u8) | 0x80);
            zz >>= 7;
        }
        self.write_u8(zz as u8);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DecodePhase {
    Header,
    FullBlock { idx: usize },
    DeltaVarint,
}

/// Zero-allocation byte-by-byte stream decoder for GPZ v1 records.
/// Exact inverse of `GpsDataEncoder`, allowing arbitrary 256-byte flash reads with async yields.
pub struct GpzStreamDecoder {
    phase: DecodePhase,
    full_buf: [u8; 16],
    header: u8,
    field_mask_pos: u8, // 0=dt, 1=dlat, 2=dlon, 3=dalt
    varint_acc: u32,
    varint_shift: u32,
    dt: i32,
    dlat: i32,
    dlon: i32,
    dalt: i32,
    prev: GpxPointInternal,
    has_prev: bool,
}

impl Default for GpzStreamDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl GpzStreamDecoder {
    pub const fn new() -> Self {
        Self {
            phase: DecodePhase::Header,
            full_buf: [0u8; 16],
            header: 0,
            field_mask_pos: 0,
            varint_acc: 0,
            varint_shift: 0,
            dt: 0,
            dlat: 0,
            dlon: 0,
            dalt: 0,
            prev: GpxPointInternal {
                timestamp: 0,
                latitude_scaled_1e5: 0,
                longitude_scaled_1e5: 0,
                altitude_m_scaled_1e1: 0,
            },
            has_prev: false,
        }
    }

    #[allow(dead_code)]
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    fn advance_next_field(&mut self) -> Option<GpxPointInternal> {
        while self.field_mask_pos < 4 {
            let bit = 1u8 << (3 - self.field_mask_pos);
            if (self.header & bit) != 0 {
                self.varint_acc = 0;
                self.varint_shift = 0;
                self.phase = DecodePhase::DeltaVarint;
                return None;
            }
            self.field_mask_pos += 1;
        }
        // All set delta fields decoded
        self.phase = DecodePhase::Header;
        if !self.has_prev {
            return None;
        }
        let pt = GpxPointInternal {
            timestamp: (self.prev.timestamp as i32).wrapping_add(self.dt) as u32,
            latitude_scaled_1e5: self.prev.latitude_scaled_1e5.wrapping_add(self.dlat),
            longitude_scaled_1e5: self.prev.longitude_scaled_1e5.wrapping_add(self.dlon),
            altitude_m_scaled_1e1: self.prev.altitude_m_scaled_1e1.wrapping_add(self.dalt),
        };
        self.prev = pt;
        Some(pt)
    }

    /// Push a single GPZ byte. Returns `Some(point)` when a full or delta record completes.
    pub fn push_byte(&mut self, b: u8) -> Option<GpxPointInternal> {
        match self.phase {
            DecodePhase::Header => {
                if b == 0xFF {
                    self.phase = DecodePhase::FullBlock { idx: 0 };
                    None
                } else if (b & 0xF0) != 0 {
                    // Reject reserved/corrupt header bits to resync cleanly on next 0xFF full block.
                    self.has_prev = false;
                    self.phase = DecodePhase::Header;
                    None
                } else {
                    self.header = b;
                    self.field_mask_pos = 0;
                    self.dt = 0;
                    self.dlat = 0;
                    self.dlon = 0;
                    self.dalt = 0;
                    self.advance_next_field()
                }
            }
            DecodePhase::FullBlock { idx } => {
                self.full_buf[idx] = b;
                if idx + 1 < 16 {
                    self.phase = DecodePhase::FullBlock { idx: idx + 1 };
                    None
                } else {
                    let pt = GpxPointInternal {
                        timestamp: u32::from_le_bytes([
                            self.full_buf[0],
                            self.full_buf[1],
                            self.full_buf[2],
                            self.full_buf[3],
                        ]),
                        latitude_scaled_1e5: i32::from_le_bytes([
                            self.full_buf[4],
                            self.full_buf[5],
                            self.full_buf[6],
                            self.full_buf[7],
                        ]),
                        longitude_scaled_1e5: i32::from_le_bytes([
                            self.full_buf[8],
                            self.full_buf[9],
                            self.full_buf[10],
                            self.full_buf[11],
                        ]),
                        altitude_m_scaled_1e1: i32::from_le_bytes([
                            self.full_buf[12],
                            self.full_buf[13],
                            self.full_buf[14],
                            self.full_buf[15],
                        ]),
                    };
                    self.prev = pt;
                    self.has_prev = true;
                    self.phase = DecodePhase::Header;
                    Some(pt)
                }
            }
            DecodePhase::DeltaVarint => {
                if self.varint_shift == 28 && (b & 0xF0) != 0 {
                    // Reject 5th-byte u32 overflow or >5-byte overlong varint.
                    self.has_prev = false;
                    self.phase = DecodePhase::Header;
                    return None;
                }
                if self.varint_shift < 32 {
                    self.varint_acc |= ((b & 0x7F) as u32) << self.varint_shift;
                }
                if (b & 0x80) != 0 && self.varint_shift < 28 {
                    self.varint_shift += 7;
                    return None;
                }
                let zz = self.varint_acc;
                let signed = ((zz >> 1) as i32) ^ (-((zz & 1) as i32));
                match self.field_mask_pos {
                    0 => self.dt = signed,
                    1 => self.dlat = signed,
                    2 => self.dlon = signed,
                    3 => self.dalt = signed,
                    _ => {}
                }
                self.field_mask_pos += 1;
                self.advance_next_field()
            }
        }
    }
}

pub fn year_to_digits(year: u16) -> [u8; 4] {
    let y = year as u32;
    [
        b'0' + ((y / 1000) % 10) as u8,
        b'0' + ((y / 100) % 10) as u8,
        b'0' + ((y / 10) % 10) as u8,
        b'0' + (y % 10) as u8,
    ]
}

pub fn two_digits(value: u8) -> [u8; 2] {
    let v = value as u32;
    [b'0' + ((v / 10) % 10) as u8, b'0' + (v % 10) as u8]
}

/// Format NUL-terminated LittleFS path `/YYYY/MM/YYYYMMDD.<ext>\0` into `out` and return length excluding NUL.
pub fn format_track_cpath(year: u16, month: u8, day: u8, ext: &[u8], out: &mut [u8]) -> usize {
    let needed = 1 + 4 + 1 + 2 + 1 + 8 + 1 + ext.len() + 1; // /YYYY/MM/YYYYMMDD.ext\0
    debug_assert!(out.len() >= needed);
    let y = year_to_digits(year);
    let m = two_digits(month);
    let d = two_digits(day);
    let mut pos = 0usize;
    out[pos] = b'/';
    pos += 1;
    out[pos..pos + 4].copy_from_slice(&y);
    pos += 4;
    out[pos] = b'/';
    pos += 1;
    out[pos..pos + 2].copy_from_slice(&m);
    pos += 2;
    out[pos] = b'/';
    pos += 1;
    out[pos..pos + 4].copy_from_slice(&y);
    pos += 4;
    out[pos..pos + 2].copy_from_slice(&m);
    pos += 2;
    out[pos..pos + 2].copy_from_slice(&d);
    pos += 2;
    out[pos] = b'.';
    pos += 1;
    out[pos..pos + ext.len()].copy_from_slice(ext);
    pos += ext.len();
    out[pos] = 0;
    pos
}

/// Format `/` + `YYYY` + `/\0` or `/` + `YYYY/MM\0` helper for `ensure_ym_dirs`.
pub fn format_year_dir_cpath(year: u16, out: &mut [u8; 8]) {
    let y = year_to_digits(year);
    out[0] = b'/';
    out[1..5].copy_from_slice(&y);
    out[5] = 0;
}

pub fn format_ym_dir_cpath(year: u16, month: u8, out: &mut [u8; 10]) {
    let y = year_to_digits(year);
    let m = two_digits(month);
    out[0] = b'/';
    out[1..5].copy_from_slice(&y);
    out[5] = b'/';
    out[6..8].copy_from_slice(&m);
    out[8] = 0;
}

/// Convert UNIX epoch seconds to UTC `(year, month, day)` via `chrono`.
pub fn unix_to_date(timestamp: u32) -> Option<(u16, u8, u8)> {
    let dt = DateTime::from_timestamp(timestamp as i64, 0)?;
    Some((dt.year() as u16, dt.month() as u8, dt.day() as u8))
}

pub const MAX_TIMESTAMP_JUMP_SECS: i64 = 3600;
pub const MIN_VALID_TRACK_YEAR: u16 = 2025;
pub const MAX_VALID_TRACK_YEAR: u16 = 2079;

/// Guards `append_gpx_point` against glitched GPS dates/timestamps (e.g. cold-boot
/// 2080 sentinel or sudden multi-day jump) so `TODAY_YMD_PACKED` is never prematurely
/// ratcheted forward to trigger compaction of today's live file.
#[derive(Clone, Copy, Debug, Default)]
pub struct TimestampSanityGuard {
    last_gps_ts: u32,
    last_mono_sec: u32,
}

impl TimestampSanityGuard {
    pub const fn new() -> Self {
        Self {
            last_gps_ts: 0,
            last_mono_sec: 0,
        }
    }

    /// Validate `gps_ts` against plausible calendar bounds (`2025..=2079`) and monotonic
    /// elapsed seconds (`|(gps_diff - mono_diff)| <= 3600 s`).
    /// Returns `Some((year, month, day))` and updates the anchor when valid; `None` if rejected.
    pub fn check_and_record(&mut self, gps_ts: u32, mono_sec: u32) -> Option<(u16, u8, u8)> {
        if gps_ts == 0 {
            return None;
        }
        let ymd = unix_to_date(gps_ts)?;
        if ymd.0 < MIN_VALID_TRACK_YEAR || ymd.0 > MAX_VALID_TRACK_YEAR {
            return None;
        }
        if self.last_gps_ts != 0 {
            let gps_diff = gps_ts as i64 - self.last_gps_ts as i64;
            let mono_diff = mono_sec as i64 - self.last_mono_sec as i64;
            if mono_diff >= 0 && (gps_diff - mono_diff).abs() > MAX_TIMESTAMP_JUMP_SECS {
                return None;
            }
        }
        self.last_gps_ts = gps_ts;
        self.last_mono_sec = mono_sec;
        Some(ymd)
    }
}
