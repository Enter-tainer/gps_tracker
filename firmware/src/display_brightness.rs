//! Pure `#![no_std]` OLED adaptive brightness & pre-sleep dimming policy.
//!
//! Shared directly with `tools/firmware_sim` for deterministic host-side testing.
//!
//! Modes (persisted as a single byte in storage & exposed over BLE Mux v2):
//! - `0 = Auto` (default): solar elevation + GNSS sky visibility
//!   - Night (`solar_elevation < 0°`, or fallback local `19:00..06:30`) -> `Dim`
//!   - Day + outdoor sky visible -> `Brightest`
//!   - Day + indoor / GPS sleeping, or no time acquired yet -> `Normal`
//! - `1 = Dim`: locked to `Dim`
//! - `2 = Normal`: locked to `Normal`
//! - `3 = Bright`: locked to `Brightest`
//!
//! Pre-sleep dimming (applies to all modes):
//! - Once `elapsed_ms >= DIM_BEFORE_OFF_MS` (20 s of the 30 s screen-on timeout),
//!   step down to `Dimmest` until the display turns off or user activity resets
//!   the timer.

#![allow(dead_code)]

use core::f64::consts::PI;

/// Step down to `EffectiveBrightness::Dimmest` after 20 s of inactivity
/// (final 10 s of the 30 s screen-on timeout).
pub const DIM_BEFORE_OFF_MS: u64 = 20_000;

/// Minimum peak GSV SNR (dB-Hz) to treat an active GNSS search as having open sky.
pub const SKY_VISIBLE_MIN_MAX_SNR: u8 = 30;
/// Minimum tracked GSV satellites (SNR > 0) alongside `SKY_VISIBLE_MIN_MAX_SNR`.
pub const SKY_VISIBLE_MIN_TRACKED: u8 = 4;

/// User-selectable OLED brightness mode (wire & storage encoding).
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrightnessMode {
    /// Automatic day/night + outdoor/indoor selection.
    Auto = 0,
    /// Fixed low brightness (`Brightness::DIM`).
    Dim = 1,
    /// Fixed medium brightness (`Brightness::NORMAL`).
    Normal = 2,
    /// Fixed maximum brightness (`Brightness::BRIGHTEST`).
    Bright = 3,
}

impl Default for BrightnessMode {
    fn default() -> Self {
        Self::Auto
    }
}

impl BrightnessMode {
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Auto),
            1 => Some(Self::Dim),
            2 => Some(Self::Normal),
            3 => Some(Self::Bright),
            _ => None,
        }
    }

    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// Hardware brightness level mapped to `ssd1306::prelude::Brightness`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectiveBrightness {
    /// `precharge=1, contrast=0x00` (pre-sleep warning dim).
    Dimmest,
    /// `precharge=2, contrast=0x2F` (night / manual Dim).
    Dim,
    /// `precharge=2, contrast=0x5F` (indoor day / unknown time / manual Normal).
    Normal,
    /// `precharge=2, contrast=0xFF` (outdoor sunlight / manual Bright).
    Brightest,
}

/// Inputs sampled from GNSS / time cache to evaluate `BrightnessMode::Auto`.
#[derive(Clone, Copy, Debug, Default)]
pub struct AutoBrightnessContext {
    /// Current UTC `(year, month, day, hour, minute)` from live GNSS or monotonic UTC anchor.
    pub utc_date_time: Option<(u16, u8, u8, u8, u8)>,
    /// Last known `(latitude_deg, longitude_deg)` from GNSS.
    pub coords: Option<(f64, f64)>,
    /// Optional fallback local `(hour, minute)` when coordinates are unavailable.
    pub local_time_fallback: Option<(u8, u8)>,
    /// True when GNSS is awake and either has a valid fix or sees strong open-sky signal.
    pub sky_visible: bool,
}

#[inline]
const fn is_leap_year(year: u16) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

/// 1-based day of year (`1..=366`), clamped for invalid month/day inputs.
pub fn day_of_year(year: u16, month: u8, day: u8) -> u16 {
    const CUM_DAYS: [u16; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    let m = month.clamp(1, 12) as usize;
    let d = day.clamp(1, 31) as u16;
    let leap_bonus = if m > 2 && is_leap_year(year) { 1 } else { 0 };
    CUM_DAYS[m - 1] + leap_bonus + d
}

/// Approximate solar elevation angle in degrees using the NOAA/Spencer equations.
///
/// Positive values mean the sun is above the geometric horizon (daytime);
/// negative values mean the sun is below the horizon (nighttime).
/// Accuracy is within ~0.5° worldwide, which is ample for day/night switching.
pub fn solar_elevation_deg(
    year: u16,
    month: u8,
    day: u8,
    hour_utc: u8,
    minute_utc: u8,
    lat_deg: f64,
    lon_deg: f64,
) -> f32 {
    let doy = day_of_year(year, month, day) as f64;
    let days_in_year = if is_leap_year(year) { 366.0 } else { 365.0 };
    let utc_hours = (hour_utc as f64) + (minute_utc as f64) / 60.0;

    // Fractional year (radians)
    let gamma = (2.0 * PI / days_in_year) * (doy - 1.0 + (utc_hours - 12.0) / 24.0);

    // Equation of time (minutes)
    let eqtime = 229.18
        * (0.000075
            + 0.001868 * libm::cos(gamma)
            - 0.032077 * libm::sin(gamma)
            - 0.014615 * libm::cos(2.0 * gamma)
            - 0.040849 * libm::sin(2.0 * gamma));

    // Solar declination angle (radians)
    let decl = 0.006918
        - 0.399912 * libm::cos(gamma)
        + 0.070257 * libm::sin(gamma)
        - 0.006758 * libm::cos(2.0 * gamma)
        + 0.000907 * libm::sin(2.0 * gamma)
        - 0.002697 * libm::cos(3.0 * gamma)
        + 0.00148 * libm::sin(3.0 * gamma);

    // True solar time (minutes, wrapped into [0, 1440))
    let raw_tst = utc_hours * 60.0 + eqtime + 4.0 * lon_deg;
    let tst = ((raw_tst % 1440.0) + 1440.0) % 1440.0;

    // Solar hour angle (radians)
    let ha_deg = tst / 4.0 - 180.0;
    let ha_rad = ha_deg * (PI / 180.0);
    let lat_rad = lat_deg.clamp(-90.0, 90.0) * (PI / 180.0);

    let sin_elev = (libm::sin(lat_rad) * libm::sin(decl)
        + libm::cos(lat_rad) * libm::cos(decl) * libm::cos(ha_rad))
    .clamp(-1.0, 1.0);

    (libm::asin(sin_elev) * (180.0 / PI)) as f32
}

/// Evaluate whether local clock time falls into the fallback nighttime window (`19:00..06:30`).
#[inline]
pub const fn is_fallback_night(hour: u8, minute: u8) -> bool {
    hour >= 19 || hour < 6 || (hour == 6 && minute < 30)
}

/// Compute the target OLED hardware brightness for the current mode, inactivity duration,
/// and GNSS/solar context.
pub fn compute_effective_brightness(
    mode: BrightnessMode,
    elapsed_ms: u64,
    ctx: &AutoBrightnessContext,
) -> EffectiveBrightness {
    if elapsed_ms >= DIM_BEFORE_OFF_MS {
        return EffectiveBrightness::Dimmest;
    }

    match mode {
        BrightnessMode::Dim => EffectiveBrightness::Dim,
        BrightnessMode::Normal => EffectiveBrightness::Normal,
        BrightnessMode::Bright => EffectiveBrightness::Brightest,
        BrightnessMode::Auto => {
            if let (Some((year, month, day, hour, minute)), Some((lat, lon))) =
                (ctx.utc_date_time, ctx.coords)
            {
                if lat.is_finite() && lon.is_finite() && (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon) {
                    let elev = solar_elevation_deg(year, month, day, hour, minute, lat, lon);
                    if elev < 0.0 {
                        return EffectiveBrightness::Dim;
                    }
                    return if ctx.sky_visible {
                        EffectiveBrightness::Brightest
                    } else {
                        EffectiveBrightness::Normal
                    };
                }
            }

            if let Some((hour, minute)) = ctx.local_time_fallback {
                if is_fallback_night(hour, minute) {
                    return EffectiveBrightness::Dim;
                }
                return if ctx.sky_visible {
                    EffectiveBrightness::Brightest
                } else {
                    EffectiveBrightness::Normal
                };
            }

            EffectiveBrightness::Normal
        }
    }
}
