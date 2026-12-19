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

#[inline]
const fn days_in_month(year: u16, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}

/// Step one calendar day forward (`(year, month, day)` -> tomorrow).
pub const fn next_calendar_day(year: u16, month: u8, day: u8) -> (u16, u8, u8) {
    let dim = days_in_month(year, month);
    if day < dim {
        (year, month, day + 1)
    } else if month < 12 {
        (year, month + 1, 1)
    } else {
        (year.saturating_add(1), 1, 1)
    }
}

/// Step one calendar day backward (`(year, month, day)` -> yesterday).
pub const fn prev_calendar_day(year: u16, month: u8, day: u8) -> (u16, u8, u8) {
    if day > 1 {
        (year, month, day - 1)
    } else if month > 1 {
        let pm = month - 1;
        (year, pm, days_in_month(year, pm))
    } else {
        (year.saturating_sub(1), 12, 31)
    }
}

/// 1-based day of year (`1..=366`), clamped for invalid month/day inputs.
pub fn day_of_year(year: u16, month: u8, day: u8) -> u16 {
    const CUM_DAYS: [u16; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    let m = month.clamp(1, 12) as usize;
    let d = day.clamp(1, 31) as u16;
    let leap_bonus = if m > 2 && is_leap_year(year) { 1 } else { 0 };
    CUM_DAYS[m - 1] + leap_bonus + d
}

#[inline]
fn spencer_eqtime_and_decl(year: u16, doy_frac: f64) -> (f64, f64) {
    let days_in_year = if is_leap_year(year) { 366.0 } else { 365.0 };
    let gamma = (2.0 * PI / days_in_year) * (doy_frac - 1.0);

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

    (eqtime, decl)
}

#[inline]
fn wrap_day_minutes(m: f64) -> f64 {
    ((m % 1440.0) + 1440.0) % 1440.0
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
    let utc_hours = (hour_utc as f64) + (minute_utc as f64) / 60.0;
    let doy_frac = doy + (utc_hours - 12.0) / 24.0;
    let (eqtime, decl) = spencer_eqtime_and_decl(year, doy_frac);

    // True solar time (minutes, wrapped into [0, 1440))
    let tst = wrap_day_minutes(utc_hours * 60.0 + eqtime + 4.0 * lon_deg);

    // Solar hour angle (radians)
    let ha_deg = tst / 4.0 - 180.0;
    let ha_rad = ha_deg * (PI / 180.0);
    let lat_rad = lat_deg.clamp(-90.0, 90.0) * (PI / 180.0);

    let sin_elev = (libm::sin(lat_rad) * libm::sin(decl)
        + libm::cos(lat_rad) * libm::cos(decl) * libm::cos(ha_rad))
    .clamp(-1.0, 1.0);

    (libm::asin(sin_elev) * (180.0 / PI)) as f32
}

/// Standard solar depression/elevation thresholds (degrees).
pub const SOLAR_ELEV_SUNRISE_SET_DEG: f64 = -0.833;
pub const SOLAR_ELEV_CIVIL_DEG: f64 = -6.0;
pub const SOLAR_ELEV_NAUTICAL_DEG: f64 = -12.0;
pub const SOLAR_ELEV_ASTRONOMICAL_DEG: f64 = -18.0;
/// PhotoPills / photography boundary between Blue Hour (`-6°..-4°`) and Golden Hour (`-4°..+6°`).
pub const SOLAR_ELEV_BLUE_GOLDEN_DEG: f64 = -4.0;
pub const SOLAR_ELEV_GOLDEN_TOP_DEG: f64 = 6.0;

/// Current natural light / photography phase classified from solar elevation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SolarPhase {
    Day,
    GoldenHour,
    BlueHour,
    Nautical,
    Astronomical,
    Night,
}

impl SolarPhase {
    pub fn from_elevation(elev_deg: f32) -> Self {
        if elev_deg >= 6.0 {
            Self::Day
        } else if elev_deg >= -4.0 {
            Self::GoldenHour
        } else if elev_deg >= -6.0 {
            Self::BlueHour
        } else if elev_deg >= -12.0 {
            Self::Nautical
        } else if elev_deg >= -18.0 {
            Self::Astronomical
        } else {
            Self::Night
        }
    }

    pub const fn badge(self) -> &'static str {
        match self {
            Self::Day => "DAY",
            Self::GoldenHour => "GOLD",
            Self::BlueHour => "BLUE",
            Self::Nautical => "NAUT",
            Self::Astronomical => "ASTR",
            Self::Night => "NITE",
        }
    }
}

/// Which half-day solar event group is currently most relevant on the unified OLED Sun page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SolarWindowKind {
    /// Morning / sunrise events of today.
    TodayMorning,
    /// Afternoon / sunset events of today.
    TodayEvening,
    /// Tonight's dusk has already passed -> tomorrow morning's dawn/sunrise group.
    TomorrowMorning,
}

impl SolarWindowKind {
    pub const fn tag(self) -> &'static str {
        match self {
            Self::TodayMorning => "AM",
            Self::TodayEvening => "PM",
            Self::TomorrowMorning => "AM+",
        }
    }

    pub const fn is_morning(self) -> bool {
        matches!(self, Self::TodayMorning | Self::TomorrowMorning)
    }
}

/// Computed twilight & photography hours snapshot for the 128x64 OLED Sun page.
///
/// All event times are local minutes since midnight (`0..1440`). `None` indicates
/// the sun does not cross that elevation on the target day (e.g. polar day/night).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SolarPanelInfo {
    pub elevation_deg: f32,
    pub phase: SolarPhase,
    pub window: SolarWindowKind,
    /// Sunrise (`AM`/`AM+`) or Sunset (`PM`) at `-0.833°`.
    pub sun_event_min: Option<u16>,
    /// Civil twilight (`-6°`): dawn (`AM`/`AM+`) or dusk (`PM`).
    pub civil_min: Option<u16>,
    /// Nautical twilight (`-12°`): dawn or dusk.
    pub nautical_min: Option<u16>,
    /// Astronomical twilight (`-18°`): dawn or dusk.
    pub astro_min: Option<u16>,
    /// Photography Blue Hour `(start_min, end_min)`:
    /// morning `-6° -> -4°`, evening `-4° -> -6°`.
    pub blue_hour: Option<(u16, u16)>,
    /// Photography Golden Hour `(start_min, end_min)`:
    /// morning `-4° -> +6°`, evening `+6° -> -4°`.
    pub golden_hour: Option<(u16, u16)>,
}

/// Compute local solar noon (minutes from local midnight, `0..1440`) for a local calendar day.
pub fn solar_noon_local_min(
    local_year: u16,
    local_month: u8,
    local_day: u8,
    tz_offset_min: i16,
    lon_deg: f64,
) -> f64 {
    let doy = day_of_year(local_year, local_month, local_day) as f64;
    let approx_local_noon = wrap_day_minutes(720.0 - 4.0 * lon_deg + tz_offset_min as f64);
    let approx_utc_noon = approx_local_noon - tz_offset_min as f64;
    let (eqtime, _) = spencer_eqtime_and_decl(local_year, doy + (approx_utc_noon / 60.0 - 12.0) / 24.0);
    wrap_day_minutes(720.0 - 4.0 * lon_deg - eqtime + tz_offset_min as f64)
}

/// Compute the local clock time (minutes from local midnight, `0..1440`) when the sun
/// crosses `target_elev_deg` on `(local_year, local_month, local_day)`.
///
/// Uses a 2-pass NOAA/Spencer refinement (~1 minute accuracy worldwide). Returns `None`
/// if the sun never reaches `target_elev_deg` on that day (polar day / polar night).
pub fn solar_crossing_local_min(
    local_year: u16,
    local_month: u8,
    local_day: u8,
    tz_offset_min: i16,
    lat_deg: f64,
    lon_deg: f64,
    target_elev_deg: f64,
    is_morning: bool,
) -> Option<u16> {
    if !lat_deg.is_finite()
        || !lon_deg.is_finite()
        || !(-90.0..=90.0).contains(&lat_deg)
        || !(-180.0..=180.0).contains(&lon_deg)
    {
        return None;
    }

    let doy = day_of_year(local_year, local_month, local_day) as f64;
    let lat_rad = lat_deg.clamp(-89.9, 89.9) * (PI / 180.0);
    let sin_lat = libm::sin(lat_rad);
    let cos_lat = libm::cos(lat_rad);
    let sin_target = libm::sin(target_elev_deg * (PI / 180.0));
    let tz = tz_offset_min as f64;

    // Pass 1: estimate around local solar noon
    let approx_local_noon = wrap_day_minutes(720.0 - 4.0 * lon_deg + tz);
    let (eq1, decl1) = spencer_eqtime_and_decl(
        local_year,
        doy + ((approx_local_noon - tz) / 60.0 - 12.0) / 24.0,
    );
    let denom1 = cos_lat * libm::cos(decl1);
    if libm::fabs(denom1) < 1e-9 {
        return None;
    }
    let cos_h1 = (sin_target - sin_lat * libm::sin(decl1)) / denom1;
    if !cos_h1.is_finite() || !(-1.0..=1.0).contains(&cos_h1) {
        return None;
    }
    let ha1_deg = libm::acos(cos_h1) * (180.0 / PI);
    let noon_local1 = wrap_day_minutes(720.0 - 4.0 * lon_deg - eq1 + tz);
    let event_local1 = noon_local1 + if is_morning { -4.0 * ha1_deg } else { 4.0 * ha1_deg };

    // Pass 2: refine equation of time & declination at the estimated crossing instant
    let (eq2, decl2) = spencer_eqtime_and_decl(
        local_year,
        doy + ((event_local1 - tz) / 60.0 - 12.0) / 24.0,
    );
    let denom2 = cos_lat * libm::cos(decl2);
    if libm::fabs(denom2) < 1e-9 {
        return None;
    }
    let cos_h2 = (sin_target - sin_lat * libm::sin(decl2)) / denom2;
    if !cos_h2.is_finite() || !(-1.0..=1.0).contains(&cos_h2) {
        return None;
    }
    let ha2_deg = libm::acos(cos_h2) * (180.0 / PI);
    let noon_local2 = wrap_day_minutes(720.0 - 4.0 * lon_deg - eq2 + tz);
    let event_local2 = noon_local2 + if is_morning { -4.0 * ha2_deg } else { 4.0 * ha2_deg };

    let rounded = libm::round(event_local2) as i32;
    Some(rounded.rem_euclid(1440) as u16)
}

#[derive(Clone, Copy)]
struct HalfDayEvents {
    sun_event_min: Option<u16>,
    civil_min: Option<u16>,
    nautical_min: Option<u16>,
    astro_min: Option<u16>,
    blue_hour: Option<(u16, u16)>,
    golden_hour: Option<(u16, u16)>,
}

fn compute_half_day_events(
    local_year: u16,
    local_month: u8,
    local_day: u8,
    tz_offset_min: i16,
    lat_deg: f64,
    lon_deg: f64,
    is_morning: bool,
) -> HalfDayEvents {
    let cross = |deg: f64| {
        solar_crossing_local_min(
            local_year,
            local_month,
            local_day,
            tz_offset_min,
            lat_deg,
            lon_deg,
            deg,
            is_morning,
        )
    };
    let sun_event_min = cross(SOLAR_ELEV_SUNRISE_SET_DEG);
    let civil_min = cross(SOLAR_ELEV_CIVIL_DEG);
    let nautical_min = cross(SOLAR_ELEV_NAUTICAL_DEG);
    let astro_min = cross(SOLAR_ELEV_ASTRONOMICAL_DEG);
    let minus4_min = cross(SOLAR_ELEV_BLUE_GOLDEN_DEG);
    let plus6_min = cross(SOLAR_ELEV_GOLDEN_TOP_DEG);

    let (blue_hour, golden_hour) = if is_morning {
        (civil_min.zip(minus4_min), minus4_min.zip(plus6_min))
    } else {
        (minus4_min.zip(civil_min), plus6_min.zip(minus4_min))
    };

    HalfDayEvents {
        sun_event_min,
        civil_min,
        nautical_min,
        astro_min,
        blue_hour,
        golden_hour,
    }
}

/// Compute the unified OLED Sun panel (twilight + photography Blue/Golden Hour) for the
/// current UTC timestamp, local timezone offset, and coordinates.
///
/// Automatically selects the most relevant half-day group:
/// - Before local solar noon -> today's morning (`AM`: dawn, sunrise, morning blue/golden)
/// - Solar noon through evening twilight (+15 min grace) -> today's evening (`PM`: golden, sunset, blue, dusk)
/// - Late night after evening twilight -> tomorrow's morning (`AM+`)
pub fn compute_solar_panel(
    utc_year: u16,
    utc_month: u8,
    utc_day: u8,
    utc_hour: u8,
    utc_minute: u8,
    tz_offset_min: i16,
    lat_deg: f64,
    lon_deg: f64,
) -> Option<SolarPanelInfo> {
    if !lat_deg.is_finite()
        || !lon_deg.is_finite()
        || !(-90.0..=90.0).contains(&lat_deg)
        || !(-180.0..=180.0).contains(&lon_deg)
    {
        return None;
    }

    let elevation_deg =
        solar_elevation_deg(utc_year, utc_month, utc_day, utc_hour, utc_minute, lat_deg, lon_deg);
    let phase = SolarPhase::from_elevation(elevation_deg);

    // Convert UTC date/time + tz_offset_min into local calendar date + minute of day
    let utc_min = (utc_hour as i32) * 60 + (utc_minute as i32);
    let raw_local_min = utc_min + (tz_offset_min as i32);
    let (local_year, local_month, local_day, now_local_min) = if raw_local_min < 0 {
        let (y, m, d) = prev_calendar_day(utc_year, utc_month, utc_day);
        (y, m, d, (raw_local_min + 1440) as u16)
    } else if raw_local_min >= 1440 {
        let (y, m, d) = next_calendar_day(utc_year, utc_month, utc_day);
        (y, m, d, (raw_local_min - 1440) as u16)
    } else {
        (utc_year, utc_month, utc_day, raw_local_min as u16)
    };

    let noon_min = solar_noon_local_min(local_year, local_month, local_day, tz_offset_min, lon_deg)
        as u16;

    let (window, ev) = if now_local_min < noon_min {
        (
            SolarWindowKind::TodayMorning,
            compute_half_day_events(
                local_year,
                local_month,
                local_day,
                tz_offset_min,
                lat_deg,
                lon_deg,
                true,
            ),
        )
    } else {
        let pm = compute_half_day_events(
            local_year,
            local_month,
            local_day,
            tz_offset_min,
            lat_deg,
            lon_deg,
            false,
        );
        // Latest PM twilight threshold; if a summer dusk wrapped past midnight (m <= noon_min),
        // keep showing PM until midnight.
        let latest_pm = pm
            .astro_min
            .or(pm.nautical_min)
            .or(pm.civil_min)
            .or(pm.sun_event_min);
        let pm_cutoff: u16 = match latest_pm {
            Some(m) if m <= noon_min => 1439,
            Some(m) => m.saturating_add(15).min(1439),
            None => 21 * 60,
        };
        if now_local_min <= pm_cutoff {
            (SolarWindowKind::TodayEvening, pm)
        } else {
            let (ty, tm, td) = next_calendar_day(local_year, local_month, local_day);
            (
                SolarWindowKind::TomorrowMorning,
                compute_half_day_events(ty, tm, td, tz_offset_min, lat_deg, lon_deg, true),
            )
        }
    };

    Some(SolarPanelInfo {
        elevation_deg,
        phase,
        window,
        sun_event_min: ev.sun_event_min,
        civil_min: ev.civil_min,
        nautical_min: ev.nautical_min,
        astro_min: ev.astro_min,
        blue_hour: ev.blue_hour,
        golden_hour: ev.golden_hour,
    })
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
