//! Traceveil BLE Protocol v2: 3-byte packet multiplexer over a single GATT NUS channel.
//!
//! Pure `#![no_std]` with zero hardware/Embassy dependencies so firmware,
//! `tools/ble_sim`, and `tools/firmware_sim` share the exact same wire codec
//! and bulk-transfer helpers.
//!
//! Every GATT packet (Host -> Device on NUS `rx`, Device -> Host on NUS `tx`)
//! starts with a 3-byte header:
//!
//! ```text
//! Byte 0: [ch:4 (high)][flags:4 (low)]
//! Byte 1: op  (u8)
//! Byte 2: seq (u8)   // CH_RPC: tx_id (1..=255), CH_BULK_*: xfer_id, CH_TELEM: 0
//! Byte 3..: payload  // exact length comes from the GATT packet boundary
//! ```

#![allow(dead_code)]

use core::cmp;

pub const PROTO_VERSION: u8 = 2;
pub const MUX_HDR_LEN: usize = 3;
pub const MAX_GATT_PAYLOAD: usize = 244;
pub const MAX_MUX_PAYLOAD: usize = MAX_GATT_PAYLOAD - MUX_HDR_LEN; // 241 B

/// Logical channels multiplexed over the single NUS GATT service.
pub const CH_RPC: u8 = 0;
pub const CH_BULK_DOWN: u8 = 1;
pub const CH_BULK_UP: u8 = 2;
pub const CH_TELEM: u8 = 3;

/// Universal frame flags (low nibble of byte 0).
pub const FLAG_FIN: u8 = 0x01;
pub const FLAG_ERR: u8 = 0x02;
pub const FLAG_MORE: u8 = 0x04;
pub const FLAG_RESP: u8 = 0x08;

/// Unified error codes carried in `payload[0]` when `FLAG_ERR` is set.
pub const ERR_INVALID_ARG: u8 = 1;
pub const ERR_NOT_FOUND: u8 = 2;
pub const ERR_BUSY: u8 = 3;
pub const ERR_STORAGE: u8 = 4;
pub const ERR_LOW_BATTERY: u8 = 5;
pub const ERR_OFFSET_MISMATCH: u8 = 6;
pub const ERR_ABORTED: u8 = 7;
pub const ERR_UNSUPPORTED: u8 = 8;
pub const ERR_INTERNAL: u8 = 9;

/// Capability flags reported in `OP_HELLO` response (`u32 LE`).
pub const CAP_BOARD_V2: u32 = 1 << 0;
pub const CAP_LC76G_EPO: u32 = 1 << 1;
pub const CAP_EPOC_V1: u32 = 1 << 2;
pub const CAP_FINDMY: u32 = 1 << 3;
pub const CAP_NMEA_TAP: u32 = 1 << 4;
pub const CAP_GPSL0_DL: u32 = 1 << 5;
pub const CAP_TRACK_PROFILE: u32 = 1 << 6;
pub const CAP_DISPLAY_BRIGHTNESS: u32 = 1 << 7;

/// `CH_RPC` operations.
pub const OP_HELLO: u8 = 0x01;
pub const OP_SET_TELEMETRY: u8 = 0x02;
pub const OP_GET_SYS_INFO: u8 = 0x03;
pub const OP_LIST_DIR: u8 = 0x04;
pub const OP_DELETE_FILE: u8 = 0x05;
pub const OP_GPS_WAKEUP: u8 = 0x06;
pub const OP_GPS_KEEP_ALIVE: u8 = 0x07;
pub const OP_GET_AGNSS_INFO: u8 = 0x08;
pub const OP_WRITE_FINDMY_KEYS: u8 = 0x09;
pub const OP_READ_FINDMY_KEYS: u8 = 0x0A;
pub const OP_GET_FINDMY_STATUS: u8 = 0x0B;
pub const OP_GET_PROFILE: u8 = 0x0C;
pub const OP_SET_PROFILE: u8 = 0x0D;
pub const OP_GET_BRIGHTNESS: u8 = 0x0E;
pub const OP_SET_BRIGHTNESS: u8 = 0x0F;

/// `CH_BULK_DOWN` operations (file download with sliding credit flow control).
pub const DOWN_OPEN: u8 = 0x01;
pub const DOWN_CREDIT: u8 = 0x02;
pub const DOWN_DATA: u8 = 0x03;
pub const DOWN_ABORT: u8 = 0x04;

pub const DOWN_FLAG_PREFER_COMPRESSED: u8 = 0x01;
pub const DOWN_DATA_HDR_LEN: usize = 4; // offset: u32 LE
pub const DOWN_FRAME_OVERHEAD: usize = MUX_HDR_LEN + DOWN_DATA_HDR_LEN; // 7 B
pub const DOWN_MAX_CHUNK_DATA: usize = MAX_GATT_PAYLOAD - DOWN_FRAME_OVERHEAD; // 237 B
pub const DOWN_MAX_CREDIT_BYTES: u32 = 64 * 1024;

/// `CH_BULK_UP` operations (AGNSS / EPO upload with sliding credit flow control).
pub const UP_START: u8 = 0x01;
pub const UP_DATA: u8 = 0x02;
pub const UP_CREDIT: u8 = 0x03;
pub const UP_FINISH: u8 = 0x04;
pub const UP_ABORT: u8 = 0x05;

pub const UP_FLAG_HAS_UTC: u8 = 0x01;
pub const UP_FLAG_HAS_POS: u8 = 0x02;
pub const UP_FLAG_COMPRESSED: u8 = 0x04;
pub const UP_DATA_HDR_LEN: usize = 4; // offset: u32 LE
pub const UP_FRAME_OVERHEAD: usize = MUX_HDR_LEN + UP_DATA_HDR_LEN; // 7 B

/// `CH_TELEM` operations (unsolicited Device -> Host push).
pub const TELEM_SYS_INFO: u8 = 0x01;
pub const TELEM_NMEA: u8 = 0x02;

/// Decoded 3-byte Mux header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameHeader {
    pub ch: u8,
    pub flags: u8,
    pub op: u8,
    pub seq: u8,
}

impl FrameHeader {
    #[inline]
    pub const fn new(ch: u8, flags: u8, op: u8, seq: u8) -> Self {
        Self { ch, flags, op, seq }
    }

    #[inline]
    pub const fn has_flag(&self, flag: u8) -> bool {
        (self.flags & flag) != 0
    }

    #[inline]
    pub const fn to_bytes(self) -> [u8; MUX_HDR_LEN] {
        [
            ((self.ch & 0x0F) << 4) | (self.flags & 0x0F),
            self.op,
            self.seq,
        ]
    }
}

/// Decode one GATT packet into `(header, payload)`.
#[inline]
pub fn decode_frame(pkt: &[u8]) -> Option<(FrameHeader, &[u8])> {
    if pkt.len() < MUX_HDR_LEN {
        return None;
    }
    let hdr = FrameHeader {
        ch: pkt[0] >> 4,
        flags: pkt[0] & 0x0F,
        op: pkt[1],
        seq: pkt[2],
    };
    Some((hdr, &pkt[MUX_HDR_LEN..]))
}

/// Encode a Mux frame into `out`, returning total wire length.
pub fn encode_frame(hdr: FrameHeader, payload: &[u8], out: &mut [u8]) -> Option<usize> {
    let total = MUX_HDR_LEN.checked_add(payload.len())?;
    if total > out.len() {
        return None;
    }
    let h = hdr.to_bytes();
    out[0] = h[0];
    out[1] = h[1];
    out[2] = h[2];
    if !payload.is_empty() {
        out[MUX_HDR_LEN..total].copy_from_slice(payload);
    }
    Some(total)
}

/// Encode an error frame (`FLAG_ERR` set, 1-byte error code payload).
pub fn encode_err_frame(
    ch: u8,
    extra_flags: u8,
    op: u8,
    seq: u8,
    err_code: u8,
    out: &mut [u8],
) -> Option<usize> {
    encode_frame(
        FrameHeader::new(ch, extra_flags | FLAG_ERR, op, seq),
        &[err_code],
        out,
    )
}

/// Encode a `CH_BULK_DOWN` `DOWN_DATA` frame (`[3B hdr][4B offset LE][data...]`).
pub fn encode_down_data_frame(
    xfer_id: u8,
    flags: u8,
    offset: u32,
    data: &[u8],
    out: &mut [u8],
) -> Option<usize> {
    let total = DOWN_FRAME_OVERHEAD.checked_add(data.len())?;
    if total > out.len() {
        return None;
    }
    let h = FrameHeader::new(CH_BULK_DOWN, flags, DOWN_DATA, xfer_id).to_bytes();
    out[0..3].copy_from_slice(&h);
    out[3..7].copy_from_slice(&offset.to_le_bytes());
    if !data.is_empty() {
        out[DOWN_FRAME_OVERHEAD..total].copy_from_slice(data);
    }
    Some(total)
}

/// Parsed `DOWN_OPEN` payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DownOpenReq<'a> {
    pub prefer_compressed: bool,
    pub start_offset: u32,
    pub initial_credit: u32,
    pub path: &'a [u8],
}

pub fn parse_down_open(payload: &[u8]) -> Option<DownOpenReq<'_>> {
    if payload.len() < 9 {
        return None;
    }
    let prefer_compressed = (payload[0] & DOWN_FLAG_PREFER_COMPRESSED) != 0;
    let start_offset = u32::from_le_bytes([payload[1], payload[2], payload[3], payload[4]]);
    let initial_credit = u32::from_le_bytes([payload[5], payload[6], payload[7], payload[8]])
        .min(DOWN_MAX_CREDIT_BYTES);
    let path = &payload[9..];
    if path.is_empty() {
        return None;
    }
    Some(DownOpenReq {
        prefer_compressed,
        start_offset,
        initial_credit,
        path,
    })
}

pub fn parse_down_credit(payload: &[u8]) -> Option<u32> {
    if payload.len() < 4 {
        return None;
    }
    Some(u32::from_le_bytes([
        payload[0], payload[1], payload[2], payload[3],
    ]))
}

/// Parsed `UP_START` payload (26 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UpStartReq {
    pub profile: u8,
    pub flags: u8,
    pub total_bytes: u32,
    pub ref_utc: Option<u64>,
    pub ref_pos: Option<(i32, i32, i32)>,
}

pub fn parse_up_start(payload: &[u8]) -> Option<UpStartReq> {
    if payload.len() < 6 {
        return None;
    }
    let profile = payload[0];
    let flags = payload[1];
    let total_bytes = u32::from_le_bytes([payload[2], payload[3], payload[4], payload[5]]);
    let ref_utc = if (flags & UP_FLAG_HAS_UTC) != 0 {
        if payload.len() < 14 {
            return None;
        }
        Some(u64::from_le_bytes([
            payload[6],
            payload[7],
            payload[8],
            payload[9],
            payload[10],
            payload[11],
            payload[12],
            payload[13],
        ]))
    } else {
        None
    };
    let ref_pos = if (flags & UP_FLAG_HAS_POS) != 0 {
        if payload.len() < 26 {
            return None;
        }
        let lat = i32::from_le_bytes([payload[14], payload[15], payload[16], payload[17]]);
        let lon = i32::from_le_bytes([payload[18], payload[19], payload[20], payload[21]]);
        let alt = i32::from_le_bytes([payload[22], payload[23], payload[24], payload[25]]);
        Some((lat, lon, alt))
    } else {
        None
    };
    Some(UpStartReq {
        profile,
        flags,
        total_bytes,
        ref_utc,
        ref_pos,
    })
}

/// Parsed `UP_DATA` payload (`[offset: u32 LE][bytes...]`).
pub fn parse_up_data(payload: &[u8]) -> Option<(u32, &[u8])> {
    if payload.len() < UP_DATA_HDR_LEN {
        return None;
    }
    let offset = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
    Some((offset, &payload[UP_DATA_HDR_LEN..]))
}

/// Parsed `OP_SET_TELEMETRY` payload (`[interval_ds: u8][nmea_mask: u8][wake_s: u16 LE]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TelemetryReq {
    /// SysInfo push interval in deciseconds (`0` = off, otherwise clamped to `5..=100`).
    pub sysinfo_interval_ds: u8,
    /// NMEA sentence mask (`0` = off).
    pub nmea_mask: u8,
    /// Active GPS wake lease in seconds (`0` = passive mode, never wakes GPS).
    pub nmea_wake_s: u16,
}

pub fn parse_telemetry_req(payload: &[u8]) -> Option<TelemetryReq> {
    if payload.len() < 4 {
        return None;
    }
    let raw_ds = payload[0];
    let sysinfo_interval_ds = if raw_ds == 0 { 0 } else { raw_ds.clamp(5, 100) };
    let nmea_mask = payload[1];
    let nmea_wake_s = u16::from_le_bytes([payload[2], payload[3]]);
    Some(TelemetryReq {
        sysinfo_interval_ds,
        nmea_mask,
        nmea_wake_s,
    })
}

/// Compute effective max GATT payload bytes from `att_mtu`.
#[inline]
pub fn effective_max_gatt_payload(att_mtu: u16) -> usize {
    let mtu_payload = (att_mtu as usize).saturating_sub(3);
    cmp::min(mtu_payload, MAX_GATT_PAYLOAD).max(20)
}

/// Fixed-capacity reassembler for fragmented `CH_RPC` requests (`FLAG_MORE`).
///
/// Only needed when a single RPC request exceeds `ATT_MTU - 6` (e.g., MTU = 23).
pub struct RpcReassembler<const N: usize> {
    active: bool,
    op: u8,
    seq: u8,
    len: usize,
    buf: [u8; N],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReassembleOutcome {
    /// Fragment buffered; waiting for more frames with the same `(op, seq)`.
    NeedMore,
    /// Complete message assembled in `buf[..len]`.
    Complete(usize),
    /// Buffer overflow or mismatched continuation sequence.
    Error(u8),
}

impl<const N: usize> RpcReassembler<N> {
    pub const fn new() -> Self {
        Self {
            active: false,
            op: 0,
            seq: 0,
            len: 0,
            buf: [0u8; N],
        }
    }

    pub fn reset(&mut self) {
        self.active = false;
        self.op = 0;
        self.seq = 0;
        self.len = 0;
    }

    pub fn buffer(&self, len: usize) -> &[u8] {
        &self.buf[..len]
    }

    pub fn push(&mut self, hdr: FrameHeader, payload: &[u8]) -> ReassembleOutcome {
        let more = hdr.has_flag(FLAG_MORE);
        if !self.active {
            if payload.len() > N {
                return ReassembleOutcome::Error(ERR_INVALID_ARG);
            }
            self.buf[..payload.len()].copy_from_slice(payload);
            if !more {
                return ReassembleOutcome::Complete(payload.len());
            }
            self.active = true;
            self.op = hdr.op;
            self.seq = hdr.seq;
            self.len = payload.len();
            return ReassembleOutcome::NeedMore;
        }

        if hdr.op != self.op || hdr.seq != self.seq {
            // New request arrived before previous fragmented request finished:
            // abandon stale partial and handle this new frame cleanly.
            self.reset();
            return self.push(hdr, payload);
        }

        if self.len + payload.len() > N {
            self.reset();
            return ReassembleOutcome::Error(ERR_INVALID_ARG);
        }
        self.buf[self.len..self.len + payload.len()].copy_from_slice(payload);
        self.len += payload.len();
        if more {
            ReassembleOutcome::NeedMore
        } else {
            let total = self.len;
            self.reset();
            ReassembleOutcome::Complete(total)
        }
    }
}

impl<const N: usize> Default for RpcReassembler<N> {
    fn default() -> Self {
        Self::new()
    }
}

/// Pure-Rust sliding-credit download state shared by firmware and `tools/ble_sim`.
#[derive(Clone, Copy, Debug)]
pub struct BulkDownState {
    pub active: bool,
    pub aborted: bool,
    pub xfer_id: u8,
    pub offset: u32,
    pub total_size: u32,
    pub credit: u32,
}

impl BulkDownState {
    pub const fn idle() -> Self {
        Self {
            active: false,
            aborted: false,
            xfer_id: 0,
            offset: 0,
            total_size: 0,
            credit: 0,
        }
    }

    pub fn start(&mut self, xfer_id: u8, start_offset: u32, total_size: u32, init_credit: u32) {
        self.active = true;
        self.aborted = false;
        self.xfer_id = xfer_id;
        self.offset = start_offset.min(total_size);
        self.total_size = total_size;
        self.credit = init_credit.min(DOWN_MAX_CREDIT_BYTES);
    }

    pub fn add_credit(&mut self, xfer_id: u8, add_bytes: u32) -> bool {
        if !self.active || self.aborted || self.xfer_id != xfer_id {
            return false;
        }
        self.credit = self
            .credit
            .saturating_add(add_bytes)
            .min(DOWN_MAX_CREDIT_BYTES);
        true
    }

    pub fn request_abort(&mut self, xfer_id: u8) -> bool {
        if !self.active || (xfer_id != 0 && self.xfer_id != xfer_id) {
            return false;
        }
        self.aborted = true;
        true
    }

    pub fn clear(&mut self) {
        *self = Self::idle();
    }
}

/// Pack one directory entry (`[is_dir:1B][name_len:1B][name][size?:4B]`) into `dst`.
/// Returns `Some(written_len)` if it fits, or `None` if `dst` is too small.
pub fn pack_dir_entry(is_dir: bool, name: &[u8], size: u32, dst: &mut [u8]) -> Option<usize> {
    let name_len = cmp::min(name.len(), u8::MAX as usize);
    let needed = 2 + name_len + if is_dir { 0 } else { 4 };
    if needed > dst.len() {
        return None;
    }
    dst[0] = u8::from(is_dir);
    dst[1] = name_len as u8;
    dst[2..2 + name_len].copy_from_slice(&name[..name_len]);
    if !is_dir {
        dst[2 + name_len..needed].copy_from_slice(&size.to_le_bytes());
    }
    Some(needed)
}
