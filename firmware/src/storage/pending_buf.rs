//! Page-aligned pending write buffer for `board-v2` NOR Flash track logging.
//!
//! Pure `#![no_std]` with zero hardware/Embassy dependencies so `tools/firmware_sim`
//! tests the exact buffering, alignment, tail-compaction, and error-retention logic.

use super::gpz::ENCODER_BUFFER_SIZE;
use super::nor_w25q128::FLASH_PAGE_SIZE;

/// Flush threshold for routine background appends: 4 W25Q128 pages (1 KiB).
pub const V2_PENDING_FLUSH_THRESHOLD: usize = 4 * FLASH_PAGE_SIZE;

/// Total buffer capacity: threshold plus room for one worst-case encoded GPZ record.
pub const V2_PENDING_CAP: usize = V2_PENDING_FLUSH_THRESHOLD + ENCODER_BUFFER_SIZE;

/// Fixed-capacity append buffer that flushes in whole `PAGE` multiples during routine
/// appends (leaving any partial tail buffered for the next flush) and supports full
/// flushes for day rollovers, sleep, directory listings, and file downloads.
pub struct PendingWriteBuf<const THRESHOLD: usize, const CAP: usize, const PAGE: usize> {
    buf: [u8; CAP],
    len: usize,
    ymd: Option<(u16, u8, u8)>,
}

impl<const THRESHOLD: usize, const CAP: usize, const PAGE: usize>
    PendingWriteBuf<THRESHOLD, CAP, PAGE>
{
    pub const fn new() -> Self {
        const {
            assert!(PAGE > 0, "page size must be non-zero");
            assert!(
                THRESHOLD >= PAGE,
                "flush threshold must be at least one page"
            );
            assert!(
                THRESHOLD.is_multiple_of(PAGE),
                "flush threshold must be a multiple of page size"
            );
            assert!(CAP >= THRESHOLD, "capacity must cover flush threshold");
        }
        Self {
            buf: [0u8; CAP],
            len: 0,
            ymd: None,
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub fn ymd(&self) -> Option<(u16, u8, u8)> {
        self.ymd
    }

    #[inline]
    pub fn set_ymd(&mut self, ymd: (u16, u8, u8)) {
        self.ymd = Some(ymd);
    }

    #[inline]
    pub fn remaining_cap(&self) -> usize {
        CAP.saturating_sub(self.len)
    }

    #[inline]
    pub fn clear(&mut self) {
        self.len = 0;
        self.ymd = None;
    }

    /// Append `data` into the buffer, returning `false` without mutating state if it won't fit.
    #[inline]
    pub fn push(&mut self, data: &[u8]) -> bool {
        if data.len() > self.remaining_cap() {
            return false;
        }
        self.buf[self.len..self.len + data.len()].copy_from_slice(data);
        self.len += data.len();
        true
    }

    /// Return the page-aligned byte count to flush on a routine append, or `None` if below threshold.
    #[inline]
    pub fn aligned_flush_len(&self) -> Option<usize> {
        if self.len < THRESHOLD {
            return None;
        }
        let aligned = (self.len / PAGE) * PAGE;
        (aligned > 0).then_some(aligned)
    }

    /// Flush the first `write_len` bytes via `writer(ymd, bytes)`.
    ///
    /// - On `true`, consumes only the flushed prefix and shifts any tail bytes to offset 0,
    ///   preserving `self.ymd`.
    /// - On `false`, leaves buffer contents, length, and `self.ymd` intact for retry.
    pub fn flush_prefix<F>(&mut self, write_len: usize, writer: F) -> bool
    where
        F: FnOnce((u16, u8, u8), &[u8]) -> bool,
    {
        if self.len == 0 {
            return true;
        }
        let Some(ymd) = self.ymd else {
            self.len = 0;
            return false;
        };
        let n = write_len.min(self.len);
        if n == 0 {
            return true;
        }
        if !writer(ymd, &self.buf[..n]) {
            return false;
        }
        let rem = self.len - n;
        if rem > 0 {
            self.buf.copy_within(n..self.len, 0);
        }
        self.len = rem;
        true
    }

    /// Flush all buffered bytes via `writer(ymd, bytes)`.
    #[allow(dead_code)]
    pub fn flush_all<F>(&mut self, writer: F) -> bool
    where
        F: FnOnce((u16, u8, u8), &[u8]) -> bool,
    {
        self.flush_prefix(self.len, writer)
    }
}

impl<const THRESHOLD: usize, const CAP: usize, const PAGE: usize> Default
    for PendingWriteBuf<THRESHOLD, CAP, PAGE>
{
    fn default() -> Self {
        Self::new()
    }
}
