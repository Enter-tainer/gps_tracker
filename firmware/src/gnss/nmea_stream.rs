//! Pure-Rust NMEA 0183 framing, checksum, fixed-memory GSV SNR tracker,
//! stateless `nmea::parse_bytes` GGA/RMC FixTracker, `$PAIR001`, and `$PQTMEPE` parser.
//!
//! Shared directly with `tools/firmware_sim`.

use chrono::{Datelike, NaiveDate, NaiveTime};
use nmea::ParseResult;
use nmea::sentences::rmc::RmcStatusOfFix;

pub const NMEA_MAX_LEN: usize = 128;
pub const MIN_HDOP_FOR_VALID_FIX: f32 = 2.0;
pub const MAX_HDOP_WITH_EPE_M: f32 = 3.5;
/// Largest receiver-reported 2D position error still accepted as a fix. Measured on
/// LC76GPANR12A06S indoors: 13-15 satellites at HDOP 0.9 still carry a 45-100 m
/// error estimate, while an open-sky fix converges below 20 m over a few minutes.
pub const MAX_EPE_2D_FOR_VALID_FIX_M: f32 = 20.0;
/// Looser limits for *keeping* a fix that is already being tracked. The accuracy
/// estimate wanders, and a single threshold makes S3 flap against S4 on alternate
/// seconds; hysteresis keeps the fix across a normal excursion but still requires the
/// strict budget above to acquire it again after a real loss.
pub const MIN_HDOP_TO_HOLD_FIX: f32 = 3.0;
pub const MAX_HDOP_TO_HOLD_FIX: f32 = 4.5;
pub const MAX_EPE_2D_TO_HOLD_FIX_M: f32 = 30.0;
pub const GSV_STALE_TIMEOUT_MS: u64 = 3_500;
pub const FIX_STALE_TIMEOUT_MS: u64 = 5_000;

/// Above this rolling average ground speed the gate stops demanding a tight
/// HDOP/EPE. A vehicle in motion is on a road, where tens of metres do not change
/// which road it is on, and a moving filter carries a lag error that grows with
/// speed — so a stationary tightness bound would reject perfectly usable highway
/// fixes. GGA/RMC validity and the 4-satellite minimum still apply.
pub const HIGH_SPEED_RELAX_KMH: f32 = 20.0;
/// Default ground speed plausibility ceiling (for `TrackProfile::Auto`, covers HSR & aviation).
/// Profile-aware callers should use `TrackProfile::max_plausible_speed_kmh()`.
#[allow(dead_code)]
pub const MAX_PLAUSIBLE_SPEED_KMH: f32 = 1_200.0;
/// Filled samples required before the rolling average may relax the gate, so one
/// bogus speed sample right after a wake-up cannot unlock it.
pub const MIN_SPEED_SAMPLES_FOR_RELAX: usize = 4;

/// Minimum satellites required for an urban-canyon `Coarse` fix fallback.
pub const COARSE_MIN_SATS: u8 = 6;
/// Seconds of continuous usable fix (while moving) reserved for `Fine` convergence
/// before falling back to `Coarse`, keeping open-sky cold starts clean.
pub const COARSE_GRACE_SECS: u32 = 12;
/// Rolling speed threshold (matches `STILLNESS_VEHICLE_SPEED_KMH`) that counts as
/// moving for `Coarse` fallback even if the IMU sees a smooth ride.
pub const COARSE_VEHICLE_SPEED_KMH: f32 = 5.0;
/// Minimum seconds between logged track points while in `Coarse` fix mode.
pub const COARSE_LOG_MIN_INTERVAL_S: u32 = 5;
/// Floor/ceiling and EPE multiplier for the minimum displacement between logged `Coarse` points.
pub const COARSE_LOG_MIN_DIST_M: f32 = 15.0;
pub const COARSE_LOG_MAX_DIST_M: f32 = 45.0;
pub const COARSE_LOG_EPE_FACTOR: f32 = 0.7;
/// Fallback EPE assumption when computing `Coarse` distance gate on receivers without `$PQTMEPE`.
pub const COARSE_DEFAULT_EPE_M: f32 = 40.0;

/// Tiered GNSS fix quality separating full-rate accurate tracking from urban-canyon fallback.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FixQuality {
    /// No usable fix.
    #[default]
    None,
    /// Degraded fix accepted while moving after the fine-fix grace period:
    /// state machine tracks it (with ALP kept off) and storage logs decimated, distance-gated points.
    Coarse,
    /// Full-accuracy fix (meets strict/hold EPE+HDOP budget, or high-speed relaxation > 20 km/h):
    /// logged at 1 Hz and eligible for ALP once still.
    Fine,
}

impl FixQuality {
    #[inline]
    pub const fn is_valid(self) -> bool {
        !matches!(self, Self::None)
    }

    #[inline]
    pub const fn is_fine(self) -> bool {
        matches!(self, Self::Fine)
    }
}

/// Inputs for tiered `FixTracker::classify_fix`.
#[derive(Clone, Copy, Debug)]
pub struct FixGateContext {
    pub now_ms: u64,
    pub epe_2d_m: Option<f32>,
    pub avg_speed_kmh: f32,
    pub prev_quality: FixQuality,
    pub imu_moving: bool,
    pub moving_usable_s: u32,
    pub profile: super::caps::TrackProfile,
}

#[inline]
pub fn nmea_xor_checksum(payload: &[u8]) -> u8 {
    let mut xor = 0u8;
    for &b in payload {
        xor ^= b;
    }
    xor
}

#[inline]
fn hex_nibble(n: u8) -> u8 {
    match n & 0x0F {
        0..=9 => b'0' + (n & 0x0F),
        v => b'A' + (v - 10),
    }
}

/// Format `$<body>*HH\r\n` into `out` and return total byte length.
pub fn format_nmea_command(body: &[u8], out: &mut [u8]) -> Option<usize> {
    let needed = 1 + body.len() + 5;
    if out.len() < needed {
        return None;
    }
    let cs = nmea_xor_checksum(body);
    out[0] = b'$';
    out[1..1 + body.len()].copy_from_slice(body);
    let mut pos = 1 + body.len();
    out[pos] = b'*';
    pos += 1;
    out[pos] = hex_nibble(cs >> 4);
    pos += 1;
    out[pos] = hex_nibble(cs);
    pos += 1;
    out[pos] = b'\r';
    pos += 1;
    out[pos] = b'\n';
    pos += 1;
    Some(pos)
}

#[inline]
pub fn trim_crlf(mut s: &[u8]) -> &[u8] {
    while let Some(&last) = s.last() {
        if last == b'\r' || last == b'\n' || last == b' ' {
            s = &s[..s.len() - 1];
        } else {
            break;
        }
    }
    s
}

/// Verify an NMEA sentence starting with `$` and ending with a valid `*HH` XOR checksum.
pub fn verify_nmea_sentence(raw: &[u8]) -> bool {
    let trimmed = trim_crlf(raw);
    if trimmed.len() < 8 || trimmed[0] != b'$' {
        return false;
    }
    let Some(star) = trimmed.iter().rposition(|&b| b == b'*') else {
        return false;
    };
    if star + 3 != trimmed.len() {
        return false;
    }
    let Ok(hex) = core::str::from_utf8(&trimmed[star + 1..star + 3]) else {
        return false;
    };
    let Ok(expected) = u8::from_str_radix(hex, 16) else {
        return false;
    };
    nmea_xor_checksum(&trimmed[1..star]) == expected
}

#[inline]
fn strip_checksum_and_dollar(raw: &[u8]) -> Option<&[u8]> {
    let trimmed = trim_crlf(raw);
    if !verify_nmea_sentence(trimmed) {
        return None;
    }
    let body = &trimmed[1..];
    let star = body.iter().rposition(|&b| b == b'*')?;
    Some(&body[..star])
}

/// Compact satellite sky/SNR entry for the OLED GNSS diagnostics page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GnssSkySat {
    pub elev: u8,
    pub az: u16,
    pub snr: u8,
}

/// Fixed-size live GNSS snapshot consumed by the OLED renderer (zero heap).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GnssDisplaySnapshot {
    pub visible: u8,
    pub tracked: u8,
    pub max_snr: u8,
    pub avg_snr: u8,
    pub top6_snr: [u8; 6],
    pub sky_count: u8,
    pub sky_sats: [GnssSkySat; 12],
}

impl GnssDisplaySnapshot {
    pub const fn empty() -> Self {
        Self {
            visible: 0,
            tracked: 0,
            max_snr: 0,
            avg_snr: 0,
            top6_snr: [0; 6],
            sky_count: 0,
            sky_sats: [GnssSkySat {
                elev: 255,
                az: u16::MAX,
                snr: 0,
            }; 12],
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct GsvSlot {
    talker: [u8; 2],
    prn: u16,
    snr: u8,
    elev: u8,
    az: u16,
    updated_ms: u64,
    used: bool,
}

impl GsvSlot {
    const fn empty() -> Self {
        Self {
            talker: [0, 0],
            prn: 0,
            snr: 0,
            elev: 255,
            az: u16::MAX,
            updated_ms: 0,
            used: false,
        }
    }
}

/// Fixed-memory, panic-free `$xxGSV` satellite SNR tracker.
/// Supports GP, GL, GA, BD, GB, GQ (QZSS), and GN talkers plus NMEA 4.10 signal IDs,
/// handles `>58` visible multi-GNSS satellites without panicking, and expires stale entries.
pub struct GsvSnrTracker {
    slots: [GsvSlot; 48],
}

impl Default for GsvSnrTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl GsvSnrTracker {
    pub const fn new() -> Self {
        Self {
            slots: [GsvSlot::empty(); 48],
        }
    }

    #[allow(dead_code)]
    pub fn reset(&mut self) {
        for slot in &mut self.slots {
            *slot = GsvSlot::empty();
        }
    }

    /// Feed a complete NMEA line (with or without `\r\n`). Returns `true` if valid `$xxGSV`.
    pub fn feed_sentence(&mut self, raw: &[u8], now_ms: u64) -> bool {
        let Some(body) = strip_checksum_and_dollar(raw) else {
            return false;
        };
        let Ok(s) = core::str::from_utf8(body) else {
            return false;
        };
        let mut fields = s.split(',');
        let Some(hdr) = fields.next() else {
            return false;
        };
        if hdr.len() != 5 || &hdr.as_bytes()[2..5] != b"GSV" {
            return false;
        }
        let talker = [hdr.as_bytes()[0], hdr.as_bytes()[1]];
        // Skip total_msgs, msg_num, sats_in_view
        let _total = fields.next();
        let _num = fields.next();
        let _in_view = fields.next();

        while let Some(prn_s) = fields.next() {
            let Some(elev_s) = fields.next() else { break };
            let Some(az_s) = fields.next() else { break };
            let Some(snr_s) = fields.next() else { break };
            let Ok(prn) = prn_s.trim().parse::<u16>() else {
                continue;
            };
            let elev = elev_s
                .trim()
                .parse::<u8>()
                .ok()
                .filter(|&e| e <= 90)
                .unwrap_or(255);
            let az = az_s
                .trim()
                .parse::<u16>()
                .ok()
                .map(|a| a % 360)
                .unwrap_or(u16::MAX);
            let snr = if snr_s.trim().is_empty() {
                0
            } else {
                snr_s.trim().parse::<u8>().unwrap_or(0)
            };
            self.upsert(talker, prn, snr, elev, az, now_ms);
        }
        true
    }

    fn upsert(&mut self, talker: [u8; 2], prn: u16, snr: u8, elev: u8, az: u16, now_ms: u64) {
        let mut free_idx: Option<usize> = None;
        let mut stale_idx: Option<usize> = None;
        let mut weakest_idx: usize = 0;
        let mut weakest_snr: u8 = u8::MAX;

        for (i, slot) in self.slots.iter_mut().enumerate() {
            if slot.used && slot.talker == talker && slot.prn == prn {
                // Keep strongest SNR within the same epoch so NMEA 4.10 BDS B1I+B1C
                // multi-signal reports do not overwrite a tracked signal with 0.
                if now_ms.saturating_sub(slot.updated_ms) <= 500 {
                    if snr > slot.snr {
                        slot.snr = snr;
                    }
                } else {
                    slot.snr = snr;
                }
                if elev <= 90 {
                    slot.elev = elev;
                }
                if az < 360 {
                    slot.az = az;
                }
                slot.updated_ms = now_ms;
                return;
            }
            if !slot.used && free_idx.is_none() {
                free_idx = Some(i);
            } else if slot.used {
                if now_ms.saturating_sub(slot.updated_ms) > GSV_STALE_TIMEOUT_MS
                    && stale_idx.is_none()
                {
                    stale_idx = Some(i);
                }
                if slot.snr < weakest_snr {
                    weakest_snr = slot.snr;
                    weakest_idx = i;
                }
            }
        }

        let target = if let Some(i) = free_idx.or(stale_idx) {
            i
        } else if snr > weakest_snr {
            weakest_idx
        } else {
            return;
        };

        self.slots[target] = GsvSlot {
            talker,
            prn,
            snr,
            elev,
            az,
            updated_ms: now_ms,
            used: true,
        };
    }

    /// Snapshot visible/tracked counts, Top-6 SNR bars, and up to 12 sky-plot dots for OLED.
    #[allow(dead_code)]
    pub fn display_snapshot(&self, now_ms: u64) -> GnssDisplaySnapshot {
        let mut snap = GnssDisplaySnapshot::empty();
        let mut snr_sum: u32 = 0;

        for slot in &self.slots {
            if !slot.used || now_ms.saturating_sub(slot.updated_ms) > GSV_STALE_TIMEOUT_MS {
                continue;
            }
            snap.visible = snap.visible.saturating_add(1);
            if slot.snr > 0 {
                snap.tracked = snap.tracked.saturating_add(1);
                snr_sum += slot.snr as u32;
                if slot.snr > snap.max_snr {
                    snap.max_snr = slot.snr;
                }
                // Insert into sorted descending top6_snr
                let mut v = slot.snr;
                for entry in &mut snap.top6_snr {
                    if v > *entry {
                        core::mem::swap(&mut v, entry);
                    }
                }
            }
            if slot.elev <= 90 && slot.az < 360 {
                let cand = GnssSkySat {
                    elev: slot.elev,
                    az: slot.az,
                    snr: slot.snr,
                };
                if (snap.sky_count as usize) < snap.sky_sats.len() {
                    snap.sky_sats[snap.sky_count as usize] = cand;
                    snap.sky_count += 1;
                } else {
                    // Replace weakest sky-plot entry if candidate has higher SNR
                    let mut min_idx = 0usize;
                    for j in 1..snap.sky_sats.len() {
                        if snap.sky_sats[j].snr < snap.sky_sats[min_idx].snr {
                            min_idx = j;
                        }
                    }
                    if cand.snr > snap.sky_sats[min_idx].snr {
                        snap.sky_sats[min_idx] = cand;
                    }
                }
            }
        }

        if snap.tracked > 0 {
            snap.avg_snr = (snr_sum / snap.tracked as u32).min(99) as u8;
        }
        snap
    }

    /// Count active (non-stale) satellites with `snr >= min_snr_db`.
    /// Returns `(strong_count, max_snr_db)`.
    pub fn count_strong(&self, min_snr_db: u8, now_ms: u64) -> (usize, u8) {
        let mut strong = 0usize;
        let mut max_snr = 0u8;
        for slot in &self.slots {
            if !slot.used || now_ms.saturating_sub(slot.updated_ms) > GSV_STALE_TIMEOUT_MS {
                continue;
            }
            if slot.snr > max_snr {
                max_snr = slot.snr;
            }
            if slot.snr >= min_snr_db {
                strong += 1;
            }
        }
        (strong, max_snr)
    }
}

/// Compact fix state populated atomically from stateless `nmea::parse_bytes` calls on GGA and RMC
/// (avoids `nmea::Nmea`'s 12 KB struct, 24 KB `mem::take` stack spike, and `$GNGSA` HDOP clobber).
#[derive(Clone, Debug)]
pub struct FixTracker {
    pub lat: f64,
    pub lon: f64,
    pub alt: f32,
    pub hdop: f32,
    pub satellites: u8,
    pub gga_fix_valid: bool,
    pub rmc_active: bool,
    pub speed_knots: Option<f32>,
    pub course_deg: f32,
    pub fix_date: Option<NaiveDate>,
    pub fix_time: Option<NaiveTime>,
    pub last_gga_ms: Option<u64>,
    pub last_rmc_ms: Option<u64>,
}

impl Default for FixTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl FixTracker {
    pub const fn new() -> Self {
        Self {
            lat: 0.0,
            lon: 0.0,
            alt: 0.0,
            hdop: 99.9,
            satellites: 0,
            gga_fix_valid: false,
            rmc_active: false,
            speed_knots: None,
            course_deg: 0.0,
            fix_date: None,
            fix_time: None,
            last_gga_ms: None,
            last_rmc_ms: None,
        }
    }

    #[allow(dead_code)]
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    pub fn feed_line(&mut self, line: &[u8], now_ms: u64) {
        let trimmed = trim_crlf(line);
        #[cfg(feature = "sim")]
        defmt::info!("sim feed: line={} trimmed={}", line.len(), trimmed.len());
        let parsed = nmea::parse_bytes(trimmed);
        #[cfg(feature = "sim")]
        defmt::info!("sim feed: parsed_ok={}", parsed.is_ok());
        let Ok(parsed) = parsed else {
            return;
        };
        match parsed {
            ParseResult::GGA(gga) => {
                self.gga_fix_valid = gga.fix_type.map(|f| f.is_valid()).unwrap_or(false);
                if let (Some(la), Some(lo)) = (gga.latitude, gga.longitude) {
                    self.lat = la;
                    self.lon = lo;
                }
                if let Some(alt) = gga.altitude
                    && alt.is_finite()
                {
                    self.alt = alt;
                }
                self.hdop = match gga.hdop {
                    Some(h) if h.is_finite() && h > 0.0 => h,
                    _ => 99.9,
                };
                self.satellites = gga.fix_satellites.unwrap_or(0).min(u8::MAX as u32) as u8;
                if gga.fix_time.is_some() {
                    self.fix_time = gga.fix_time;
                }
                self.last_gga_ms = Some(now_ms);
            }
            ParseResult::RMC(rmc) => {
                self.rmc_active = !matches!(rmc.status_of_fix, RmcStatusOfFix::Invalid);
                if self.rmc_active {
                    if let (Some(la), Some(lo)) = (rmc.lat, rmc.lon) {
                        self.lat = la;
                        self.lon = lo;
                    }
                    self.speed_knots = rmc.speed_over_ground.filter(|v| v.is_finite() && *v >= 0.0);
                    if let Some(c) = rmc.true_course
                        && c.is_finite()
                    {
                        self.course_deg = c;
                    }
                } else {
                    self.speed_knots = None;
                }
                if rmc.fix_date.is_some() {
                    self.fix_date = rmc.fix_date;
                }
                if rmc.fix_time.is_some() {
                    self.fix_time = rmc.fix_time;
                }
                self.last_rmc_ms = Some(now_ms);
            }
            _ => {}
        }
    }

    pub fn has_fresh_datetime(&self, now_ms: u64) -> bool {
        let rmc_fresh = self
            .last_rmc_ms
            .map(|t| now_ms.saturating_sub(t) <= FIX_STALE_TIMEOUT_MS)
            .unwrap_or(false);
        // Reject pre-2025 dates AND LC76G's cold-start uninitialized RTC sentinel
        // `060180` (GPS epoch 1980-01-06 parsed by `nmea` as 2080-01-06).
        let has_valid_year = self
            .fix_date
            .map(|d| (2025..=2075).contains(&d.year()))
            .unwrap_or(false);
        rmc_fresh && self.fix_time.is_some() && has_valid_year
    }

    /// Basic receiver-level validity: fresh GGA + RMC datetime, both active, >= 4 sats, finite HDOP.
    pub fn has_usable_fix(&self, now_ms: u64) -> bool {
        let gga_fresh = self
            .last_gga_ms
            .map(|t| now_ms.saturating_sub(t) <= FIX_STALE_TIMEOUT_MS)
            .unwrap_or(false);
        gga_fresh
            && self.has_fresh_datetime(now_ms)
            && self.gga_fix_valid
            && self.rmc_active
            && self.satellites >= 4
            && self.hdop.is_finite()
            && self.hdop > 0.0
    }

    /// Classify the current epoch into `None`, `Coarse`, or `Fine`.
    ///
    /// - `Fine`: matches the profile's strict/hold accuracy budget, or high-speed relaxation (> 20 km/h).
    /// - `Coarse`: urban-canyon fallback requiring motion (IMU moving or speed > 5 km/h), >= 6 sats,
    ///   relaxed EPE/HDOP bounds, and either already tracking or past the `COARSE_GRACE_SECS` window.
    pub fn classify_fix(&self, ctx: FixGateContext) -> FixQuality {
        let gga_fresh = self
            .last_gga_ms
            .map(|t| ctx.now_ms.saturating_sub(t) <= FIX_STALE_TIMEOUT_MS)
            .unwrap_or(false);
        let usable = gga_fresh
            && self.has_fresh_datetime(ctx.now_ms)
            && self.gga_fix_valid
            && self.rmc_active;
        if !usable {
            return FixQuality::None;
        }
        // High-speed relaxation (state_spec `GPS_HIGH_SPEED_THRESHOLD`): only the
        // satellite count matters once the device is clearly driving / flying.
        if ctx.avg_speed_kmh > HIGH_SPEED_RELAX_KMH {
            return if self.satellites >= 4 {
                FixQuality::Fine
            } else {
                FixQuality::None
            };
        }
        let (hdop_no_epe, hdop_with_epe, max_epe_2d_m) =
            ctx.profile.fix_budget(ctx.prev_quality.is_fine());
        if fix_quality_within(
            true,
            self.hdop,
            self.satellites,
            ctx.epe_2d_m,
            hdop_no_epe,
            hdop_with_epe,
            max_epe_2d_m,
        ) {
            return FixQuality::Fine;
        }

        // Urban-canyon Coarse fallback: only while moving (blocks indoor desk drift),
        // and only after the initial grace period (or immediately when holding/degrading
        // from an active S3 tracking session).
        let moving_enough = ctx.imu_moving || ctx.avg_speed_kmh > COARSE_VEHICLE_SPEED_KMH;
        let already_tracking = ctx.prev_quality.is_valid();
        let grace_ok = already_tracking || ctx.moving_usable_s >= COARSE_GRACE_SECS;
        if moving_enough && grace_ok && self.satellites >= COARSE_MIN_SATS {
            let (c_hdop_no_epe, c_hdop_with_epe, c_max_epe) =
                ctx.profile.coarse_budget(already_tracking);
            if fix_quality_within(
                true,
                self.hdop,
                self.satellites,
                ctx.epe_2d_m,
                c_hdop_no_epe,
                c_hdop_with_epe,
                c_max_epe,
            ) {
                return FixQuality::Coarse;
            }
        }
        FixQuality::None
    }

    /// Is this epoch a usable `Fine` fix?
    ///
    /// `hold_fix` separates the two decisions the same thresholds used to conflate:
    /// *acquiring* a fix and *keeping* one. Both are applied inside
    /// `is_fix_quality_good`, this only picks the budget. Re-entering after a loss is
    /// always judged by the strict acquisition budget, so a fix that degraded has to
    /// genuinely recover before it is trusted again.
    #[allow(dead_code)]
    pub fn is_fresh_fix_ok(
        &self,
        now_ms: u64,
        epe_2d_m: Option<f32>,
        avg_speed_kmh: f32,
        hold_fix: bool,
    ) -> bool {
        self.is_fresh_fix_ok_for_profile(
            now_ms,
            epe_2d_m,
            avg_speed_kmh,
            hold_fix,
            super::caps::TrackProfile::Auto,
        )
    }

    #[allow(dead_code)]
    pub fn is_fresh_fix_ok_for_profile(
        &self,
        now_ms: u64,
        epe_2d_m: Option<f32>,
        avg_speed_kmh: f32,
        hold_fix: bool,
        profile: super::caps::TrackProfile,
    ) -> bool {
        self.classify_fix(FixGateContext {
            now_ms,
            epe_2d_m,
            avg_speed_kmh,
            prev_quality: if hold_fix {
                FixQuality::Fine
            } else {
                FixQuality::None
            },
            imu_moving: false,
            moving_usable_s: 0,
            profile,
        })
        .is_fine()
    }
}

/// Fast equirectangular ground distance in metres (accurate within ~0.1% for < 10 km).
pub fn approx_distance_m(lat1_deg: f64, lon1_deg: f64, lat2_deg: f64, lon2_deg: f64) -> f32 {
    let mid_lat_rad = ((lat1_deg + lat2_deg) * 0.5).to_radians();
    let dlat_m = (lat2_deg - lat1_deg) * 111_132.0;
    let dlon_m = (lon2_deg - lon1_deg) * 111_320.0 * libm::cos(mid_lat_rad);
    libm::sqrt(dlat_m * dlat_m + dlon_m * dlon_m) as f32
}

/// Decides whether the current epoch should be written to track storage.
///
/// - `Fine` fixes are logged at full 1 Hz (every unique `fix_ts`).
/// - `Coarse` fixes log the first anchor immediately after the grace period, then
///   require both `>= COARSE_LOG_MIN_INTERVAL_S` and displacement `>= clamp(0.7 * EPE, 15, 45) m`
///   so urban-canyon jitter does not create stationary spiderwebs.
#[derive(Clone, Debug, Default)]
pub struct TrackLogGate {
    last_logged_ts: u32,
    last_logged_pos: Option<(u32, f64, f64)>,
}

impl TrackLogGate {
    pub const fn new() -> Self {
        Self {
            last_logged_ts: 0,
            last_logged_pos: None,
        }
    }

    /// Reset per-wake spatial anchor while preserving `last_logged_ts` to avoid duplicate timestamps.
    pub fn reset_session(&mut self) {
        self.last_logged_pos = None;
    }

    pub fn should_log(
        &self,
        quality: FixQuality,
        fix_ts: u32,
        lat: f64,
        lon: f64,
        epe_2d_m: Option<f32>,
    ) -> bool {
        if fix_ts == 0 || fix_ts == self.last_logged_ts || !quality.is_valid() {
            return false;
        }
        if quality.is_fine() {
            return true;
        }
        let Some((prev_ts, prev_lat, prev_lon)) = self.last_logged_pos else {
            return true;
        };
        if fix_ts.saturating_sub(prev_ts) < COARSE_LOG_MIN_INTERVAL_S {
            return false;
        }
        let epe = epe_2d_m
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(COARSE_DEFAULT_EPE_M);
        let min_dist =
            (epe * COARSE_LOG_EPE_FACTOR).clamp(COARSE_LOG_MIN_DIST_M, COARSE_LOG_MAX_DIST_M);
        approx_distance_m(prev_lat, prev_lon, lat, lon) >= min_dist
    }

    pub fn record_logged(&mut self, fix_ts: u32, lat: f64, lon: f64) {
        self.last_logged_ts = fix_ts;
        self.last_logged_pos = Some((fix_ts, lat, lon));
    }
}

/// One set of accuracy limits: the HDOP bound with and without a fresh `$PQTMEPE`,
/// plus the largest 2D accuracy estimate accepted.
#[derive(Clone, Copy)]
struct FixBudget {
    hdop_no_epe: f32,
    hdop_with_epe: f32,
    max_epe_2d_m: f32,
}

/// Strict budget used to *acquire* a fix.
const FIX_BUDGET_ACQUIRE: FixBudget = FixBudget {
    hdop_no_epe: MIN_HDOP_FOR_VALID_FIX,
    hdop_with_epe: MAX_HDOP_WITH_EPE_M,
    max_epe_2d_m: MAX_EPE_2D_FOR_VALID_FIX_M,
};

/// Looser budget used to *keep* a fix already being tracked. Without this hysteresis
/// an estimate wandering around the acquisition line (14.8 -> 15.2 -> 14.9 ...) drops
/// S3 -> S4 and back on alternate seconds: every drop resets the track log, the state
/// machine phase and Adaptive Low Power, and the UI flaps between Fixed and Searching.
#[allow(dead_code)]
const FIX_BUDGET_HOLD: FixBudget = FixBudget {
    hdop_no_epe: MIN_HDOP_TO_HOLD_FIX,
    hdop_with_epe: MAX_HDOP_TO_HOLD_FIX,
    max_epe_2d_m: MAX_EPE_2D_TO_HOLD_FIX_M,
};

fn fix_quality_within(
    has_pos: bool,
    hdop: f32,
    sats: u8,
    epe_2d_m: Option<f32>,
    hdop_no_epe: f32,
    hdop_with_epe: f32,
    max_epe_2d_m: f32,
) -> bool {
    if !has_pos || sats < 4 || !hdop.is_finite() || hdop <= 0.0 {
        return false;
    }
    match epe_2d_m {
        Some(epe) => epe.is_finite() && epe >= 0.0 && epe <= max_epe_2d_m && hdop <= hdop_with_epe,
        None => hdop <= hdop_no_epe,
    }
}

/// Evaluate fix quality using HDOP + optional fresh `$PQTMEPE` horizontal accuracy (LC76G).
pub fn is_fix_quality_good(has_pos: bool, hdop: f32, sats: u8, epe_2d_m: Option<f32>) -> bool {
    fix_quality_within(
        has_pos,
        hdop,
        sats,
        epe_2d_m,
        FIX_BUDGET_ACQUIRE.hdop_no_epe,
        FIX_BUDGET_ACQUIRE.hdop_with_epe,
        FIX_BUDGET_ACQUIRE.max_epe_2d_m,
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PairAck {
    pub cmd_id: u16,
    /// `0` = command succeeded/executed cleanly
    pub result: u8,
}

/// Parse proprietary `$PAIR001,<cmd_id>,<result>*HH`.
pub fn parse_pair_ack(raw: &[u8]) -> Option<PairAck> {
    let body = strip_checksum_and_dollar(raw)?;
    let s = core::str::from_utf8(body).ok()?;
    let mut fields = s.split(',');
    if fields.next()? != "PAIR001" {
        return None;
    }
    let cmd_id = fields.next()?.parse::<u16>().ok()?;
    let result = fields.next()?.parse::<u8>().ok()?;
    Some(PairAck { cmd_id, result })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PqtmEpe {
    pub epe_north_m: f32,
    pub epe_east_m: f32,
    pub epe_down_m: f32,
    pub epe_2d_m: f32,
    pub epe_3d_m: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PqtmepeParse {
    Valid(PqtmEpe),
    EmptyOrInvalid,
    NotPqtmepe,
}

/// Parse Quectel `$PQTMEPE,<ver>,<north>,<east>,<down>,<2d>,<3d>*HH`, distinguishing empty fields
/// during degraded fixes from non-PQTMEPE lines so stale good EPE is cleared immediately.
pub fn parse_pqtmepe_status(raw: &[u8]) -> PqtmepeParse {
    let Some(body) = strip_checksum_and_dollar(raw) else {
        return PqtmepeParse::NotPqtmepe;
    };
    let Ok(s) = core::str::from_utf8(body) else {
        return PqtmepeParse::NotPqtmepe;
    };
    let mut fields = s.split(',');
    if fields.next() != Some("PQTMEPE") {
        return PqtmepeParse::NotPqtmepe;
    }
    let Some(_ver) = fields.next() else {
        return PqtmepeParse::EmptyOrInvalid;
    };
    let parse_nn = |opt_s: Option<&str>| -> Option<f32> {
        let v = opt_s?.trim().parse::<f32>().ok()?;
        (v.is_finite() && v >= 0.0).then_some(v)
    };
    let (Some(n), Some(e), Some(d), Some(e2), Some(e3)) = (
        parse_nn(fields.next()),
        parse_nn(fields.next()),
        parse_nn(fields.next()),
        parse_nn(fields.next()),
        parse_nn(fields.next()),
    ) else {
        return PqtmepeParse::EmptyOrInvalid;
    };
    PqtmepeParse::Valid(PqtmEpe {
        epe_north_m: n,
        epe_east_m: e,
        epe_down_m: d,
        epe_2d_m: e2,
        epe_3d_m: e3,
    })
}

/// Parse Quectel `$PQTMEPE,<ver>,<north>,<east>,<down>,<2d>,<3d>*HH`.
#[allow(dead_code)]
pub fn parse_pqtmepe(raw: &[u8]) -> Option<PqtmEpe> {
    match parse_pqtmepe_status(raw) {
        PqtmepeParse::Valid(epe) => Some(epe),
        _ => None,
    }
}

/// Rolling speed filter (8 samples) used to switch S3 <-> S5 high-speed mode.
#[derive(Clone, Debug)]
pub struct SpeedAverage {
    samples: [f32; 8],
    count: usize,
    index: usize,
}

impl Default for SpeedAverage {
    fn default() -> Self {
        Self::new()
    }
}

impl SpeedAverage {
    pub const fn new() -> Self {
        Self {
            samples: [0.0; 8],
            count: 0,
            index: 0,
        }
    }

    pub fn push(&mut self, speed_kmh: f32) {
        self.samples[self.index] = speed_kmh;
        self.index = (self.index + 1) % self.samples.len();
        if self.count < self.samples.len() {
            self.count += 1;
        }
    }

    pub fn average_kmh(&self) -> f32 {
        if self.count == 0 {
            return 0.0;
        }
        let sum: f32 = self.samples[..self.count].iter().sum();
        sum / self.count as f32
    }

    /// Number of filled samples (0..=8) in the rolling window.
    pub fn sample_count(&self) -> usize {
        self.count
    }

    pub fn clear(&mut self) {
        self.count = 0;
        self.index = 0;
    }
}

/// Line buffer separating `$...\n` NMEA sentences from raw `0xBA 0xCE` CASIC binary packets.
pub struct NmeaLineBuffer {
    buf: [u8; NMEA_MAX_LEN],
    pos: usize,
}

impl Default for NmeaLineBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl NmeaLineBuffer {
    pub const fn new() -> Self {
        Self {
            buf: [0u8; NMEA_MAX_LEN],
            pos: 0,
        }
    }

    pub fn reset(&mut self) {
        self.pos = 0;
    }

    pub fn push_byte(&mut self, b: u8) -> Option<&[u8]> {
        if b == b'$' {
            self.pos = 0;
            self.buf[0] = b'$';
            self.pos = 1;
            return None;
        }
        if self.pos == 0 {
            return None;
        }
        if b == b'\n' {
            let len = self.pos;
            self.pos = 0;
            if len > 0 && self.buf[len - 1] == b'\r' {
                return Some(&self.buf[..len - 1]);
            }
            return Some(&self.buf[..len]);
        }
        if self.pos < NMEA_MAX_LEN {
            self.buf[self.pos] = b;
            self.pos += 1;
        } else {
            self.pos = 0;
        }
        None
    }
}
