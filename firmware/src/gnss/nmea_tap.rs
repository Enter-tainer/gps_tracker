//! Opt-in NMEA passthrough ("tap") for antenna / C/N0 diagnostics.
//!
//! The tap is OFF until a host enables it over BLE (`CMD_NMEA_STREAM`, `0x12`).
//! While it is off nothing is copied, queued or signalled: the diagnostic costs
//! neither CPU nor receiver power, and the receiver keeps its normal sleep
//! schedule. Enabling it holds the receiver awake for exactly the requested
//! window, then the tap expires on its own.
//!
//! The host gets the raw NMEA text unchanged, one sentence per BLE notification
//! on the diagnostic characteristic, so it can parse whatever it needs (C/N0,
//! elevation, azimuth) without the firmware growing a second NMEA parser.
//!
//! Pure `#![no_std]` module shared directly with `tools/firmware_sim`.

/// Forward `$xxGSV` (per-satellite C/N0, elevation, azimuth).
pub const TAP_MASK_GSV: u8 = 0x01;
/// Forward `$xxGGA` (fix quality, satellite count, HDOP).
pub const TAP_MASK_GGA: u8 = 0x02;
/// Forward `$xxRMC` (speed, course, date/time).
pub const TAP_MASK_RMC: u8 = 0x04;
/// Forward `$xxGSA` (DOP / active satellite set).
pub const TAP_MASK_GSA: u8 = 0x08;
/// Every sentence the tap knows about.
pub const TAP_MASK_ALL: u8 = TAP_MASK_GSV | TAP_MASK_GGA | TAP_MASK_RMC | TAP_MASK_GSA;
/// What the antenna panel needs: the sky view plus the fix accuracy.
pub const TAP_MASK_DEFAULT: u8 = TAP_MASK_GSV | TAP_MASK_GGA;
/// Hard ceiling on one window, so a forgotten stream cannot hold the receiver on.
pub const TAP_MAX_SECONDS: u16 = 600;
/// Window used when the host does not ask for one.
pub const TAP_DEFAULT_SECONDS: u16 = 120;
/// Longest sentence kept; `nmea_stream::NMEA_MAX_LEN` is also 128.
pub const TAP_MAX_LINE: usize = 128;
/// Sentences buffered ahead of the BLE drain before the oldest one is dropped.
pub const TAP_QUEUE_DEPTH: usize = 32;
/// One frame on the wire: the sentence plus `\r\n` so a serial dump stays readable.
pub const TAP_FRAME_MAX: usize = TAP_MAX_LINE + 2;

/// `CMD_NMEA_STREAM` request decoded from the BLE payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TapRequest {
    pub on: bool,
    pub mask: u8,
    pub seconds: u16,
}

/// Decode `[on:1B][mask:1B][seconds:2B LE]`.
///
/// Shorter payloads are accepted with defaults: a lone `[1]` starts the default
/// window, `[1, mask]` keeps the default length. Only an empty payload is
/// rejected, so a malformed request can never turn the tap on by accident.
pub fn parse_request(payload: &[u8]) -> Option<TapRequest> {
    let on = *payload.first()? != 0;
    let mask = normalize_mask(payload.get(1).copied().unwrap_or(TAP_MASK_DEFAULT));
    let seconds = match (payload.get(2), payload.get(3)) {
        (Some(lo), Some(hi)) => u16::from_le_bytes([*lo, *hi]),
        _ => TAP_DEFAULT_SECONDS,
    };
    Some(TapRequest {
        on,
        mask,
        seconds: seconds.clamp(1, TAP_MAX_SECONDS),
    })
}

/// Keep only the sentence bits; an unknown or empty mask falls back to the
/// default so "on" never means "nothing".
pub fn normalize_mask(mask: u8) -> u8 {
    let known = mask & TAP_MASK_ALL;
    if known == 0 {
        TAP_MASK_DEFAULT
    } else {
        known
    }
}

/// `true` when `line` is one of the selected sentence kinds.
///
/// `line` is exactly what `NmeaLineBuffer` emits: `$<talker><sentence>,...`
/// with no `\r\n`. Unknown sentences (`$PQTMEPE`, `$GPTXT`, ...) never match,
/// which is what keeps the stream small.
pub fn line_matches(line: &[u8], mask: u8) -> bool {
    if line.len() < 7 || line[0] != b'$' || line[6] != b',' {
        return false;
    }
    let kind = match &line[3..6] {
        b"GSV" => TAP_MASK_GSV,
        b"GGA" => TAP_MASK_GGA,
        b"RMC" => TAP_MASK_RMC,
        b"GSA" => TAP_MASK_GSA,
        _ => return false,
    };
    mask & kind != 0
}

/// Tap state plus the sentence queue drained by the BLE task.
///
/// One instance lives in `nmea_tap_link`; the queue exists only there, so the
/// GNSS read loop can enqueue without ever awaiting the BLE link.
pub struct NmeaTap {
    mask: u8,
    /// `0` = off. Otherwise the instant the window closes.
    expires_ms: u64,
    forwarded: u32,
    dropped: u32,
    lines: [[u8; TAP_MAX_LINE]; TAP_QUEUE_DEPTH],
    lens: [u8; TAP_QUEUE_DEPTH],
    head: usize,
    len: usize,
}

impl NmeaTap {
    pub const fn new() -> Self {
        Self {
            mask: 0,
            expires_ms: 0,
            forwarded: 0,
            dropped: 0,
            lines: [[0u8; TAP_MAX_LINE]; TAP_QUEUE_DEPTH],
            lens: [0u8; TAP_QUEUE_DEPTH],
            head: 0,
            len: 0,
        }
    }

    /// `true` while an unexpired window is armed.
    pub fn is_on(&self, now_ms: u64) -> bool {
        self.expires_ms != 0 && now_ms < self.expires_ms
    }

    /// Arm a window and return the mask that is actually in effect.
    pub fn enable(&mut self, mask: u8, seconds: u16, now_ms: u64) -> u8 {
        let mask = normalize_mask(mask);
        let seconds = seconds.clamp(1, TAP_MAX_SECONDS);
        self.mask = mask;
        self.expires_ms = now_ms.saturating_add((seconds as u64) * 1000);
        self.forwarded = 0;
        self.dropped = 0;
        self.head = 0;
        self.len = 0;
        mask
    }

    pub fn disable(&mut self) {
        self.mask = 0;
        self.expires_ms = 0;
        self.head = 0;
        self.len = 0;
    }

    /// `true` when the tap is on and `line` is a selected sentence.
    pub fn accepts(&self, line: &[u8], now_ms: u64) -> bool {
        self.is_on(now_ms) && line_matches(line, self.mask)
    }

    /// Queue one sentence. Returns `false` when the tap is off, the sentence is
    /// not selected, or it is longer than a frame can carry.
    ///
    /// A full queue drops its oldest entry and keeps the newest: a live sky view
    /// is more useful than a stale backlog, and a stalled BLE link must never
    /// grow memory or block the GNSS read loop.
    pub fn offer(&mut self, line: &[u8], now_ms: u64) -> bool {
        if !self.accepts(line, now_ms) {
            return false;
        }
        if line.len() > TAP_MAX_LINE {
            self.dropped = self.dropped.saturating_add(1);
            return false;
        }
        if self.len == TAP_QUEUE_DEPTH {
            self.head = (self.head + 1) % TAP_QUEUE_DEPTH;
            self.len -= 1;
            self.dropped = self.dropped.saturating_add(1);
        }
        let slot = (self.head + self.len) % TAP_QUEUE_DEPTH;
        self.lines[slot][..line.len()].copy_from_slice(line);
        self.lens[slot] = line.len() as u8;
        self.len += 1;
        self.forwarded = self.forwarded.saturating_add(1);
        true
    }

    /// Copy the oldest queued sentence plus `\r\n` into `out` and return its length.
    pub fn pop_into(&mut self, out: &mut [u8; TAP_FRAME_MAX]) -> Option<usize> {
        if self.len == 0 {
            return None;
        }
        let len = self.lens[self.head] as usize;
        if len == 0 || len > TAP_MAX_LINE {
            self.head = (self.head + 1) % TAP_QUEUE_DEPTH;
            self.len -= 1;
            return None;
        }
        out[..len].copy_from_slice(&self.lines[self.head][..len]);
        out[len] = b'\r';
        out[len + 1] = b'\n';
        self.head = (self.head + 1) % TAP_QUEUE_DEPTH;
        self.len -= 1;
        Some(len + 2)
    }

    /// `(forwarded, dropped)` for the current window.
    pub fn counters(&self) -> (u32, u32) {
        (self.forwarded, self.dropped)
    }
}
