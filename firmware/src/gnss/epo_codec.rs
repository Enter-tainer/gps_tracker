//! Lossless EPOC v1 block codec for LC76G(PA) 72-byte MTK EPO bundles.
//!
//! Pure `#![no_std]`, zero-heap streaming decoder designed for BLE-to-LittleFS
//! ingestion on nRF52840 (~14 KiB `.bss` state).
//!
//! Wire format (`EPOC v1`):
//! - 12 B Stream Header: `"EPC1"` + `ver(1)` + `flags(0)` + `max_block_recs(u16 LE)` + `expected_raw_bytes(u32 LE)`
//! - Sequence of blocks until `emitted_raw_bytes == expected_raw_bytes`:
//!   - 6 B Block Header: `constellation_id(1)` + `block_flags(1)` + `plain_len(u16 LE)` + `comp_len(u16 LE)`
//!   - `comp_len` B payload (raw or standard LZ4 block) decoding to `plain_len` B:
//!     `[num_sets:u8]` + `[gps_hour:u32 LE, rec_count:u8, svids:[u8; rec_count]] * num_sets`
//!     + 64-byte lane-transposed per-SVID XOR deltas (`plain[hdr_len + lane * M + r]`)
//! - 4 B Stream Trailer: IEEE CRC-32 (`u32 LE`) over all reconstructed 72-byte MTK records.

#![allow(dead_code)]

use super::epo_frame::{EPO_RECORD_BYTES, EpoConstellation, MAX_EPO_BUNDLE_BYTES};

pub const EPOC_MAGIC: [u8; 4] = *b"EPC1";
pub const EPOC_VERSION: u8 = 1;
pub const EPOC_STREAM_HEADER_LEN: usize = 12;
pub const EPOC_BLOCK_HEADER_LEN: usize = 6;
pub const EPOC_TRAILER_LEN: usize = 4;

pub const EPOC_MAX_BLOCK_RECORDS: usize = 64;
/// Worst case: 1 + 64*(4+1+1) header (385 B) + 64*64 transposed body (4096 B) = 4481 B <= 4608 B.
pub const EPOC_BUF_BYTES: usize = 4608;
const EPO_BODY_BYTES: usize = 64;
const EPO_BODY_WORDS: usize = 16;

pub const BLOCK_FLAG_LZ4: u8 = 0x01;
pub const BLOCK_FLAG_RESET_PREV: u8 = 0x02;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EpocError {
    BadMagic,
    UnsupportedVersion,
    InvalidHeader,
    InvalidBlockHeader,
    InvalidBlockBody,
    InvalidSvid,
    SizeMismatch,
    Lz4Corrupt,
    CrcMismatch,
    TrailingData,
    IncompleteStream,
    UnconsumedRecords,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DecodeState {
    StreamHeader {
        filled: usize,
    },
    BlockHeader {
        filled: usize,
    },
    BlockPayload {
        constellation: u8,
        block_flags: u8,
        plain_len: usize,
        comp_len: usize,
        filled: usize,
    },
    Trailer {
        filled: usize,
    },
    Done,
}

/// Map `(constellation_id, svid)` -> predictor slot `0..64`.
#[inline]
pub const fn slot_of(constellation_id: u8, svid: u8) -> Option<usize> {
    match constellation_id {
        0 => {
            if svid >= 1 && svid <= 32 {
                Some((svid - 1) as usize)
            } else {
                None
            }
        }
        1 => {
            if svid >= 65 && svid <= 88 {
                Some((svid - 65) as usize)
            } else {
                None
            }
        }
        2 => {
            if svid >= 101 && svid <= 136 {
                Some((svid - 101) as usize)
            } else {
                None
            }
        }
        3 => {
            if svid >= 190 && svid <= 253 {
                Some((svid - 190) as usize)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Standard IEEE 802.3 CRC-32 (`0xEDB88320` reflected).
#[inline]
pub fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    crc = !crc;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Decompress a standard raw LZ4 block (`src`) into `dst[..expected_len]`.
pub fn lz4_decompress_block(src: &[u8], dst: &mut [u8]) -> Result<usize, EpocError> {
    let mut sp = 0usize;
    let mut dp = 0usize;
    let src_len = src.len();
    let dst_len = dst.len();

    while sp < src_len {
        let token = src[sp];
        sp += 1;

        let mut lit_len = (token >> 4) as usize;
        if lit_len == 15 {
            loop {
                if sp >= src_len {
                    return Err(EpocError::Lz4Corrupt);
                }
                let ext = src[sp] as usize;
                sp += 1;
                lit_len = lit_len.checked_add(ext).ok_or(EpocError::Lz4Corrupt)?;
                if ext != 255 {
                    break;
                }
            }
        }

        if sp + lit_len > src_len || dp + lit_len > dst_len {
            return Err(EpocError::Lz4Corrupt);
        }
        dst[dp..dp + lit_len].copy_from_slice(&src[sp..sp + lit_len]);
        sp += lit_len;
        dp += lit_len;

        if sp >= src_len {
            break;
        }
        if sp + 2 > src_len {
            return Err(EpocError::Lz4Corrupt);
        }
        let offset = u16::from_le_bytes([src[sp], src[sp + 1]]) as usize;
        sp += 2;
        if offset == 0 || offset > dp {
            return Err(EpocError::Lz4Corrupt);
        }

        let mut match_len = ((token & 0x0F) as usize) + 4;
        if (token & 0x0F) == 15 {
            loop {
                if sp >= src_len {
                    return Err(EpocError::Lz4Corrupt);
                }
                let ext = src[sp] as usize;
                sp += 1;
                match_len = match_len.checked_add(ext).ok_or(EpocError::Lz4Corrupt)?;
                if ext != 255 {
                    break;
                }
            }
        }

        if dp + match_len > dst_len {
            return Err(EpocError::Lz4Corrupt);
        }
        for _ in 0..match_len {
            dst[dp] = dst[dp - offset];
            dp += 1;
        }
    }

    if dp != dst_len {
        return Err(EpocError::Lz4Corrupt);
    }
    Ok(dp)
}

pub struct EpocV1Decoder {
    state: DecodeState,
    hdr_buf: [u8; EPOC_STREAM_HEADER_LEN],
    max_block_records: usize,
    expected_raw_bytes: u32,
    planned_raw_bytes: u32,
    emitted_raw_bytes: u32,
    active_constellation: Option<u8>,
    prev_valid: [bool; EPOC_MAX_BLOCK_RECORDS],
    prev_body: [[u8; EPO_BODY_BYTES]; EPOC_MAX_BLOCK_RECORDS],
    comp_buf: [u8; EPOC_BUF_BYTES],
    plain_buf: [u8; EPOC_BUF_BYTES],
    rec_meta: [(u32, u8); EPOC_MAX_BLOCK_RECORDS],
    block_constellation: u8,
    delta_start: usize,
    emit_idx: usize,
    emit_count: usize,
    crc32: u32,
}

impl Default for EpocV1Decoder {
    fn default() -> Self {
        Self::new()
    }
}

impl EpocV1Decoder {
    pub const fn new() -> Self {
        Self {
            state: DecodeState::StreamHeader { filled: 0 },
            hdr_buf: [0; EPOC_STREAM_HEADER_LEN],
            max_block_records: EPOC_MAX_BLOCK_RECORDS,
            expected_raw_bytes: 0,
            planned_raw_bytes: 0,
            emitted_raw_bytes: 0,
            active_constellation: None,
            prev_valid: [false; EPOC_MAX_BLOCK_RECORDS],
            prev_body: [[0; EPO_BODY_BYTES]; EPOC_MAX_BLOCK_RECORDS],
            comp_buf: [0; EPOC_BUF_BYTES],
            plain_buf: [0; EPOC_BUF_BYTES],
            rec_meta: [(0, 0); EPOC_MAX_BLOCK_RECORDS],
            block_constellation: 0,
            delta_start: 0,
            emit_idx: 0,
            emit_count: 0,
            crc32: 0,
        }
    }

    pub fn reset(&mut self, expected_raw_bytes: u32) {
        self.state = DecodeState::StreamHeader { filled: 0 };
        self.max_block_records = EPOC_MAX_BLOCK_RECORDS;
        self.expected_raw_bytes = expected_raw_bytes;
        self.planned_raw_bytes = 0;
        self.emitted_raw_bytes = 0;
        self.active_constellation = None;
        self.prev_valid = [false; EPOC_MAX_BLOCK_RECORDS];
        self.block_constellation = 0;
        self.delta_start = 0;
        self.emit_idx = 0;
        self.emit_count = 0;
        self.crc32 = 0;
    }

    pub fn emitted_raw_bytes(&self) -> u32 {
        self.emitted_raw_bytes
    }

    fn reset_predictors(&mut self) {
        self.prev_valid = [false; EPOC_MAX_BLOCK_RECORDS];
    }

    /// Feed input bytes until either all `input` is consumed OR one full block is decoded
    /// and ready to stream out via `next_record()`.
    ///
    /// Returns `(bytes_consumed_from_input, records_ready_in_block)`.
    pub fn feed_until_block(&mut self, input: &[u8]) -> Result<(usize, usize), EpocError> {
        if self.emit_idx < self.emit_count {
            return Err(EpocError::UnconsumedRecords);
        }

        let mut pos = 0usize;
        while pos < input.len() {
            match self.state {
                DecodeState::StreamHeader { filled } => {
                    let take = (EPOC_STREAM_HEADER_LEN - filled).min(input.len() - pos);
                    self.hdr_buf[filled..filled + take].copy_from_slice(&input[pos..pos + take]);
                    pos += take;
                    let new_filled = filled + take;
                    if new_filled < EPOC_STREAM_HEADER_LEN {
                        self.state = DecodeState::StreamHeader { filled: new_filled };
                    } else {
                        if self.hdr_buf[0..4] != EPOC_MAGIC {
                            return Err(EpocError::BadMagic);
                        }
                        if self.hdr_buf[4] != EPOC_VERSION {
                            return Err(EpocError::UnsupportedVersion);
                        }
                        if self.hdr_buf[5] != 0 {
                            return Err(EpocError::InvalidHeader);
                        }
                        let max_recs =
                            u16::from_le_bytes([self.hdr_buf[6], self.hdr_buf[7]]) as usize;
                        if max_recs == 0 || max_recs > EPOC_MAX_BLOCK_RECORDS {
                            return Err(EpocError::InvalidHeader);
                        }
                        let stream_raw_bytes = u32::from_le_bytes([
                            self.hdr_buf[8],
                            self.hdr_buf[9],
                            self.hdr_buf[10],
                            self.hdr_buf[11],
                        ]);
                        if stream_raw_bytes == 0
                            || stream_raw_bytes > MAX_EPO_BUNDLE_BYTES
                            || !stream_raw_bytes.is_multiple_of(EPO_RECORD_BYTES as u32)
                        {
                            return Err(EpocError::InvalidHeader);
                        }
                        if self.expected_raw_bytes > 0
                            && stream_raw_bytes != self.expected_raw_bytes
                        {
                            return Err(EpocError::SizeMismatch);
                        }
                        self.max_block_records = max_recs;
                        self.expected_raw_bytes = stream_raw_bytes;
                        self.state = DecodeState::BlockHeader { filled: 0 };
                    }
                }
                DecodeState::BlockHeader { filled } => {
                    let take = (EPOC_BLOCK_HEADER_LEN - filled).min(input.len() - pos);
                    self.hdr_buf[filled..filled + take].copy_from_slice(&input[pos..pos + take]);
                    pos += take;
                    let new_filled = filled + take;
                    if new_filled < EPOC_BLOCK_HEADER_LEN {
                        self.state = DecodeState::BlockHeader { filled: new_filled };
                    } else {
                        let constellation = self.hdr_buf[0];
                        let block_flags = self.hdr_buf[1];
                        let plain_len =
                            u16::from_le_bytes([self.hdr_buf[2], self.hdr_buf[3]]) as usize;
                        let comp_len =
                            u16::from_le_bytes([self.hdr_buf[4], self.hdr_buf[5]]) as usize;
                        if EpoConstellation::from_pair470_system_id(constellation).is_none()
                            || (block_flags & !(BLOCK_FLAG_LZ4 | BLOCK_FLAG_RESET_PREV)) != 0
                            || plain_len == 0
                            || plain_len > EPOC_BUF_BYTES
                            || comp_len == 0
                            || comp_len > EPOC_BUF_BYTES
                            || ((block_flags & BLOCK_FLAG_LZ4) == 0 && comp_len != plain_len)
                        {
                            return Err(EpocError::InvalidBlockHeader);
                        }
                        self.state = DecodeState::BlockPayload {
                            constellation,
                            block_flags,
                            plain_len,
                            comp_len,
                            filled: 0,
                        };
                    }
                }
                DecodeState::BlockPayload {
                    constellation,
                    block_flags,
                    plain_len,
                    comp_len,
                    filled,
                } => {
                    let take = (comp_len - filled).min(input.len() - pos);
                    self.comp_buf[filled..filled + take].copy_from_slice(&input[pos..pos + take]);
                    pos += take;
                    let new_filled = filled + take;
                    if new_filled < comp_len {
                        self.state = DecodeState::BlockPayload {
                            constellation,
                            block_flags,
                            plain_len,
                            comp_len,
                            filled: new_filled,
                        };
                    } else {
                        let m = self.prepare_decoded_block(
                            constellation,
                            block_flags,
                            plain_len,
                            comp_len,
                        )?;
                        let next_planned = self
                            .planned_raw_bytes
                            .checked_add((m as u32) * (EPO_RECORD_BYTES as u32))
                            .ok_or(EpocError::SizeMismatch)?;
                        if next_planned > self.expected_raw_bytes {
                            return Err(EpocError::SizeMismatch);
                        }
                        self.planned_raw_bytes = next_planned;
                        self.state = if next_planned == self.expected_raw_bytes {
                            DecodeState::Trailer { filled: 0 }
                        } else {
                            DecodeState::BlockHeader { filled: 0 }
                        };
                        return Ok((pos, m));
                    }
                }
                DecodeState::Trailer { filled } => {
                    let take = (EPOC_TRAILER_LEN - filled).min(input.len() - pos);
                    self.hdr_buf[filled..filled + take].copy_from_slice(&input[pos..pos + take]);
                    pos += take;
                    let new_filled = filled + take;
                    if new_filled < EPOC_TRAILER_LEN {
                        self.state = DecodeState::Trailer { filled: new_filled };
                    } else {
                        let stored_crc = u32::from_le_bytes([
                            self.hdr_buf[0],
                            self.hdr_buf[1],
                            self.hdr_buf[2],
                            self.hdr_buf[3],
                        ]);
                        if stored_crc != self.crc32 {
                            return Err(EpocError::CrcMismatch);
                        }
                        self.state = DecodeState::Done;
                    }
                }
                DecodeState::Done => {
                    return Err(EpocError::TrailingData);
                }
            }
        }

        Ok((pos, 0))
    }

    fn prepare_decoded_block(
        &mut self,
        constellation: u8,
        block_flags: u8,
        plain_len: usize,
        comp_len: usize,
    ) -> Result<usize, EpocError> {
        if self.active_constellation != Some(constellation)
            || (block_flags & BLOCK_FLAG_RESET_PREV) != 0
        {
            self.reset_predictors();
            self.active_constellation = Some(constellation);
        }

        if (block_flags & BLOCK_FLAG_LZ4) != 0 {
            lz4_decompress_block(&self.comp_buf[..comp_len], &mut self.plain_buf[..plain_len])?;
        } else {
            self.plain_buf[..plain_len].copy_from_slice(&self.comp_buf[..plain_len]);
        }

        let plain = &self.plain_buf[..plain_len];
        let num_sets = plain[0] as usize;
        if num_sets == 0 {
            return Err(EpocError::InvalidBlockBody);
        }

        let mut cursor = 1usize;
        let mut total_recs = 0usize;
        for _ in 0..num_sets {
            if cursor + 5 > plain_len {
                return Err(EpocError::InvalidBlockBody);
            }
            let gps_hour = u32::from_le_bytes([
                plain[cursor],
                plain[cursor + 1],
                plain[cursor + 2],
                plain[cursor + 3],
            ]);
            cursor += 4;
            if (gps_hour & 0xFF00_0000) != 0 {
                return Err(EpocError::InvalidBlockBody);
            }
            let rec_count = plain[cursor] as usize;
            cursor += 1;
            if rec_count == 0
                || total_recs + rec_count > self.max_block_records
                || cursor + rec_count > plain_len
            {
                return Err(EpocError::InvalidBlockBody);
            }
            for &svid in &plain[cursor..cursor + rec_count] {
                if slot_of(constellation, svid).is_none() {
                    return Err(EpocError::InvalidSvid);
                }
                self.rec_meta[total_recs] = (gps_hour, svid);
                total_recs += 1;
            }
            cursor += rec_count;
        }

        if total_recs == 0 || cursor + total_recs * EPO_BODY_BYTES != plain_len {
            return Err(EpocError::InvalidBlockBody);
        }

        self.block_constellation = constellation;
        self.delta_start = cursor;
        self.emit_idx = 0;
        self.emit_count = total_recs;
        Ok(total_recs)
    }

    /// Reconstruct the next 72-byte MTK EPO record from the currently decoded block.
    pub fn next_record(&mut self, out: &mut [u8; EPO_RECORD_BYTES]) -> Result<bool, EpocError> {
        if self.emit_idx >= self.emit_count {
            return Ok(false);
        }
        let r = self.emit_idx;
        let m = self.emit_count;
        let (gps_hour, svid) = self.rec_meta[r];
        let slot = slot_of(self.block_constellation, svid).ok_or(EpocError::InvalidSvid)?;

        let w0 = ((svid as u32) << 24) | (gps_hour & 0x00FF_FFFF);
        out[0..4].copy_from_slice(&w0.to_le_bytes());

        let has_prev = self.prev_valid[slot];
        for b in 0..EPO_BODY_BYTES {
            let delta = self.plain_buf[self.delta_start + b * m + r];
            let val = if has_prev {
                self.prev_body[slot][b] ^ delta
            } else {
                delta
            };
            self.prev_body[slot][b] = val;
            out[4 + b] = val;
        }
        self.prev_valid[slot] = true;

        let mut xor = w0;
        for w_idx in 0..EPO_BODY_WORDS {
            let off = 4 + w_idx * 4;
            xor ^= u32::from_le_bytes([out[off], out[off + 1], out[off + 2], out[off + 3]]);
        }
        out[68..72].copy_from_slice(&xor.to_le_bytes());

        self.crc32 = crc32_update(self.crc32, out);
        self.emitted_raw_bytes = self
            .emitted_raw_bytes
            .saturating_add(EPO_RECORD_BYTES as u32);
        self.emit_idx += 1;
        Ok(true)
    }

    pub fn finish(&self) -> Result<u32, EpocError> {
        if self.emit_idx < self.emit_count {
            return Err(EpocError::UnconsumedRecords);
        }
        if !matches!(self.state, DecodeState::Done)
            || self.emitted_raw_bytes != self.expected_raw_bytes
        {
            return Err(EpocError::IncompleteStream);
        }
        Ok(self.emitted_raw_bytes)
    }
}
