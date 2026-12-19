//! Cooperative yielding GPZ -> GPSL0 v3 (`version = 2, model_id = 22`) compactor.
//!
//! Single-pass streaming encoder for GPZ v1 (`1e-5 deg` coordinates, `coord_quantum = 100` exact)
//! using caller-owned `.bss` read & staging buffers so BLE, IMU, and GNSS remain responsive
//! without heap allocation or stack bloat.
//!
//! Fast paths:
//! - Small on-demand snapshots (`<= 4 KiB` compressed, covering `.gpz` tracks up to ~32 KiB)
//!   assemble directly into the caller's RAM buffer with **zero flash writes and zero erases**.
//! - Small disk compactions (`<= 4 KiB` compressed) write the final header + payload in one
//!   `write_new_bytes` call without touching `/_comp.pay`.
//! - Large tracks spill payload to `/_comp.pay` only when the 4 KiB staging buffer fills,
//!   and combine header + first payload chunk when assembling the output.

use gpsl0_core::container::{
    ByteSink, Gpsl0BlockEntry, SliceOverflow, SliceSink, write_v2_header_and_index,
};
use gpsl0_core::error::StreamError;
use gpsl0_core::pred::round_div_half_up_pos;
use gpsl0_core::stream::{StreamV3Options, StreamingEncoderV3};

use super::gpz::{GpzStreamDecoder, format_track_cpath};
use super::nor_w25q128::NorError;

pub const COMP_PAY_TMP: &[u8] = b"/_comp.pay\0";
pub const COMP_OUT_TMP: &[u8] = b"/_comp.out\0";
pub const COMP_DL_TMP: &[u8] = b"/_dl.gl0\0";
pub const ON_DEMAND_MIN_GPZ_BYTES: u32 = 2048;
pub const ON_DEMAND_MIN_FREE_BYTES: u32 = 64 * 1024;
const MAX_COMPACT_BLOCKS: usize = 32;
const YIELD_EVERY_ENCODED_POINTS: u32 = 24;
/// Spillover tail buffer for exact 4 KiB LittleFS-block-aligned payload flushes
/// (worst-case bytes from one point + finish is <= 35 B; 64 B leaves generous margin).
const STAGE_OVERFLOW_CAP: usize = 64;

struct AlignedStageSink<'a> {
    buf: &'a mut [u8],
    len: &'a mut usize,
    overflow: &'a mut [u8; STAGE_OVERFLOW_CAP],
    overflow_len: &'a mut usize,
}

impl ByteSink for AlignedStageSink<'_> {
    type Error = SliceOverflow;

    #[inline]
    fn write_byte(&mut self, byte: u8) -> Result<(), Self::Error> {
        if *self.len < self.buf.len() {
            self.buf[*self.len] = byte;
            *self.len += 1;
            Ok(())
        } else if *self.overflow_len < self.overflow.len() {
            self.overflow[*self.overflow_len] = byte;
            *self.overflow_len += 1;
            Ok(())
        } else {
            Err(SliceOverflow)
        }
    }

    #[inline]
    fn write_all(&mut self, bytes: &[u8]) -> Result<(), Self::Error> {
        let mut rem = bytes;
        if *self.len < self.buf.len() {
            let take = (self.buf.len() - *self.len).min(rem.len());
            self.buf[*self.len..*self.len + take].copy_from_slice(&rem[..take]);
            *self.len += take;
            rem = &rem[take..];
        }
        if !rem.is_empty() {
            let end = *self.overflow_len + rem.len();
            if end > self.overflow.len() {
                return Err(SliceOverflow);
            }
            self.overflow[*self.overflow_len..end].copy_from_slice(rem);
            *self.overflow_len = end;
        }
        Ok(())
    }
}

#[inline]
pub const fn required_free_bytes_for_snapshot(snapshot_len: u32) -> u32 {
    let half = snapshot_len / 2;
    if half > ON_DEMAND_MIN_FREE_BYTES {
        half
    } else {
        ON_DEMAND_MIN_FREE_BYTES
    }
}

#[inline]
pub const fn should_compact_on_demand(
    is_gpz: bool,
    low_battery: bool,
    snapshot_len: u32,
    free_bytes: Option<u32>,
) -> bool {
    if !is_gpz || low_battery || snapshot_len < ON_DEMAND_MIN_GPZ_BYTES {
        return false;
    }
    match free_bytes {
        Some(free) => free >= required_free_bytes_for_snapshot(snapshot_len),
        None => true,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompactStats {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub n_points: u32,
    pub gpz_bytes: u32,
    pub gpsl0_bytes: u32,
    pub yields: u32,
    /// `true` when the entire compressed GPSL0 stream was placed directly into the caller's
    /// RAM buffer without touching flash/SD output files.
    pub in_ram: bool,
}

#[allow(async_fn_in_trait)]
pub trait CompactFs {
    async fn read_chunk(
        &mut self,
        path_cstr: &[u8],
        offset: u32,
        out: &mut [u8],
    ) -> Result<usize, NorError>;
    async fn with_append_session<R>(
        &mut self,
        path_cstr: &[u8],
        f: impl FnOnce(&mut dyn FnMut(&[u8]) -> Result<(), NorError>) -> R,
    ) -> Result<R, NorError>;
    async fn write_new_bytes(&mut self, path_cstr: &[u8], data: &[u8]) -> Result<(), NorError>;
    async fn remove(&mut self, path_cstr: &[u8]) -> Result<(), NorError>;
    async fn file_size(&mut self, path_cstr: &[u8]) -> Option<u32>;
    #[allow(clippy::too_many_arguments)]
    async fn finalize_compaction(
        &mut self,
        src_cstr: &[u8],
        dst_cstr: &[u8],
        tmp_out_cstr: &[u8],
        tmp_pay_cstr: &[u8],
        year: u16,
        month: u8,
        day: u8,
    ) -> Result<(), NorError>;
    async fn finalize_snapshot(
        &mut self,
        tmp_out_cstr: &[u8],
        dst_tmp_cstr: &[u8],
        tmp_pay_cstr: &[u8],
    ) -> Result<(), NorError>;
    async fn remove_empty_source(
        &mut self,
        src_cstr: &[u8],
        year: u16,
        month: u8,
        day: u8,
    ) -> Result<(), NorError>;
    async fn yield_now(&mut self);
}

enum PrefixEncodeOutcome {
    Empty,
    Encoded {
        n_points: u32,
        gpsl0_bytes: u32,
        yields: u32,
        in_ram: bool,
    },
}

async fn flush_stage_to_pay<F: CompactFs>(
    fs: &mut F,
    spilled: &mut bool,
    data: &[u8],
) -> Result<(), NorError> {
    if data.is_empty() {
        return Ok(());
    }
    if !*spilled {
        fs.write_new_bytes(COMP_PAY_TMP, data).await?;
        *spilled = true;
        Ok(())
    } else {
        let res = fs
            .with_append_session(COMP_PAY_TMP, |flush| flush(data))
            .await;
        match res {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) | Err(e) => Err(e),
        }
    }
}

/// Encode a frozen `[0, snapshot_len)` prefix of GPZ v1 `src` in a single read pass.
///
/// - When `ram_out` is `Some` and the finished GPSL0 file fits in `<= 4096 B`, writes directly
///   into `ram_out` without creating any temporary or output files on storage (`in_ram = true`).
/// - Otherwise writes the assembled GPSL0 file to `out_cstr` (`COMP_OUT_TMP` for atomic
///   day-rollover compaction, or `dst_tmp_cstr` directly for on-demand snapshots).
#[allow(clippy::too_many_arguments)]
async fn encode_gpz_prefix<F: CompactFs>(
    fs: &mut F,
    encoder: &mut StreamingEncoderV3,
    read_buf: &mut [u8],
    stage_buf: &mut [u8],
    allow_ram_stage: bool,
    out_cstr: &[u8],
    src: &[u8],
    snapshot_len: u32,
) -> Result<(PrefixEncodeOutcome, bool), NorError> {
    if snapshot_len == 0 {
        return Ok((PrefixEncodeOutcome::Empty, false));
    }

    let mut yields: u32 = 0;

    // Single-pass GPZ v1 streaming encode: GPZ v1 stores 1e-5 deg coordinates, so
    // `coord_quantum = 100` (`coord_exact = true`) is guaranteed exact without a pre-scan pass.
    if encoder.reset(StreamV3Options::for_gpz_v1()).is_err() {
        return Err(NorError::FsCorrupt(-22));
    }

    let mut entries = [Gpsl0BlockEntry {
        start_ts: 0,
        end_ts: 0,
        point_count: 0,
        byte_offset: 0,
        byte_length: 0,
        crc32: 0,
    }; MAX_COMPACT_BLOCKS];
    let mut n_entries: usize = 0;

    let mut stage_len: usize = 0;
    let mut overflow = [0u8; STAGE_OVERFLOW_CAP];
    let mut overflow_len: usize = 0;
    let mut spilled = false;
    let mut decoder = GpzStreamDecoder::new();
    let mut offset: u32 = 0;
    let chunk_cap = read_buf.len().max(1);

    while offset < snapshot_len {
        let remaining = (snapshot_len - offset) as usize;
        let to_read = remaining.min(chunk_cap);
        let n = match fs.read_chunk(src, offset, &mut read_buf[..to_read]).await {
            Ok(n) => n,
            Err(e) => {
                if spilled {
                    let _ = fs.remove(COMP_PAY_TMP).await;
                }
                return Err(e);
            }
        };
        if n == 0 {
            if spilled {
                let _ = fs.remove(COMP_PAY_TMP).await;
            }
            return Err(NorError::Aborted);
        }
        let take = n.min(remaining);
        offset += take as u32;

        let mut pos = 0usize;
        while pos < take {
            // Pure RAM encoding batch (no mutex held, no flash/SD file opened).
            // Stops as soon as `stage_buf` reaches an exact 4096 B block boundary so
            // LittleFS appends align cleanly without CoW rewriting the previous tail block.
            let mut encoded_in_batch: u32 = 0;
            while pos < take
                && encoded_in_batch < YIELD_EVERY_ENCODED_POINTS
                && stage_len < stage_buf.len()
            {
                let b = read_buf[pos];
                pos += 1;
                if let Some(pt) = decoder.push_byte(b) {
                    let alt_q = round_div_half_up_pos(pt.altitude_m_scaled_1e1, 10);
                    let mut sink = AlignedStageSink {
                        buf: stage_buf,
                        len: &mut stage_len,
                        overflow: &mut overflow,
                        overflow_len: &mut overflow_len,
                    };
                    match encoder.push_point_quantized(
                        pt.timestamp as i32,
                        pt.latitude_scaled_1e5,
                        pt.longitude_scaled_1e5,
                        alt_q,
                        &mut sink,
                    ) {
                        Ok(Some(entry)) => {
                            if n_entries >= MAX_COMPACT_BLOCKS {
                                if spilled {
                                    let _ = fs.remove(COMP_PAY_TMP).await;
                                }
                                return Err(NorError::OutOfSpace);
                            }
                            entries[n_entries] = entry;
                            n_entries += 1;
                        }
                        Ok(None) => {}
                        Err(StreamError::Sink(_)) => {
                            if spilled {
                                let _ = fs.remove(COMP_PAY_TMP).await;
                            }
                            return Err(NorError::OutOfSpace);
                        }
                        Err(StreamError::InvalidInput(_)) => {
                            if spilled {
                                let _ = fs.remove(COMP_PAY_TMP).await;
                            }
                            return Err(NorError::FsCorrupt(-22));
                        }
                    }
                    encoded_in_batch += 1;
                }
            }

            if stage_len == stage_buf.len() {
                if let Err(e) = flush_stage_to_pay(fs, &mut spilled, &stage_buf[..]).await {
                    if spilled {
                        let _ = fs.remove(COMP_PAY_TMP).await;
                    }
                    return Err(e);
                }
                stage_buf[..overflow_len].copy_from_slice(&overflow[..overflow_len]);
                stage_len = overflow_len;
                overflow_len = 0;
            }

            if pos < take {
                fs.yield_now().await;
                yields += 1;
            }
        }

        fs.yield_now().await;
        yields += 1;
    }

    let n_points = encoder.total_points();
    if n_points == 0 {
        if spilled {
            let _ = fs.remove(COMP_PAY_TMP).await;
        }
        return Err(NorError::FsCorrupt(-84));
    }

    {
        let mut sink = AlignedStageSink {
            buf: stage_buf,
            len: &mut stage_len,
            overflow: &mut overflow,
            overflow_len: &mut overflow_len,
        };
        match encoder.finish(&mut sink) {
            Ok(Some(entry)) => {
                if n_entries >= MAX_COMPACT_BLOCKS {
                    if spilled {
                        let _ = fs.remove(COMP_PAY_TMP).await;
                    }
                    return Err(NorError::OutOfSpace);
                }
                entries[n_entries] = entry;
                n_entries += 1;
            }
            Ok(None) => {}
            Err(StreamError::Sink(_)) => {
                if spilled {
                    let _ = fs.remove(COMP_PAY_TMP).await;
                }
                return Err(NorError::OutOfSpace);
            }
            Err(StreamError::InvalidInput(_)) => {
                if spilled {
                    let _ = fs.remove(COMP_PAY_TMP).await;
                }
                return Err(NorError::FsCorrupt(-22));
            }
        }
    }

    if stage_len == stage_buf.len() && overflow_len > 0 {
        if let Err(e) = flush_stage_to_pay(fs, &mut spilled, &stage_buf[..]).await {
            if spilled {
                let _ = fs.remove(COMP_PAY_TMP).await;
            }
            return Err(e);
        }
        stage_buf[..overflow_len].copy_from_slice(&overflow[..overflow_len]);
        stage_len = overflow_len;
    }

    // Build HeaderV2 + BlockIndexV2
    let mut hdr = encoder.make_header(&entries[..n_entries]);
    let mut hdr_buf = [0u8; 832];
    let mut hdr_sink = SliceSink::new(&mut hdr_buf);
    if write_v2_header_and_index(&mut hdr, &entries[..n_entries], &mut hdr_sink).is_err() {
        if spilled {
            let _ = fs.remove(COMP_PAY_TMP).await;
        }
        return Err(NorError::OutOfSpace);
    }
    let hdr_bytes = hdr_sink.written();
    let hdr_len = hdr_bytes.len();

    // Fast path A/B: entire GPSL0 stream fits in `stage_buf` without spilling to COMP_PAY_TMP.
    if !spilled && hdr_len + stage_len <= stage_buf.len() {
        let total = hdr_len + stage_len;
        stage_buf.copy_within(0..stage_len, hdr_len);
        stage_buf[..hdr_len].copy_from_slice(hdr_bytes);
        if allow_ram_stage {
            // Leave finished GPSL0 stream in `stage_buf[..total]`: zero storage writes/erases!
            return Ok((
                PrefixEncodeOutcome::Encoded {
                    n_points,
                    gpsl0_bytes: total as u32,
                    yields,
                    in_ram: true,
                },
                false,
            ));
        }
        fs.write_new_bytes(out_cstr, &stage_buf[..total]).await?;
        return Ok((
            PrefixEncodeOutcome::Encoded {
                n_points,
                gpsl0_bytes: total as u32,
                yields,
                in_ram: false,
            },
            false,
        ));
    }

    // Spilled path C: flush trailing payload to COMP_PAY_TMP, then assemble header + payload -> `out_cstr`.
    if stage_len > 0
        && let Err(e) = flush_stage_to_pay(fs, &mut spilled, &stage_buf[..stage_len]).await
    {
        if spilled {
            let _ = fs.remove(COMP_PAY_TMP).await;
        }
        return Err(e);
    }

    // Combine header + first payload chunk into one 4 KiB write to avoid an inline->CTZ promotion erase.
    stage_buf[..hdr_len].copy_from_slice(hdr_bytes);
    let first_n = match fs
        .read_chunk(COMP_PAY_TMP, 0, &mut stage_buf[hdr_len..])
        .await
    {
        Ok(n) => n,
        Err(e) => {
            let _ = fs.remove(COMP_PAY_TMP).await;
            return Err(e);
        }
    };
    if let Err(e) = fs
        .write_new_bytes(out_cstr, &stage_buf[..hdr_len + first_n])
        .await
    {
        let _ = fs.remove(COMP_PAY_TMP).await;
        let _ = fs.remove(out_cstr).await;
        return Err(e);
    }

    let mut pay_off: u32 = first_n as u32;
    if first_n > 0 {
        loop {
            let n = match fs.read_chunk(COMP_PAY_TMP, pay_off, stage_buf).await {
                Ok(n) => n,
                Err(e) => {
                    let _ = fs.remove(COMP_PAY_TMP).await;
                    let _ = fs.remove(out_cstr).await;
                    return Err(e);
                }
            };
            if n == 0 {
                break;
            }
            pay_off += n as u32;
            let append_res = fs
                .with_append_session(out_cstr, |flush| flush(&stage_buf[..n]))
                .await;
            match append_res {
                Ok(Ok(())) => {}
                Ok(Err(e)) | Err(e) => {
                    let _ = fs.remove(COMP_PAY_TMP).await;
                    let _ = fs.remove(out_cstr).await;
                    return Err(e);
                }
            }
            fs.yield_now().await;
            yields += 1;
        }
    }

    let gpsl0_bytes = hdr_len as u32 + pay_off;
    Ok((
        PrefixEncodeOutcome::Encoded {
            n_points,
            gpsl0_bytes,
            yields,
            in_ram: false,
        },
        spilled,
    ))
}

/// Compact `/YYYY/MM/YYYYMMDD.gpz` into `/YYYY/MM/YYYYMMDD.gpsl0` using caller's `.bss`
/// `StreamingEncoderV3`, read buffer, and 4 KiB staging buffer.
#[allow(dead_code)]
pub async fn compact_gpz_file<F: CompactFs>(
    fs: &mut F,
    encoder: &mut StreamingEncoderV3,
    read_buf: &mut [u8],
    stage_buf: &mut [u8],
    year: u16,
    month: u8,
    day: u8,
) -> Result<CompactStats, NorError> {
    compact_gpz_file_with_ext(fs, encoder, read_buf, stage_buf, year, month, day, b"gpsl0").await
}

/// Compact `/YYYY/MM/YYYYMMDD.gpz` into `/YYYY/MM/YYYYMMDD.<dst_ext>` using caller's `.bss`
/// `StreamingEncoderV3`, read buffer, and staging buffer (`gpsl0` on LittleFS v2, 8.3 `gl0` on FAT32 v1).
#[allow(clippy::too_many_arguments)]
pub async fn compact_gpz_file_with_ext<F: CompactFs>(
    fs: &mut F,
    encoder: &mut StreamingEncoderV3,
    read_buf: &mut [u8],
    stage_buf: &mut [u8],
    year: u16,
    month: u8,
    day: u8,
    dst_ext: &[u8],
) -> Result<CompactStats, NorError> {
    let mut src_buf = [0u8; 32];
    let src_len = format_track_cpath(year, month, day, b"gpz", &mut src_buf);
    let src = &src_buf[..src_len + 1];

    let mut dst_buf = [0u8; 36];
    let dst_len = format_track_cpath(year, month, day, dst_ext, &mut dst_buf);
    let dst = &dst_buf[..dst_len + 1];

    if fs.file_size(dst).await.is_some() {
        return Err(NorError::AlreadyExists);
    }

    let gpz_bytes = fs.file_size(src).await.ok_or(NorError::NotFound)?;
    let (outcome, spilled) = encode_gpz_prefix(
        fs,
        encoder,
        read_buf,
        stage_buf,
        false,
        COMP_OUT_TMP,
        src,
        gpz_bytes,
    )
    .await?;
    let (n_points, gpsl0_bytes, yields) = match outcome {
        PrefixEncodeOutcome::Empty => {
            fs.remove_empty_source(src, year, month, day).await?;
            return Ok(CompactStats {
                year,
                month,
                day,
                n_points: 0,
                gpz_bytes,
                gpsl0_bytes: 0,
                yields: 0,
                in_ram: false,
            });
        }
        PrefixEncodeOutcome::Encoded {
            n_points,
            gpsl0_bytes,
            yields,
            ..
        } => (n_points, gpsl0_bytes, yields),
    };

    let pay_cstr = if spilled { COMP_PAY_TMP } else { &[] };
    if let Err(e) = fs
        .finalize_compaction(src, dst, COMP_OUT_TMP, pay_cstr, year, month, day)
        .await
    {
        if spilled {
            let _ = fs.remove(COMP_PAY_TMP).await;
        }
        let _ = fs.remove(COMP_OUT_TMP).await;
        return Err(e);
    }

    Ok(CompactStats {
        year,
        month,
        day,
        n_points,
        gpz_bytes,
        gpsl0_bytes,
        yields,
        in_ram: false,
    })
}

/// Compact a frozen `[0, snapshot_len)` prefix of `src_cstr` for on-demand download.
///
/// When `allow_ram_stage` is `true` and the compressed GPSL0 output fits in `<= 4096 B`,
/// the finished bytes are left directly in `stage_buf[..stats.gpsl0_bytes]` with
/// `stats.in_ram == true` and **zero flash/SD writes or erases**.
/// Otherwise writes the finished GPSL0 file directly to `dst_tmp_cstr`.
#[allow(clippy::too_many_arguments)]
pub async fn compact_gpz_snapshot<F: CompactFs>(
    fs: &mut F,
    encoder: &mut StreamingEncoderV3,
    read_buf: &mut [u8],
    stage_buf: &mut [u8],
    allow_ram_stage: bool,
    src_cstr: &[u8],
    dst_tmp_cstr: &[u8],
    snapshot_len: u32,
    year: u16,
    month: u8,
    day: u8,
) -> Result<CompactStats, NorError> {
    let (outcome, spilled) = encode_gpz_prefix(
        fs,
        encoder,
        read_buf,
        stage_buf,
        allow_ram_stage,
        dst_tmp_cstr,
        src_cstr,
        snapshot_len,
    )
    .await?;
    let (n_points, gpsl0_bytes, yields, in_ram) = match outcome {
        PrefixEncodeOutcome::Empty => return Err(NorError::FsCorrupt(-84)),
        PrefixEncodeOutcome::Encoded {
            n_points,
            gpsl0_bytes,
            yields,
            in_ram,
        } => (n_points, gpsl0_bytes, yields, in_ram),
    };

    if !in_ram {
        let pay_cstr = if spilled { COMP_PAY_TMP } else { &[] };
        if let Err(e) = fs
            .finalize_snapshot(dst_tmp_cstr, dst_tmp_cstr, pay_cstr)
            .await
        {
            if spilled {
                let _ = fs.remove(COMP_PAY_TMP).await;
            }
            let _ = fs.remove(dst_tmp_cstr).await;
            return Err(e);
        }
    }

    Ok(CompactStats {
        year,
        month,
        day,
        n_points,
        gpz_bytes: snapshot_len,
        gpsl0_bytes,
        yields,
        in_ram,
    })
}

/// Convenience wrapper for disk-only snapshot compaction (writes to `dst_tmp_cstr`).
#[allow(dead_code, clippy::too_many_arguments)]
pub async fn compact_gpz_snapshot_to_tmp<F: CompactFs>(
    fs: &mut F,
    encoder: &mut StreamingEncoderV3,
    read_buf: &mut [u8],
    stage_buf: &mut [u8],
    src_cstr: &[u8],
    dst_tmp_cstr: &[u8],
    snapshot_len: u32,
    year: u16,
    month: u8,
    day: u8,
) -> Result<CompactStats, NorError> {
    compact_gpz_snapshot(
        fs,
        encoder,
        read_buf,
        stage_buf,
        false,
        src_cstr,
        dst_tmp_cstr,
        snapshot_len,
        year,
        month,
        day,
    )
    .await
}
