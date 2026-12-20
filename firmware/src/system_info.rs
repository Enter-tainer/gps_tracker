use core::sync::atomic::{AtomicU32, Ordering};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::mutex::Mutex;

use crate::gnss::nmea_stream::GnssDisplaySnapshot;

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Default)]
pub enum GpsState {
    #[default]
    S0Initializing = 0,
    S1GpsSearchingFix = 1,
    S2IdleGpsOff = 2,
    S3TrackingFixed = 3,
    S4AnalyzingStillness = 4,
    S5AgnssProcessing = 5,
}

#[derive(Clone, Copy, Debug)]
pub struct SystemInfo {
    pub latitude: f64,
    pub longitude: f64,
    pub altitude: f32,
    pub satellites: u32,
    pub hdop: f32,
    pub speed: f32,
    pub course: f32,
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub location_valid: bool,
    pub date_time_valid: bool,
    pub battery_voltage: f32,
    pub gps_state: GpsState,
    pub is_stationary: bool,
    pub keep_alive_remaining_s: u16,
    pub battery_percent: u8,
    pub temperature_c: f32,
    pub pressure_pa: f32,
}

impl SystemInfo {
    pub const fn new() -> Self {
        Self {
            latitude: 0.0,
            longitude: 0.0,
            altitude: 0.0,
            satellites: 0,
            hdop: 99.9,
            speed: 0.0,
            course: 0.0,
            year: 0,
            month: 0,
            day: 0,
            hour: 0,
            minute: 0,
            second: 0,
            location_valid: false,
            date_time_valid: false,
            battery_voltage: -1.0,
            gps_state: GpsState::S0Initializing,
            is_stationary: false,
            keep_alive_remaining_s: 0,
            battery_percent: 0,
            temperature_c: f32::NAN,
            pressure_pa: f32::NAN,
        }
    }
}

pub static SYSTEM_INFO: Mutex<CriticalSectionRawMutex, SystemInfo> = Mutex::new(SystemInfo::new());

/// Extra display-only GNSS diagnostics (kept separate from the 63-byte BLE `SystemInfo` wire format).
#[derive(Clone, Copy, Debug)]
pub struct DisplayTelemetry {
    pub epe_2d_m: Option<f32>,
    pub epe_3d_m: Option<f32>,
    /// True while tracking an urban-canyon `Coarse` fallback fix (OLED renders `~FIX`).
    pub fix_coarse: bool,
    pub sky: GnssDisplaySnapshot,
    /// Last valid UTC timestamp anchor `(unix_secs, monotonic_ms)` retained across GNSS sleep
    /// so auto-brightness still knows day/night when woken indoors during `S2IdleGpsOff`.
    pub last_utc_anchor: Option<(u64, u64)>,
    /// Last valid `(latitude_deg, longitude_deg)` retained across GNSS sleep for solar elevation.
    pub last_coords: Option<(f64, f64)>,
}

impl DisplayTelemetry {
    pub const fn new() -> Self {
        Self {
            epe_2d_m: None,
            epe_3d_m: None,
            fix_coarse: false,
            sky: GnssDisplaySnapshot::empty(),
            last_utc_anchor: None,
            last_coords: None,
        }
    }
}

pub static DISPLAY_TELEM: Mutex<CriticalSectionRawMutex, DisplayTelemetry> =
    Mutex::new(DisplayTelemetry::new());

static FLASH_USED_KB: AtomicU32 = AtomicU32::new(0);
static FLASH_TOTAL_KB: AtomicU32 = AtomicU32::new(0);

#[allow(dead_code)]
pub fn set_flash_usage_kb(used_kb: u32, total_kb: u32) {
    FLASH_USED_KB.store(used_kb, Ordering::Relaxed);
    FLASH_TOTAL_KB.store(total_kb, Ordering::Relaxed);
}

#[allow(dead_code)]
pub fn flash_usage_kb() -> (u32, u32) {
    (
        FLASH_USED_KB.load(Ordering::Relaxed),
        FLASH_TOTAL_KB.load(Ordering::Relaxed),
    )
}

pub const SYSTEM_INFO_VERSION: u8 = 2;
pub const SYSTEM_INFO_SERIALIZED_LEN: usize = 63;

pub fn serialize_system_info(
    info: &SystemInfo,
    out: &mut [u8; SYSTEM_INFO_SERIALIZED_LEN],
) -> usize {
    let mut offset = 0;

    // V2 format: version byte + 50 legacy bytes + keep_alive + new fields
    out[offset] = SYSTEM_INFO_VERSION;
    offset += 1;

    // Legacy 50 bytes (master format)
    out[offset..offset + 8].copy_from_slice(&info.latitude.to_le_bytes());
    offset += 8;
    out[offset..offset + 8].copy_from_slice(&info.longitude.to_le_bytes());
    offset += 8;
    out[offset..offset + 4].copy_from_slice(&info.altitude.to_le_bytes());
    offset += 4;
    out[offset..offset + 4].copy_from_slice(&info.satellites.to_le_bytes());
    offset += 4;
    out[offset..offset + 4].copy_from_slice(&info.hdop.to_le_bytes());
    offset += 4;
    out[offset..offset + 4].copy_from_slice(&info.speed.to_le_bytes());
    offset += 4;
    out[offset..offset + 4].copy_from_slice(&info.course.to_le_bytes());
    offset += 4;
    out[offset..offset + 2].copy_from_slice(&info.year.to_le_bytes());
    offset += 2;
    out[offset] = info.month;
    offset += 1;
    out[offset] = info.day;
    offset += 1;
    out[offset] = info.hour;
    offset += 1;
    out[offset] = info.minute;
    offset += 1;
    out[offset] = info.second;
    offset += 1;
    out[offset] = u8::from(info.location_valid);
    offset += 1;
    out[offset] = u8::from(info.date_time_valid);
    offset += 1;
    out[offset..offset + 4].copy_from_slice(&info.battery_voltage.to_le_bytes());
    offset += 4;
    out[offset] = info.gps_state as u8;
    offset += 1;

    // V2 new fields
    out[offset..offset + 2].copy_from_slice(&info.keep_alive_remaining_s.to_le_bytes());
    offset += 2;
    out[offset] = info.battery_percent;
    offset += 1;
    out[offset] = u8::from(info.is_stationary);
    offset += 1;
    out[offset..offset + 4].copy_from_slice(&info.temperature_c.to_le_bytes());
    offset += 4;
    out[offset..offset + 4].copy_from_slice(&info.pressure_pa.to_le_bytes());
    offset += 4;

    offset
}
