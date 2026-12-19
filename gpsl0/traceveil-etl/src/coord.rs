//! Coordinate transforms & Web Mercator tile math.
//! Single source of truth shared between Web (WASM) and iOS (XCFramework).

use core::f64::consts::PI;

pub const EARTH_RADIUS_M: f64 = 6_371_000.0;
pub const EARTH_CIRCUMFERENCE_KM: f64 = 40_075.016_686;
const KRASOVSKY_A: f64 = 6_378_245.0;
const KRASOVSKY_EE: f64 = 0.006_693_421_622_965_943;

#[inline]
pub fn out_of_china(lat: f64, lon: f64) -> bool {
    !(72.004..=137.8347).contains(&lon) || !(0.8293..=55.8271).contains(&lat)
}

fn transform_lat(x: f64, y: f64) -> f64 {
    let mut ret = -100.0 + 2.0 * x + 3.0 * y + 0.2 * y * y + 0.1 * x * y + 0.2 * x.abs().sqrt();
    ret += ((20.0 * (6.0 * x * PI).sin() + 20.0 * (2.0 * x * PI).sin()) * 2.0) / 3.0;
    ret += ((20.0 * (y * PI).sin() + 40.0 * ((y / 3.0) * PI).sin()) * 2.0) / 3.0;
    ret += ((160.0 * ((y / 12.0) * PI).sin() + 320.0 * ((y * PI) / 30.0).sin()) * 2.0) / 3.0;
    ret
}

fn transform_lon(x: f64, y: f64) -> f64 {
    let mut ret = 300.0 + x + 2.0 * y + 0.1 * x * x + 0.1 * x * y + 0.1 * x.abs().sqrt();
    ret += ((20.0 * (6.0 * x * PI).sin() + 20.0 * (2.0 * x * PI).sin()) * 2.0) / 3.0;
    ret += ((20.0 * (x * PI).sin() + 40.0 * ((x / 3.0) * PI).sin()) * 2.0) / 3.0;
    ret += ((150.0 * ((x / 12.0) * PI).sin() + 300.0 * ((x / 30.0) * PI).sin()) * 2.0) / 3.0;
    ret
}

pub fn wgs84_to_gcj02(lat: f64, lon: f64) -> (f64, f64) {
    if out_of_china(lat, lon) {
        return (lat, lon);
    }
    let mut d_lat = transform_lat(lon - 105.0, lat - 35.0);
    let mut d_lon = transform_lon(lon - 105.0, lat - 35.0);
    let rad_lat = (lat / 180.0) * PI;
    let s = rad_lat.sin();
    let magic = 1.0 - KRASOVSKY_EE * s * s;
    let sqrt_magic = magic.sqrt();
    d_lat = (d_lat * 180.0) / (((KRASOVSKY_A * (1.0 - KRASOVSKY_EE)) / (magic * sqrt_magic)) * PI);
    d_lon = (d_lon * 180.0) / ((KRASOVSKY_A / sqrt_magic) * rad_lat.cos() * PI);
    (lat + d_lat, lon + d_lon)
}

pub fn gcj02_to_wgs84(lat: f64, lon: f64) -> (f64, f64) {
    if out_of_china(lat, lon) {
        return (lat, lon);
    }
    let (g_lat, g_lon) = wgs84_to_gcj02(lat, lon);
    (lat * 2.0 - g_lat, lon * 2.0 - g_lon)
}

#[inline]
pub fn clamp_mercator_lat(lat: f64) -> f64 {
    lat.clamp(-85.05112878, 85.05112878)
}

#[inline]
pub fn lat_lon_to_tile_fractional(lat: f64, lon: f64, zoom: u32) -> (f64, f64) {
    let n = (1u64 << zoom) as f64;
    let clamped = clamp_mercator_lat(lat);
    let lat_rad = (clamped * PI) / 180.0;
    let fx = ((lon + 180.0) / 360.0) * n;
    let fy = ((1.0 - (lat_rad.tan() + 1.0 / lat_rad.cos()).ln() / PI) / 2.0) * n;
    (fx, fy)
}

#[inline]
pub fn tile_xy_to_lat_lon(tx: f64, ty: f64, zoom: u32) -> (f64, f64) {
    let n = (1u64 << zoom) as f64;
    let lon = (tx / n) * 360.0 - 180.0;
    let lat_rad = (PI * (1.0 - (2.0 * ty) / n)).sinh().atan();
    let lat = (lat_rad * 180.0) / PI;
    (lat, lon)
}

#[inline]
pub fn encode_tile_key(tx: u32, ty: u32) -> u32 {
    ((tx & 0xFFFF) << 16) | (ty & 0xFFFF)
}

#[inline]
pub fn decode_tile_key(key: u32) -> (u32, u32) {
    ((key >> 16) & 0xFFFF, key & 0xFFFF)
}

#[inline]
pub fn haversine_meters(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let d_lat = ((lat2 - lat1) * PI) / 180.0;
    let d_lon = ((lon2 - lon1) * PI) / 180.0;
    let s1 = (d_lat / 2.0).sin();
    let s2 = (d_lon / 2.0).sin();
    let a = s1 * s1 + ((lat1 * PI) / 180.0).cos() * ((lat2 * PI) / 180.0).cos() * s2 * s2;
    2.0 * EARTH_RADIUS_M * a.sqrt().atan2((1.0 - a).max(0.0).sqrt())
}

#[inline]
pub fn cell_area_km2_at_tile_y(ty: u32, cell_zoom: u32, tile_zoom: u32) -> f64 {
    let (lat, _) = tile_xy_to_lat_lon(0.0, ty as f64 + 0.5, tile_zoom);
    let cell_side_km =
        (EARTH_CIRCUMFERENCE_KM * ((lat * PI) / 180.0).cos()) / ((1u64 << cell_zoom) as f64);
    cell_side_km * cell_side_km
}
