//! Cooperative yielding GPZ -> GPSL0 v3 (`version = 2, model_id = 22`) day-rollover compactor.
//!
//! Streams Pass 2 through a caller-owned 4 KiB `.bss` staging buffer (`StageSink`) to cut NOR flash
//! sector erase amplification by 16x while yielding cooperatively so BLE, IMU, and GNSS remain
//! responsive without exhausting stack or heap.

use gpsl0_core::container::{write_v2_header_and_index, ByteSink, Gpsl0BlockEntry, SliceSink};
use gpsl0_core::error::StreamError;
use gpsl0_core::stream::{QuantumScanner, StreamV3Options, StreamingEncoderV3};

use super::gpz::{format_track_cpath, GpzStreamDecoder};
use super::nor_w25q128::NorError;

pub const COMP_PAY_TMP: &[u8] = b"/_comp.pay\0";
pub const COMP_OUT_TMP: &[u8] = b"/_comp.out\0";
const MAX_COMPACT_BLOCKS: usize = 32;
const YIELD_EVERY_ENCODED_POINTS: u32 = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompactStats {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub n_points: u32,
    pub gpz_bytes: u32,
    pub gpsl0_bytes: u32,
    pub yields: u32,
}

#[allow(async_fn_in_trait)]
pub trait CompactFs {
    fn is_write_locked(&self) -> bool;
    async fn read_chunk(&mut self, path_cstr: &[u8], offset: u32, out: &mut [u8]) -> Result<usize, NorError>;
    async fn with_append_session<R>(
        &mut self,
        path_cstr: &[u8],
        f: impl FnOnce(&mut dyn FnMut(&[u8]) -> Result<(), NorError>) -> R,
    ) -> Result<R, NorError>;
    async fn write_new_bytes(&mut self, path_cstr: &[u8], data: &[u8]) -> Result<(), NorError>;
    async fn remove(&mut self, path_cstr: &[u8]) -> Result<(), NorError>;
    async fn file_size(&mut self, path_cstr: &[u8]) -> Option<u32>;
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
    async fn remove_empty_source(
        &mut self,
        src_cstr: &[u8],
        year: u16,
        month: u8,
        day: u8,
    ) -> Result<(), NorError>;
    async fn yield_now(&mut self);
}

struct StageSink<'a, 'b> {
    buf: &'a mut [u8; 4096],
    len: &'a mut usize,
    flush: &'b mut dyn FnMut(&[u8]) -> Result<(), NorError>,
}

impl StageSink<'_, '_> {
    fn flush_remaining(&mut self) -> Result<(), NorError> {
        if *self.len > 0 {
            (self.flush)(&self.buf[..*self.len])?;
            *self.len = 0;
        }
        Ok(())
    }
}

impl ByteSink for StageSink<'_, '_> {
    type Error = NorError;

    #[inline]
    fn write_byte(&mut self, byte: u8) -> Result<(), Self::Error> {
        if *self.len >= self.buf.len() {
            (self.flush)(&self.buf[..*self.len])?;
            *self.len = 0;
        }
        self.buf[*self.len] = byte;
        *self.len += 1;
        Ok(())
    }

    #[inline]
    fn write_all(&mut self, mut bytes: &[u8]) -> Result<(), Self::Error> {
        while !bytes.is_empty() {
            if *self.len >= self.buf.len() {
                (self.flush)(&self.buf[..*self.len])?;
                *self.len = 0;
            }
            let space = self.buf.len() - *self.len;
            let take = space.min(bytes.len());
            self.buf[*self.len..*self.len + take].copy_from_slice(&bytes[..take]);
            *self.len += take;
            bytes = &bytes[take..];
        }
        Ok(())
    }
}

/// Compact `/YYYY/MM/YYYYMMDD.gpz` into `/YYYY/MM/YYYYMMDD.gpsl0` using caller's `.bss`
/// `StreamingEncoderV3` and 4 KiB staging buffer.
pub async fn compact_gpz_file<F: CompactFs>(
    fs: &mut F,
    encoder: &mut StreamingEncoderV3,
    stage_buf: &mut [u8; 4096],
    year: u16,
    month: u8,
    day: u8,
) -> Result<CompactStats, NorError> {
    if fs.is_write_locked() {
        return Err(NorError::LowBatteryWriteLocked);
    }

    let mut src_buf = [0u8; 32];
    let src_len = format_track_cpath(year, month, day, b"gpz", &mut src_buf);
    let src = &src_buf[..src_len + 1];

    let mut dst_buf = [0u8; 36];
    let dst_len = format_track_cpath(year, month, day, b"gpsl0", &mut dst_buf);
    let dst = &dst_buf[..dst_len + 1];

    if fs.file_size(dst).await.is_some() {
        return Err(NorError::AlreadyExists);
    }

    let gpz_bytes = fs.file_size(src).await.ok_or(NorError::NotFound)?;
    let mut yields: u32 = 0;

    // --- Pass 1: QuantumScanner (stream 256 B chunks) ---
    let mut scanner = QuantumScanner::new();
    let mut decoder = GpzStreamDecoder::new();
    let mut chunk = [0u8; 256];
    let mut offset: u32 = 0;

    loop {
        let n = fs.read_chunk(src, offset, &mut chunk).await?;
        if n == 0 {
            break;
        }
        offset += n as u32;
        for &b in &chunk[..n] {
            if let Some(pt) = decoder.push_byte(b) {
                scanner.push_point(
                    pt.timestamp as i32,
                    pt.latitude_scaled_1e5.saturating_mul(100),
                    pt.longitude_scaled_1e5.saturating_mul(100),
                    pt.altitude_m_scaled_1e1,
                );
            }
        }
        fs.yield_now().await;
        yields += 1;
    }

    let n_points = scanner.n_points();
    if n_points == 0 {
        if gpz_bytes == 0 {
            fs.remove_empty_source(src, year, month, day).await?;
            return Ok(CompactStats {
                year,
                month,
                day,
                n_points: 0,
                gpz_bytes,
                gpsl0_bytes: 0,
                yields,
            });
        }
        return Err(NorError::FsCorrupt(-84));
    }

    // --- Pass 2: StreamingEncoderV3 -> /_comp.pay (4 KiB staged flushes) ---
    if fs.is_write_locked() {
        return Err(NorError::LowBatteryWriteLocked);
    }

    let opts = StreamV3Options::from_scan(&scanner);
    if encoder.reset(opts).is_err() {
        return Err(NorError::FsCorrupt(-22));
    }

    let _ = fs.remove(COMP_PAY_TMP).await;
    let _ = fs.remove(COMP_OUT_TMP).await;
    fs.write_new_bytes(COMP_PAY_TMP, &[]).await?;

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
    decoder.reset();
    offset = 0;

    loop {
        if fs.is_write_locked() {
            let _ = fs.remove(COMP_PAY_TMP).await;
            return Err(NorError::LowBatteryWriteLocked);
        }

        let n = match fs.read_chunk(src, offset, &mut chunk).await {
            Ok(n) => n,
            Err(e) => {
                let _ = fs.remove(COMP_PAY_TMP).await;
                return Err(e);
            }
        };
        if n == 0 {
            break;
        }
        offset += n as u32;

        let mut pos = 0usize;
        while pos < n {
            if fs.is_write_locked() {
                let _ = fs.remove(COMP_PAY_TMP).await;
                return Err(NorError::LowBatteryWriteLocked);
            }

            let session_res = fs
                .with_append_session(COMP_PAY_TMP, |flush| -> Result<(), NorError> {
                    let mut sink = StageSink {
                        buf: stage_buf,
                        len: &mut stage_len,
                        flush,
                    };
                    let mut encoded_in_batch: u32 = 0;
                    while pos < n {
                        let b = chunk[pos];
                        pos += 1;
                        if let Some(pt) = decoder.push_byte(b) {
                            match encoder.push_point(
                                pt.timestamp as i32,
                                pt.latitude_scaled_1e5.saturating_mul(100),
                                pt.longitude_scaled_1e5.saturating_mul(100),
                                pt.altitude_m_scaled_1e1,
                                &mut sink,
                            ) {
                                Ok(Some(entry)) => {
                                    if n_entries >= MAX_COMPACT_BLOCKS {
                                        return Err(NorError::OutOfSpace);
                                    }
                                    entries[n_entries] = entry;
                                    n_entries += 1;
                                }
                                Ok(None) => {}
                                Err(StreamError::Sink(e)) => return Err(e),
                                Err(StreamError::InvalidInput(_)) => {
                                    return Err(NorError::FsCorrupt(-22));
                                }
                            }
                            encoded_in_batch += 1;
                            if encoded_in_batch >= YIELD_EVERY_ENCODED_POINTS {
                                break;
                            }
                        }
                    }
                    Ok(())
                })
                .await;

            match session_res {
                Ok(Ok(())) => {}
                Ok(Err(e)) | Err(e) => {
                    let _ = fs.remove(COMP_PAY_TMP).await;
                    return Err(e);
                }
            }

            if pos < n {
                fs.yield_now().await;
                yields += 1;
            }
        }

        fs.yield_now().await;
        yields += 1;
    }

    let finish_res = fs
        .with_append_session(COMP_PAY_TMP, |flush| -> Result<(), NorError> {
            let mut sink = StageSink {
                buf: stage_buf,
                len: &mut stage_len,
                flush,
            };
            match encoder.finish(&mut sink) {
                Ok(Some(entry)) => {
                    if n_entries >= MAX_COMPACT_BLOCKS {
                        return Err(NorError::OutOfSpace);
                    }
                    entries[n_entries] = entry;
                    n_entries += 1;
                }
                Ok(None) => {}
                Err(StreamError::Sink(e)) => return Err(e),
                Err(StreamError::InvalidInput(_)) => return Err(NorError::FsCorrupt(-22)),
            }
            sink.flush_remaining()
        })
        .await;

    match finish_res {
        Ok(Ok(())) => {}
        Ok(Err(e)) | Err(e) => {
            let _ = fs.remove(COMP_PAY_TMP).await;
            return Err(e);
        }
    }

    // --- Pass 3: Assemble HeaderV2 + BlockIndexV2 + payload -> /_comp.out -> atomic finalize ---
    if fs.is_write_locked() {
        let _ = fs.remove(COMP_PAY_TMP).await;
        return Err(NorError::LowBatteryWriteLocked);
    }

    let mut hdr = encoder.make_header(&entries[..n_entries]);
    let mut hdr_buf = [0u8; 832];
    let mut hdr_sink = SliceSink::new(&mut hdr_buf);
    if write_v2_header_and_index(&mut hdr, &entries[..n_entries], &mut hdr_sink).is_err() {
        let _ = fs.remove(COMP_PAY_TMP).await;
        return Err(NorError::OutOfSpace);
    }

    if let Err(e) = fs.write_new_bytes(COMP_OUT_TMP, hdr_sink.written()).await {
        let _ = fs.remove(COMP_PAY_TMP).await;
        let _ = fs.remove(COMP_OUT_TMP).await;
        return Err(e);
    }

    let mut pay_off: u32 = 0;
    loop {
        if fs.is_write_locked() {
            let _ = fs.remove(COMP_PAY_TMP).await;
            let _ = fs.remove(COMP_OUT_TMP).await;
            return Err(NorError::LowBatteryWriteLocked);
        }

        let n = match fs.read_chunk(COMP_PAY_TMP, pay_off, stage_buf).await {
            Ok(n) => n,
            Err(e) => {
                let _ = fs.remove(COMP_PAY_TMP).await;
                let _ = fs.remove(COMP_OUT_TMP).await;
                return Err(e);
            }
        };
        if n == 0 {
            break;
        }
        pay_off += n as u32;
        let append_res = fs
            .with_append_session(COMP_OUT_TMP, |flush| flush(&stage_buf[..n]))
            .await;
        match append_res {
            Ok(Ok(())) => {}
            Ok(Err(e)) | Err(e) => {
                let _ = fs.remove(COMP_PAY_TMP).await;
                let _ = fs.remove(COMP_OUT_TMP).await;
                return Err(e);
            }
        }
        fs.yield_now().await;
        yields += 1;
    }

    let gpsl0_bytes = hdr_sink.written().len() as u32 + pay_off;

    if let Err(e) = fs
        .finalize_compaction(src, dst, COMP_OUT_TMP, COMP_PAY_TMP, year, month, day)
        .await
    {
        let _ = fs.remove(COMP_PAY_TMP).await;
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
    })
}
