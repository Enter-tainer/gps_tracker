//! Pure-Rust LC76G(PA) Flash EPO 72-byte record validator, MTK binary protocol framer
//! (`0x04 0x24 ... 0xAA 0x44`, MsgID 1200/1201/1202), and `$PAIR` formatter/parser helpers.
//!
//! `#![no_std]`, zero-heap module shared directly with `tools/firmware_sim`.

use chrono::{DateTime, Datelike, Timelike};

use super::nmea_stream::{format_nmea_command, trim_crlf, verify_nmea_sentence};

pub const EPO_RECORD_BYTES: usize = 72;
pub const EPO_FRAME_PREAMBLE: [u8; 2] = [0x04, 0x24];
pub const EPO_FRAME_TAIL: [u8; 2] = [0xAA, 0x44];
/// 2 preamble + 2 MsgID + 2 Length + 1 XOR checksum + 2 tail.
pub const EPO_FRAME_OVERHEAD: usize = 9;

pub const MSG_ID_BINARY_ACK: u16 = 1000; // 0x03E8
pub const MSG_ID_EPO_START: u16 = 1200; // 0x04B0
pub const MSG_ID_EPO_DATA: u16 = 1201; // 0x04B1
pub const MSG_ID_EPO_END: u16 = 1202; // 0x04B2

/// LC76G binary RX buffer is 512 B; 6 * 72 B = 432 B payload -> 441 B frame.
pub const MAX_RECORDS_PER_DATA_FRAME: usize = 6;
/// Spec-canonical 1 record/frame (81 B); retained for `firmware_sim` framing tests.
#[allow(dead_code)]
pub const DEFAULT_RECORDS_PER_DATA_FRAME: usize = 1;
pub const MAX_EPO_FRAME_BYTES: usize =
    EPO_FRAME_OVERHEAD + MAX_RECORDS_PER_DATA_FRAME * EPO_RECORD_BYTES;
/// 5120 * 72 B, covering the full 314,640 B (4,370-record) bundle with margin.
pub const MAX_EPO_BUNDLE_BYTES: u32 = 368_640;

/// Flash EPO max 6-hour sets retained per constellation:
/// GPS 14d (56), GLONASS 14d (56), Galileo 7d (28), BDS 3d (12).
pub const FLASH_EPO_MAX_SETS: [u16; 4] = [56, 56, 28, 12];

/// Measured LC76G-PA shared internal Flash EPO partition limit is ~62 * 4 KiB sectors (248 KiB);
/// keep a 4-sector (16 KiB) margin so 4-constellation uploads never trigger receiver reboot.
pub const FLASH_EPO_MAX_TOTAL_SECTORS: u16 = 58;

/// Legacy pacing budget constant retained for host reference/tests (live injection is ACK-paced).
#[allow(dead_code)]
pub const EPO_INTER_FRAME_PACING_US: u64 = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum EpoConstellation {
    Gps = 0,
    Glonass = 1,
    Galileo = 2,
    Bds = 3,
}

impl EpoConstellation {
    pub const ALL: [Self; 4] = [Self::Gps, Self::Glonass, Self::Galileo, Self::Bds];

    #[inline]
    pub const fn code_byte(self) -> u8 {
        match self {
            Self::Gps => b'G',
            Self::Glonass => b'R',
            Self::Galileo => b'E',
            Self::Bds => b'C',
        }
    }

    #[inline]
    pub const fn pair470_system_id(self) -> u8 {
        self as u8
    }

    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    #[allow(dead_code)]
    #[inline]
    pub const fn from_pair470_system_id(id: u8) -> Option<Self> {
        match id {
            0 => Some(Self::Gps),
            1 => Some(Self::Glonass),
            2 => Some(Self::Galileo),
            3 => Some(Self::Bds),
            _ => None,
        }
    }

    /// Map a 72-byte EPO record SVID byte to its constellation.
    /// Returns `Ok(None)` for ionosphere headers (254/255) and unassigned BDS GEO slots (0).
    #[inline]
    pub const fn from_svid(svid: u8) -> Result<Option<Self>, u8> {
        match svid {
            0 | 254 | 255 => Ok(None),
            1..=32 => Ok(Some(Self::Gps)),
            65..=88 => Ok(Some(Self::Glonass)),
            101..=136 => Ok(Some(Self::Galileo)),
            190..=253 => Ok(Some(Self::Bds)),
            _ => Err(svid),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EpoRecordError {
    InvalidLength,
    ChecksumMismatch,
    UnknownSvid(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParsedEpoRecord {
    pub svid: u8,
    pub gps_hour: u32,
    pub constellation: Option<EpoConstellation>,
}

/// Validate a 72-byte MTK EPO record (18 little-endian u32 words, W17 = W0 ^ ... ^ W16).
pub fn validate_epo_record(rec: &[u8]) -> Result<ParsedEpoRecord, EpoRecordError> {
    if rec.len() != EPO_RECORD_BYTES {
        return Err(EpoRecordError::InvalidLength);
    }

    let mut xor = 0u32;
    let mut w0 = 0u32;
    for i in 0..17 {
        let off = i * 4;
        let w = u32::from_le_bytes([rec[off], rec[off + 1], rec[off + 2], rec[off + 3]]);
        if i == 0 {
            w0 = w;
        }
        xor ^= w;
    }
    let stored = u32::from_le_bytes([rec[68], rec[69], rec[70], rec[71]]);
    if xor != stored {
        return Err(EpoRecordError::ChecksumMismatch);
    }

    let svid = (w0 >> 24) as u8;
    let gps_hour = w0 & 0x00FF_FFFF;
    let constellation = EpoConstellation::from_svid(svid).map_err(EpoRecordError::UnknownSvid)?;

    Ok(ParsedEpoRecord {
        svid,
        gps_hour,
        constellation,
    })
}

/// Encode an MTK binary protocol frame:
/// `04 24 | MsgID(2 LE) | Len(2 LE) | payload | XOR(1) | AA 44`.
pub fn encode_frame(msg_id: u16, payload: &[u8], out: &mut [u8]) -> Option<usize> {
    let total = EPO_FRAME_OVERHEAD.checked_add(payload.len())?;
    if out.len() < total || payload.len() > u16::MAX as usize {
        return None;
    }

    out[0] = EPO_FRAME_PREAMBLE[0];
    out[1] = EPO_FRAME_PREAMBLE[1];
    let id_bytes = msg_id.to_le_bytes();
    let len_bytes = (payload.len() as u16).to_le_bytes();
    out[2] = id_bytes[0];
    out[3] = id_bytes[1];
    out[4] = len_bytes[0];
    out[5] = len_bytes[1];
    out[6..6 + payload.len()].copy_from_slice(payload);

    let mut xor = 0u8;
    for &b in &out[2..6 + payload.len()] {
        xor ^= b;
    }
    out[6 + payload.len()] = xor;
    out[7 + payload.len()] = EPO_FRAME_TAIL[0];
    out[8 + payload.len()] = EPO_FRAME_TAIL[1];
    Some(total)
}

pub fn encode_start_frame(sys: EpoConstellation, out: &mut [u8]) -> Option<usize> {
    encode_frame(MSG_ID_EPO_START, &[sys.code_byte()], out)
}

pub fn encode_end_frame(sys: EpoConstellation, out: &mut [u8]) -> Option<usize> {
    encode_frame(MSG_ID_EPO_END, &[sys.code_byte()], out)
}

pub fn encode_data_frame(records_bytes: &[u8], out: &mut [u8]) -> Option<usize> {
    if records_bytes.is_empty()
        || !records_bytes.len().is_multiple_of(EPO_RECORD_BYTES)
        || records_bytes.len() > MAX_RECORDS_PER_DATA_FRAME * EPO_RECORD_BYTES
    {
        return None;
    }
    encode_frame(MSG_ID_EPO_DATA, records_bytes, out)
}

/// Convert a Galileo or BDS EPO record SVID byte to its 1-based PRN bit position
/// per Quectel LC76G AGNSS Application Note V1.0 Table 4.
#[inline]
pub const fn svid_to_bitmask_prn(sys: EpoConstellation, svid: u8) -> Option<u8> {
    match sys {
        EpoConstellation::Galileo if svid >= 101 && svid <= 136 => Some(svid - 100),
        EpoConstellation::Bds if svid >= 201 && svid <= 254 => Some(svid - 200),
        EpoConstellation::Bds if svid >= 190 && svid <= 198 => Some((svid - 190) + 55),
        _ => None,
    }
}

/// Synthesize a 72-byte Galileo (`0xFE`) or BDS (`0xFF`) SV available bitmask header record
/// per Quectel LC76G AGNSS Application Note V1.0 §2.2.2 (Figures 4 & 5).
///
/// Bit `prn - 1` in `sv_mask` marks PRN availability (`1..=36` for Galileo, `1..=63` for BDS):
/// low 32 bits populate `W1` (bytes `4..8` LE) and high 32 bits populate `W4` (bytes `16..20` LE).
pub fn build_sv_bitmask_header(
    sys: EpoConstellation,
    sv_mask: u64,
) -> Option<[u8; EPO_RECORD_BYTES]> {
    let svid: u8 = match sys {
        EpoConstellation::Galileo => 0xFE,
        EpoConstellation::Bds => 0xFF,
        _ => return None,
    };
    let mut rec = [0u8; EPO_RECORD_BYTES];
    let w0: u32 = (svid as u32) << 24;
    let w1: u32 = (sv_mask & 0xFFFF_FFFF) as u32;
    let w4: u32 = (sv_mask >> 32) as u32;
    let w17: u32 = w0 ^ w1 ^ w4;
    rec[0..4].copy_from_slice(&w0.to_le_bytes());
    rec[4..8].copy_from_slice(&w1.to_le_bytes());
    rec[16..20].copy_from_slice(&w4.to_le_bytes());
    rec[68..72].copy_from_slice(&w17.to_le_bytes());
    Some(rec)
}

/// Parsed LC76G binary protocol ACK frame (`MsgID = 1000 / 0x03E8`, payload = 4 bytes):
/// `04 24 | E8 03 | 04 00 | cmd_id(2 LE) | result(2 LE) | XOR(1) | AA 44`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BinaryAck {
    pub cmd_id: u16,
    pub result: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BinAckState {
    Sync0,
    Sync1,
    Header(u8),
    Payload { len: u8, idx: u8 },
    Checksum,
    Tail0,
    Tail1,
}

/// Zero-heap byte-by-byte parser for LC76G binary ACK frames (`0x03E8`),
/// tolerant of interleaved NMEA ASCII sentences on the same UART stream.
pub struct BinaryAckParser {
    state: BinAckState,
    header: [u8; 4],
    payload: [u8; 16],
    payload_len: u8,
    xor: u8,
}

impl Default for BinaryAckParser {
    fn default() -> Self {
        Self::new()
    }
}

impl BinaryAckParser {
    pub const fn new() -> Self {
        Self {
            state: BinAckState::Sync0,
            header: [0; 4],
            payload: [0; 16],
            payload_len: 0,
            xor: 0,
        }
    }

    pub fn reset(&mut self) {
        self.state = BinAckState::Sync0;
        self.payload_len = 0;
        self.xor = 0;
    }

    #[inline]
    fn resync_with(&mut self, b: u8) {
        self.state = if b == EPO_FRAME_PREAMBLE[0] {
            BinAckState::Sync1
        } else {
            BinAckState::Sync0
        };
    }

    pub fn push_byte(&mut self, b: u8) -> Option<BinaryAck> {
        match self.state {
            BinAckState::Sync0 => {
                if b == EPO_FRAME_PREAMBLE[0] {
                    self.state = BinAckState::Sync1;
                }
            }
            BinAckState::Sync1 => {
                if b == EPO_FRAME_PREAMBLE[1] {
                    self.xor = 0;
                    self.state = BinAckState::Header(0);
                } else if b != EPO_FRAME_PREAMBLE[0] {
                    self.state = BinAckState::Sync0;
                }
            }
            BinAckState::Header(idx) => {
                self.header[idx as usize] = b;
                self.xor ^= b;
                if idx < 3 {
                    self.state = BinAckState::Header(idx + 1);
                } else {
                    let len = u16::from_le_bytes([self.header[2], self.header[3]]);
                    if len as usize > self.payload.len() {
                        self.resync_with(b);
                    } else if len == 0 {
                        self.payload_len = 0;
                        self.state = BinAckState::Checksum;
                    } else {
                        self.payload_len = len as u8;
                        self.state = BinAckState::Payload {
                            len: len as u8,
                            idx: 0,
                        };
                    }
                }
            }
            BinAckState::Payload { len, idx } => {
                self.payload[idx as usize] = b;
                self.xor ^= b;
                if idx + 1 < len {
                    self.state = BinAckState::Payload { len, idx: idx + 1 };
                } else {
                    self.state = BinAckState::Checksum;
                }
            }
            BinAckState::Checksum => {
                if b == self.xor {
                    self.state = BinAckState::Tail0;
                } else {
                    self.resync_with(b);
                }
            }
            BinAckState::Tail0 => {
                if b == EPO_FRAME_TAIL[0] {
                    self.state = BinAckState::Tail1;
                } else {
                    self.resync_with(b);
                }
            }
            BinAckState::Tail1 => {
                if b == EPO_FRAME_TAIL[1] {
                    self.state = BinAckState::Sync0;
                    let msg_id = u16::from_le_bytes([self.header[0], self.header[1]]);
                    if msg_id == MSG_ID_BINARY_ACK && self.payload_len == 4 {
                        return Some(BinaryAck {
                            cmd_id: u16::from_le_bytes([self.payload[0], self.payload[1]]),
                            result: u16::from_le_bytes([self.payload[2], self.payload[3]]),
                        });
                    }
                } else {
                    self.resync_with(b);
                }
            }
        }
        None
    }
}

/// Streaming O(1)-RAM state machine converting raw vendor 72 B EPO records into
/// `(1200 start, N * 1201 data, 1202 end)` binary protocol frame sequences grouped
/// per constellation (per Quectel LC76G AGNSS Note §3.1.2.1).
#[allow(dead_code)]
pub struct EpoRunFramer {
    records_per_frame: usize,
    active_sys: Option<EpoConstellation>,
    last_hour_per_sys: [Option<u32>; 4],
    batch: [u8; MAX_RECORDS_PER_DATA_FRAME * EPO_RECORD_BYTES],
    batch_count: usize,
    frame_buf: [u8; MAX_EPO_FRAME_BYTES],
    pub records_sent: u32,
    pub records_dropped: u32,
    pub frames_emitted: u32,
    pub sets_per_sys: [u16; 4],
}

#[allow(dead_code)]
impl EpoRunFramer {
    pub const fn new(records_per_frame: usize) -> Self {
        let clamped = if records_per_frame < 1 {
            1
        } else if records_per_frame > MAX_RECORDS_PER_DATA_FRAME {
            MAX_RECORDS_PER_DATA_FRAME
        } else {
            records_per_frame
        };
        Self {
            records_per_frame: clamped,
            active_sys: None,
            last_hour_per_sys: [None; 4],
            batch: [0u8; MAX_RECORDS_PER_DATA_FRAME * EPO_RECORD_BYTES],
            batch_count: 0,
            frame_buf: [0u8; MAX_EPO_FRAME_BYTES],
            records_sent: 0,
            records_dropped: 0,
            frames_emitted: 0,
            sets_per_sys: [0; 4],
        }
    }

    fn flush_batch(&mut self, emit: &mut impl FnMut(&[u8])) {
        if self.batch_count == 0 {
            return;
        }
        let payload_len = self.batch_count * EPO_RECORD_BYTES;
        if let Some(frame_len) = encode_data_frame(&self.batch[..payload_len], &mut self.frame_buf)
        {
            emit(&self.frame_buf[..frame_len]);
            self.frames_emitted = self.frames_emitted.saturating_add(1);
        }
        self.batch_count = 0;
    }

    fn emit_control(&mut self, msg_id: u16, sys: EpoConstellation, emit: &mut impl FnMut(&[u8])) {
        let res = match msg_id {
            MSG_ID_EPO_START => encode_start_frame(sys, &mut self.frame_buf),
            MSG_ID_EPO_END => encode_end_frame(sys, &mut self.frame_buf),
            _ => None,
        };
        if let Some(frame_len) = res {
            emit(&self.frame_buf[..frame_len]);
            self.frames_emitted = self.frames_emitted.saturating_add(1);
        }
    }

    /// Validate and ingest one 72-byte EPO record, emitting frames as constellations start, fill, or switch.
    /// Returns `Ok(true)` if accepted into a constellation session, `Ok(false)` if skipped (SVID 0/254/255).
    pub fn push_record(
        &mut self,
        rec: &[u8],
        emit: &mut impl FnMut(&[u8]),
    ) -> Result<bool, EpoRecordError> {
        let parsed = validate_epo_record(rec)?;
        let Some(sys) = parsed.constellation else {
            self.records_dropped = self.records_dropped.saturating_add(1);
            return Ok(false);
        };

        if self.active_sys != Some(sys) {
            self.flush_batch(emit);
            if let Some(prev_sys) = self.active_sys {
                self.emit_control(MSG_ID_EPO_END, prev_sys, emit);
            }
            self.emit_control(MSG_ID_EPO_START, sys, emit);
            self.active_sys = Some(sys);
        }

        let idx = sys.index();
        if self.last_hour_per_sys[idx] != Some(parsed.gps_hour) {
            self.last_hour_per_sys[idx] = Some(parsed.gps_hour);
            self.sets_per_sys[idx] = self.sets_per_sys[idx].saturating_add(1);
        }

        let dst_off = self.batch_count * EPO_RECORD_BYTES;
        self.batch[dst_off..dst_off + EPO_RECORD_BYTES].copy_from_slice(rec);
        self.batch_count += 1;
        self.records_sent = self.records_sent.saturating_add(1);

        if self.batch_count >= self.records_per_frame {
            self.flush_batch(emit);
        }

        Ok(true)
    }

    /// Flush any buffered `1201` records and close the active constellation session with `1202`.
    pub fn finish(&mut self, emit: &mut impl FnMut(&[u8])) {
        self.flush_batch(emit);
        if let Some(sys) = self.active_sys.take() {
            self.emit_control(MSG_ID_EPO_END, sys, emit);
        }
    }
}

struct FixedBuf<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> FixedBuf<N> {
    const fn new() -> Self {
        Self {
            buf: [0u8; N],
            len: 0,
        }
    }

    fn push_byte(&mut self, b: u8) {
        if self.len < N {
            self.buf[self.len] = b;
            self.len += 1;
        }
    }

    fn push_bytes(&mut self, s: &[u8]) {
        for &b in s {
            self.push_byte(b);
        }
    }

    fn push_uint_padded(&mut self, mut val: u64, width: usize) {
        let mut digits = [0u8; 20];
        let mut count = 0usize;
        loop {
            digits[count] = b'0' + (val % 10) as u8;
            count += 1;
            val /= 10;
            if val == 0 {
                break;
            }
        }
        for _ in count..width {
            self.push_byte(b'0');
        }
        for i in (0..count).rev() {
            self.push_byte(digits[i]);
        }
    }

    fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

pub fn format_pair470_query(sys: EpoConstellation, out: &mut [u8]) -> Option<usize> {
    let mut body: FixedBuf<16> = FixedBuf::new();
    body.push_bytes(b"PAIR470,");
    body.push_uint_padded(sys.pair470_system_id() as u64, 1);
    format_nmea_command(body.as_bytes(), out)
}

pub fn format_pair472_erase(out: &mut [u8]) -> Option<usize> {
    format_nmea_command(b"PAIR472", out)
}

pub fn format_pair590_utc(unix_secs: u64, out: &mut [u8]) -> Option<usize> {
    let secs = i64::try_from(unix_secs).ok()?;
    let dt = DateTime::from_timestamp(secs, 0)?;
    let year = dt.year();
    if !(2020..=2099).contains(&year) {
        return None;
    }
    let mut body: FixedBuf<40> = FixedBuf::new();
    body.push_bytes(b"PAIR590,");
    body.push_uint_padded(year as u64, 4);
    body.push_byte(b',');
    body.push_uint_padded(dt.month() as u64, 2);
    body.push_byte(b',');
    body.push_uint_padded(dt.day() as u64, 2);
    body.push_byte(b',');
    body.push_uint_padded(dt.hour() as u64, 2);
    body.push_byte(b',');
    body.push_uint_padded(dt.minute() as u64, 2);
    body.push_byte(b',');
    body.push_uint_padded(dt.second() as u64, 2);
    format_nmea_command(body.as_bytes(), out)
}

fn write_scaled_e6(buf: &mut FixedBuf<80>, value_e7: i32) {
    let neg = value_e7 < 0;
    let abs_e6 = (value_e7 as i64).unsigned_abs().saturating_add(5) / 10;
    let whole = abs_e6 / 1_000_000;
    let frac = abs_e6 % 1_000_000;
    if neg && (whole > 0 || frac > 0) {
        buf.push_byte(b'-');
    }
    buf.push_uint_padded(whole, 1);
    buf.push_byte(b'.');
    buf.push_uint_padded(frac, 6);
}

fn write_scaled_dm(buf: &mut FixedBuf<80>, alt_dm: i32) {
    let neg = alt_dm < 0;
    let abs_dm = (alt_dm as i64).unsigned_abs();
    let whole = abs_dm / 10;
    let frac = abs_dm % 10;
    if neg && (whole > 0 || frac > 0) {
        buf.push_byte(b'-');
    }
    buf.push_uint_padded(whole, 1);
    buf.push_byte(b'.');
    buf.push_uint_padded(frac, 1);
}

/// Format `$PAIR600,<Lat>,<Lon>,<Height>,<AccMaj>,<AccMin>,<Bear>,<AccVert>*CS\r\n`
/// using integer-scaled coordinates (`lat_e7`/`lon_e7` in 1e-7 deg, `alt_dm` in decimeters).
pub fn format_pair600_pos(
    lat_e7: i32,
    lon_e7: i32,
    alt_dm: i32,
    acc_m: u32,
    out: &mut [u8],
) -> Option<usize> {
    if !(-900_000_000..=900_000_000).contains(&lat_e7)
        || !(-1_800_000_000..=1_800_000_000).contains(&lon_e7)
    {
        return None;
    }
    let mut body: FixedBuf<80> = FixedBuf::new();
    body.push_bytes(b"PAIR600,");
    write_scaled_e6(&mut body, lat_e7);
    body.push_byte(b',');
    write_scaled_e6(&mut body, lon_e7);
    body.push_byte(b',');
    write_scaled_dm(&mut body, alt_dm);
    body.push_byte(b',');
    body.push_uint_padded(acc_m as u64, 1);
    body.push_bytes(b".0,");
    body.push_uint_padded(acc_m as u64, 1);
    body.push_bytes(b".0,0.0,100.0");
    format_nmea_command(body.as_bytes(), out)
}

pub fn format_pair864_baud(baud: u32, out: &mut [u8]) -> Option<usize> {
    let mut body: FixedBuf<32> = FixedBuf::new();
    body.push_bytes(b"PAIR864,0,0,");
    body.push_uint_padded(baud as u64, 1);
    format_nmea_command(body.as_bytes(), out)
}

pub fn format_pair511_save_nav(out: &mut [u8]) -> Option<usize> {
    format_nmea_command(b"PAIR511", out)
}

pub fn format_pair513_save_cfg(out: &mut [u8]) -> Option<usize> {
    format_nmea_command(b"PAIR513", out)
}

pub fn format_pair003_power_off(out: &mut [u8]) -> Option<usize> {
    format_nmea_command(b"PAIR003", out)
}

pub fn format_pair002_power_on(out: &mut [u8]) -> Option<usize> {
    format_nmea_command(b"PAIR002", out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pair470Status {
    pub system_id: u8,
    pub set_count: u16,
    pub fwn: u16,
    pub ftow: u32,
    pub lwn: u16,
    pub ltow: u32,
    pub fcwn: u16,
    pub fctow: u32,
    pub lcwn: u16,
    pub lctow: u32,
}

/// Parse `$PAIR470,<System_ID>,<Set>,<FWN>,<FTOW>,<LWN>,<LTOW>,<FCWN>,<FCTOW>,<LCWN>,<LCTOW>*CS`.
pub fn parse_pair470(raw: &[u8]) -> Option<Pair470Status> {
    let trimmed = trim_crlf(raw);
    if !verify_nmea_sentence(trimmed) {
        return None;
    }
    let star = trimmed.iter().rposition(|&b| b == b'*')?;
    let body = core::str::from_utf8(&trimmed[1..star]).ok()?;
    let mut fields = body.split(',');
    if fields.next()? != "PAIR470" {
        return None;
    }
    let system_id = fields.next()?.trim().parse::<u8>().ok()?;
    let set_count = fields.next()?.trim().parse::<u16>().ok()?;
    let fwn = fields.next()?.trim().parse::<u16>().ok()?;
    let ftow = fields.next()?.trim().parse::<u32>().ok()?;
    let lwn = fields.next()?.trim().parse::<u16>().ok()?;
    let ltow = fields.next()?.trim().parse::<u32>().ok()?;
    let fcwn = fields.next()?.trim().parse::<u16>().ok()?;
    let fctow = fields.next()?.trim().parse::<u32>().ok()?;
    let lcwn = fields.next()?.trim().parse::<u16>().ok()?;
    let lctow = fields.next()?.trim().parse::<u32>().ok()?;
    Some(Pair470Status {
        system_id,
        set_count,
        fwn,
        ftow,
        lwn,
        ltow,
        fcwn,
        fctow,
        lcwn,
        lctow,
    })
}

/// Convert a single `$PAIR470` status into `(start_utc, expires_utc)` Unix timestamps (seconds).
/// Each EPO set covers 6 hours (`21600` s) starting at `(wn, tow)`.
pub fn pair470_validity_utc(status: &Pair470Status) -> Option<(u32, u32)> {
    const GPS_EPOCH_UNIX: u64 = 315_964_800; // 1980-01-06T00:00:00Z
    const GPS_LEAP_SECS: u64 = 18;
    const SECS_PER_WEEK: u64 = 604_800;
    const SET_DURATION_SECS: u64 = 6 * 3_600;

    if status.set_count == 0 || status.lwn < 2_000 {
        return None;
    }
    let start_gps = GPS_EPOCH_UNIX
        .saturating_add((status.fwn as u64).saturating_mul(SECS_PER_WEEK))
        .saturating_add((status.ftow as u64).min(SECS_PER_WEEK));
    let end_gps = GPS_EPOCH_UNIX
        .saturating_add((status.lwn as u64).saturating_mul(SECS_PER_WEEK))
        .saturating_add((status.ltow as u64).min(SECS_PER_WEEK))
        .saturating_add(SET_DURATION_SECS);
    let start_utc = start_gps.saturating_sub(GPS_LEAP_SECS).min(u32::MAX as u64) as u32;
    let expires_utc = end_gps.saturating_sub(GPS_LEAP_SECS).min(u32::MAX as u64) as u32;
    if expires_utc <= start_utc {
        return None;
    }
    Some((start_utc, expires_utc))
}

/// Aggregate `(start_utc, expires_utc)` across the 4 `$PAIR470` constellation statuses
/// `[GPS, GLONASS, GALILEO, BDS]`. Uses GPS expiry when available (avoiding BDS's 3-day
/// hardware cap masking a 7/14-day GPS+GLONASS injection), otherwise max across valid systems.
pub fn aggregate_pair470_validity(statuses: &[Option<Pair470Status>; 4]) -> (u32, u32) {
    let mut min_start: u32 = u32::MAX;
    let mut max_expires: u32 = 0;
    let mut gps_expires: Option<u32> = None;

    for (idx, st_opt) in statuses.iter().enumerate() {
        let Some(st) = st_opt else { continue };
        let Some((s, e)) = pair470_validity_utc(st) else {
            continue;
        };
        if s < min_start {
            min_start = s;
        }
        if e > max_expires {
            max_expires = e;
        }
        if idx == 0 {
            gps_expires = Some(e);
        }
    }

    let final_expires = gps_expires.unwrap_or(max_expires);
    let final_start = if min_start == u32::MAX { 0 } else { min_start };
    (final_start, final_expires)
}

/// Returns `true` if at least one constellation answered `$PAIR470` during a boot probe.
#[allow(dead_code)]
pub fn pair470_probe_responded(statuses: &[Option<Pair470Status>; 4]) -> bool {
    statuses.iter().any(|s| s.is_some())
}

/// Estimate 4 KiB Flash sectors occupied by one constellation's EPO stream on LC76G.
#[inline]
pub const fn flash_epo_sectors_for(sets: u16, svs_per_set: u16, has_header: bool) -> u16 {
    if sets == 0 || svs_per_set == 0 {
        return 0;
    }
    let recs = (sets as u32) * (svs_per_set as u32) + if has_header { 1 } else { 0 };
    let bytes = recs * (EPO_RECORD_BYTES as u32);
    bytes.div_ceil(4096) as u16
}

/// Compute per-constellation Flash EPO set caps that satisfy both per-constellation retention
/// caps (`[56, 56, 28, 12]`) and LC76G's shared 4 KiB sector budget (`<= 58` sectors / 232 KiB).
pub fn plan_flash_epo_set_caps(avail_sets: [u16; 4], svs_per_set: [u16; 4]) -> [u16; 4] {
    let mut caps = [0u16; 4];
    for i in 0..4 {
        caps[i] = avail_sets[i].min(FLASH_EPO_MAX_SETS[i]);
    }
    let total_sectors = |c: &[u16; 4]| -> u16 {
        flash_epo_sectors_for(c[0], svs_per_set[0], false)
            + flash_epo_sectors_for(c[1], svs_per_set[1], false)
            + flash_epo_sectors_for(c[2], svs_per_set[2], true)
            + flash_epo_sectors_for(c[3], svs_per_set[3], true)
    };
    while total_sectors(&caps) > FLASH_EPO_MAX_TOTAL_SECTORS && (caps[0] > 4 || caps[1] > 4) {
        if caps[0] >= caps[1] && caps[0] > 4 {
            caps[0] -= 1;
        } else if caps[1] > 4 {
            caps[1] -= 1;
        }
    }
    while total_sectors(&caps) > FLASH_EPO_MAX_TOTAL_SECTORS && (caps[2] > 4 || caps[3] > 4) {
        if caps[2] >= caps[3] && caps[2] > 4 {
            caps[2] -= 1;
        } else if caps[3] > 4 {
            caps[3] -= 1;
        }
    }
    caps
}

/// Closed-loop check comparing `$PAIR470` set counts against sent 6-hour sets,
/// accounting for per-constellation Flash EPO retention caps (14d/14d/7d/3d) and
/// up to 1 leading expired set dropped by the receiver.
pub fn verify_pair470_against_sent(sent_sets: &[u16; 4], readback_sets: &[u16; 4]) -> bool {
    let mut any_sent = false;
    for i in 0..4 {
        if sent_sets[i] == 0 {
            continue;
        }
        any_sent = true;
        let expected = sent_sets[i].min(FLASH_EPO_MAX_SETS[i]);
        let min_acceptable = expected.saturating_sub(1).max(1);
        if readback_sets[i] < min_acceptable {
            return false;
        }
    }
    any_sent
}
