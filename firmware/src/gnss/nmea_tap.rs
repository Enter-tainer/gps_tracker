//! NMEA passthrough ("tap") for live antenna / C/N0 diagnostics over BLE Mux v2.
//!
//! Two operating modes, configured via `CH_RPC / OP_SET_TELEMETRY`:
//! - **Passive (`wake_seconds == 0`)**: forwards selected NMEA sentences while a
//!   BLE host is connected and the GNSS receiver is *already* awake. Never wakes
//!   the receiver or prevents stillness sleep (costs <0.1 mA on BLE).
//! - **Active (`wake_seconds > 0`)**: wakes the GNSS receiver and holds a
//!   time-boxed `tap_awake` lease (clamped to `1..=600` s). When the wake lease
//!   expires, the receiver falls back to its normal sleep schedule while passive
//!   forwarding stays armed until the host disables it or disconnects.
//!
//! Pure `#![no_std]` module shared directly with `tools/firmware_sim`.

#![allow(dead_code)]

/// Forward `$xxGSV` (per-satellite C/N0, elevation, azimuth).
pub const TAP_MASK_GSV: u8 = 0x01;
/// Forward `$xxGGA` (fix quality, satellite count, HDOP).
pub const TAP_MASK_GGA: u8 = 0x02;
/// Forward `$xxRMC` (speed, course, date/time).
pub const TAP_MASK_RMC: u8 = 0x04;
/// Forward `$xxGSA` (DOP / active satellite set).
pub const TAP_MASK_GSA: u8 = 0x08;
/// Forward `$PQTMEPE` (Quectel LC76G real-time N/E/D/2D/3D estimated position error in meters).
pub const TAP_MASK_PQTMEPE: u8 = 0x10;
/// Every sentence the tap knows about.
pub const TAP_MASK_ALL: u8 =
    TAP_MASK_GSV | TAP_MASK_GGA | TAP_MASK_RMC | TAP_MASK_GSA | TAP_MASK_PQTMEPE;
/// What the GNSS dashboard uses by default: sky view + fix/accuracy + speed/drift + EPE.
pub const TAP_MASK_DEFAULT: u8 = TAP_MASK_GSV | TAP_MASK_GGA | TAP_MASK_RMC | TAP_MASK_PQTMEPE;
/// Hard ceiling on one active wake window, so a forgotten wake cannot hold the receiver on.
pub const TAP_MAX_SECONDS: u16 = 600;
/// Default active wake window when the user clicks "Wake & Measure".
pub const TAP_DEFAULT_SECONDS: u16 = 120;
/// Longest sentence kept; `nmea_stream::NMEA_MAX_LEN` is also 128.
pub const TAP_MAX_LINE: usize = 128;
/// Sentences buffered ahead of the BLE drain before the oldest one is dropped.
pub const TAP_QUEUE_DEPTH: usize = 32;
/// One line on the wire: the sentence plus `\r\n`.
pub const TAP_FRAME_MAX: usize = TAP_MAX_LINE + 2;

/// Keep only the known sentence bits. Returns `0` when no known bits are set.
#[inline]
pub const fn sanitize_mask(mask: u8) -> u8 {
    mask & TAP_MASK_ALL
}

/// `true` when `line` is one of the selected sentence kinds.
///
/// `line` is what `NmeaLineBuffer` emits: `$<talker><sentence>,...` without `\r\n`.
pub fn line_matches(line: &[u8], mask: u8) -> bool {
    if line.len() < 7 || line[0] != b'$' {
        return false;
    }
    if line.starts_with(b"$PQTMEPE,") {
        return mask & TAP_MASK_PQTMEPE != 0;
    }
    if line[6] != b',' {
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

/// Tap state plus bounded sentence ring queue drained by the BLE TX arbitrator.
pub struct NmeaTap {
    enabled: bool,
    mask: u8,
    /// `0` = passive mode (never holds GPS awake). Non-zero = active wake lease deadline.
    wake_expires_ms: u64,
    forwarded: u32,
    dropped: u32,
    lines: [[u8; TAP_MAX_LINE]; TAP_QUEUE_DEPTH],
    lens: [u8; TAP_QUEUE_DEPTH],
    head: usize,
    len: usize,
}

impl Default for NmeaTap {
    fn default() -> Self {
        Self::new()
    }
}

impl NmeaTap {
    pub const fn new() -> Self {
        Self {
            enabled: false,
            mask: 0,
            wake_expires_ms: 0,
            forwarded: 0,
            dropped: 0,
            lines: [[0u8; TAP_MAX_LINE]; TAP_QUEUE_DEPTH],
            lens: [0u8; TAP_QUEUE_DEPTH],
            head: 0,
            len: 0,
        }
    }

    /// `true` when forwarding is armed (either passive or active).
    #[inline]
    pub fn is_forwarding(&self) -> bool {
        self.enabled && self.mask != 0
    }

    /// `true` while an unexpired active GPS wake lease is held.
    #[inline]
    pub fn is_wake_active(&self, now_ms: u64) -> bool {
        self.enabled && self.wake_expires_ms != 0 && now_ms < self.wake_expires_ms
    }

    /// Configure forwarding mask and optional active wake window (`0` = passive).
    /// Returns `(effective_mask, wake_active)`.
    pub fn configure(&mut self, mask: u8, wake_seconds: u16, now_ms: u64) -> (u8, bool) {
        let clean = sanitize_mask(mask);
        if clean == 0 {
            self.disable();
            return (0, false);
        }
        let was_enabled = self.enabled;
        self.enabled = true;
        self.mask = clean;
        if !was_enabled {
            self.forwarded = 0;
            self.dropped = 0;
            self.head = 0;
            self.len = 0;
        }
        if wake_seconds > 0 {
            let clamped = wake_seconds.clamp(1, TAP_MAX_SECONDS);
            self.wake_expires_ms = now_ms.saturating_add((clamped as u64) * 1000);
            (clean, true)
        } else {
            self.wake_expires_ms = 0;
            (clean, false)
        }
    }

    /// Cancel only the active GPS wake lease (e.g. on low-battery sleep), keeping
    /// passive forwarding armed if the BLE host is still subscribed.
    pub fn clear_wake_lease(&mut self) {
        self.wake_expires_ms = 0;
    }

    /// Fully disable forwarding and clear queue & wake lease (on BLE disconnect or mask=0).
    pub fn disable(&mut self) {
        self.enabled = false;
        self.mask = 0;
        self.wake_expires_ms = 0;
        self.head = 0;
        self.len = 0;
    }

    /// `true` when forwarding is armed and `line` matches the selected mask.
    pub fn accepts(&self, line: &[u8]) -> bool {
        self.is_forwarding() && line_matches(line, self.mask)
    }

    /// Queue one sentence. Drops oldest entry on overflow so BLE backpressure never blocks UART.
    pub fn offer(&mut self, line: &[u8]) -> bool {
        if !self.accepts(line) {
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

    /// Pop the oldest queued sentence plus `\r\n` into `out` and return its length.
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

    /// Drop any queued sentences without disabling forwarding (used while bulk transfer runs).
    pub fn clear_queue(&mut self) {
        self.head = 0;
        self.len = 0;
    }

    /// `(forwarded, dropped)` counters.
    pub fn counters(&self) -> (u32, u32) {
        (self.forwarded, self.dropped)
    }
}
