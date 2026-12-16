//! GPZ (V1/V2) & GPSL0 codec helpers, track statistics, RDP overview simplification, and point series.

use gpsl0_core::{decode as gpsl0_decode, encode as gpsl0_encode, EncodeOptions, QuantumSpec};
use serde::{Deserialize, Serialize};

use crate::coord::haversine_meters;

const FULL_BLOCK_INTERVAL: usize = 64;
const INT32_MAX: i64 = 0x7FFF_FFFF;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GpsPoint {
    pub timestamp: u32,
    pub lat_1e7: i32,
    pub lon_1e7: i32,
    pub alt_1e1: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComputedTrackSummary {
    pub point_count: usize,
    pub distance_m: f64,
    pub duration_s: u32,
    pub elev_gain_m: f64,
    pub min_ele: f64,
    pub max_ele: f64,
    pub start_time: u32,
    pub end_time: u32,
    pub min_lat: f64,
    pub max_lat: f64,
    pub min_lon: f64,
    pub max_lon: f64,
    pub overview_coords: Vec<Vec<[f64; 2]>>,
}

#[inline]
pub fn is_gpsl0_bytes(bytes: &[u8]) -> bool {
    bytes.len() >= 4 && &bytes[0..4] == b"GPL0"
}

fn write_zigzag_varint(out: &mut Vec<u8>, value: i32) {
    let mut u = ((value << 1) ^ (value >> 31)) as u32;
    while u >= 0x80 {
        out.push(((u & 0x7F) as u8) | 0x80);
        u >>= 7;
    }
    out.push(u as u8);
}

fn read_varint_s32(bytes: &[u8], offset: &mut usize) -> Result<i32, ()> {
    let mut unsigned_val: u32 = 0;
    let mut shift = 0u32;
    for _ in 0..5 {
        if *offset >= bytes.len() {
            return Err(());
        }
        let byte = bytes[*offset];
        *offset += 1;
        unsigned_val |= ((byte & 0x7F) as u32) << shift;
        shift += 7;
        if (byte & 0x80) == 0 {
            return Ok(((unsigned_val >> 1) as i32) ^ -((unsigned_val & 1) as i32));
        }
    }
    Err(())
}

pub fn encode_gpz_v2(points: &[GpsPoint]) -> Vec<u8> {
    if points.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(points.len() * 6);
    let mut prev: Option<GpsPoint> = None;
    let mut delta_run: usize = 0;

    let push_full = |out: &mut Vec<u8>, pt: GpsPoint| {
        out.push(0xFE);
        out.extend_from_slice(&pt.timestamp.to_le_bytes());
        out.extend_from_slice(&pt.lat_1e7.to_le_bytes());
        out.extend_from_slice(&pt.lon_1e7.to_le_bytes());
        out.extend_from_slice(&pt.alt_1e1.to_le_bytes());
    };

    for &pt in points {
        let Some(p) = prev else {
            push_full(&mut out, pt);
            prev = Some(pt);
            delta_run = 0;
            continue;
        };
        if delta_run >= FULL_BLOCK_INTERVAL {
            push_full(&mut out, pt);
            prev = Some(pt);
            delta_run = 0;
            continue;
        }
        let d_ts = pt.timestamp as i64 - p.timestamp as i64;
        let d_lat = pt.lat_1e7 as i64 - p.lat_1e7 as i64;
        let d_lon = pt.lon_1e7 as i64 - p.lon_1e7 as i64;
        let d_alt = pt.alt_1e1 as i64 - p.alt_1e1 as i64;

        if d_ts.abs() > INT32_MAX
            || d_lat.abs() > INT32_MAX
            || d_lon.abs() > INT32_MAX
            || d_alt.abs() > INT32_MAX
        {
            push_full(&mut out, pt);
            prev = Some(pt);
            delta_run = 0;
            continue;
        }

        let mut flags = 0u8;
        if d_ts != 0 {
            flags |= 0x08;
        }
        if d_lat != 0 {
            flags |= 0x04;
        }
        if d_lon != 0 {
            flags |= 0x02;
        }
        if d_alt != 0 {
            flags |= 0x01;
        }
        out.push(0x10 | flags);
        if d_ts != 0 {
            write_zigzag_varint(&mut out, d_ts as i32);
        }
        if d_lat != 0 {
            write_zigzag_varint(&mut out, d_lat as i32);
        }
        if d_lon != 0 {
            write_zigzag_varint(&mut out, d_lon as i32);
        }
        if d_alt != 0 {
            write_zigzag_varint(&mut out, d_alt as i32);
        }

        prev = Some(pt);
        delta_run += 1;
    }
    out
}

pub fn decode_gpz(bytes: &[u8]) -> Vec<GpsPoint> {
    let mut points = Vec::new();
    if bytes.is_empty() {
        return points;
    }

    let mut offset = 0usize;
    let mut prev_v1: Option<GpsPoint> = None;
    let mut prev_v2: Option<GpsPoint> = None;
    let mut cur_ver: u8 = 0; // 1 = V1, 2 = V2

    while offset < bytes.len() {
        let start_off = offset;
        let header = bytes[offset];
        offset += 1;

        let parsed: Result<GpsPoint, ()> = if header == 0xFF {
            if offset + 16 > bytes.len() {
                Err(())
            } else {
                let ts = u32::from_le_bytes([
                    bytes[offset],
                    bytes[offset + 1],
                    bytes[offset + 2],
                    bytes[offset + 3],
                ]);
                let lat = i32::from_le_bytes([
                    bytes[offset + 4],
                    bytes[offset + 5],
                    bytes[offset + 6],
                    bytes[offset + 7],
                ])
                .wrapping_mul(100);
                let lon = i32::from_le_bytes([
                    bytes[offset + 8],
                    bytes[offset + 9],
                    bytes[offset + 10],
                    bytes[offset + 11],
                ])
                .wrapping_mul(100);
                let alt = i32::from_le_bytes([
                    bytes[offset + 12],
                    bytes[offset + 13],
                    bytes[offset + 14],
                    bytes[offset + 15],
                ]);
                offset += 16;
                let pt = GpsPoint {
                    timestamp: ts,
                    lat_1e7: lat,
                    lon_1e7: lon,
                    alt_1e1: alt,
                };
                cur_ver = 1;
                prev_v1 = Some(pt);
                Ok(pt)
            }
        } else if header == 0xFE {
            if offset + 16 > bytes.len() {
                Err(())
            } else {
                let ts = u32::from_le_bytes([
                    bytes[offset],
                    bytes[offset + 1],
                    bytes[offset + 2],
                    bytes[offset + 3],
                ]);
                let lat = i32::from_le_bytes([
                    bytes[offset + 4],
                    bytes[offset + 5],
                    bytes[offset + 6],
                    bytes[offset + 7],
                ]);
                let lon = i32::from_le_bytes([
                    bytes[offset + 8],
                    bytes[offset + 9],
                    bytes[offset + 10],
                    bytes[offset + 11],
                ]);
                let alt = i32::from_le_bytes([
                    bytes[offset + 12],
                    bytes[offset + 13],
                    bytes[offset + 14],
                    bytes[offset + 15],
                ]);
                offset += 16;
                let pt = GpsPoint {
                    timestamp: ts,
                    lat_1e7: lat,
                    lon_1e7: lon,
                    alt_1e1: alt,
                };
                cur_ver = 2;
                prev_v2 = Some(pt);
                Ok(pt)
            }
        } else if (header & 0xF0) == 0x00 {
            if cur_ver != 1 {
                Err(())
            } else if let Some(mut pt) = prev_v1 {
                let flags = header & 0x0F;
                let mut ok = true;
                if ((flags >> 3) & 1) != 0 {
                    match read_varint_s32(bytes, &mut offset) {
                        Ok(d) => pt.timestamp = pt.timestamp.wrapping_add(d as u32),
                        Err(()) => ok = false,
                    }
                }
                if ok && ((flags >> 2) & 1) != 0 {
                    match read_varint_s32(bytes, &mut offset) {
                        Ok(d) => pt.lat_1e7 = pt.lat_1e7.wrapping_add(d.wrapping_mul(100)),
                        Err(()) => ok = false,
                    }
                }
                if ok && ((flags >> 1) & 1) != 0 {
                    match read_varint_s32(bytes, &mut offset) {
                        Ok(d) => pt.lon_1e7 = pt.lon_1e7.wrapping_add(d.wrapping_mul(100)),
                        Err(()) => ok = false,
                    }
                }
                if ok && (flags & 1) != 0 {
                    match read_varint_s32(bytes, &mut offset) {
                        Ok(d) => pt.alt_1e1 = pt.alt_1e1.wrapping_add(d),
                        Err(()) => ok = false,
                    }
                }
                if ok {
                    prev_v1 = Some(pt);
                    Ok(pt)
                } else {
                    Err(())
                }
            } else {
                Err(())
            }
        } else if (header & 0xF0) == 0x10 {
            if cur_ver != 2 {
                Err(())
            } else if let Some(mut pt) = prev_v2 {
                let flags = header & 0x0F;
                let mut ok = true;
                if ((flags >> 3) & 1) != 0 {
                    match read_varint_s32(bytes, &mut offset) {
                        Ok(d) => pt.timestamp = pt.timestamp.wrapping_add(d as u32),
                        Err(()) => ok = false,
                    }
                }
                if ok && ((flags >> 2) & 1) != 0 {
                    match read_varint_s32(bytes, &mut offset) {
                        Ok(d) => pt.lat_1e7 = pt.lat_1e7.wrapping_add(d),
                        Err(()) => ok = false,
                    }
                }
                if ok && ((flags >> 1) & 1) != 0 {
                    match read_varint_s32(bytes, &mut offset) {
                        Ok(d) => pt.lon_1e7 = pt.lon_1e7.wrapping_add(d),
                        Err(()) => ok = false,
                    }
                }
                if ok && (flags & 1) != 0 {
                    match read_varint_s32(bytes, &mut offset) {
                        Ok(d) => pt.alt_1e1 = pt.alt_1e1.wrapping_add(d),
                        Err(()) => ok = false,
                    }
                }
                if ok {
                    prev_v2 = Some(pt);
                    Ok(pt)
                } else {
                    Err(())
                }
            } else {
                Err(())
            }
        } else {
            Err(())
        };

        match parsed {
            Ok(pt) => points.push(pt),
            Err(()) => {
                if offset <= start_off {
                    offset = start_off + 1;
                } else {
                    break;
                }
            }
        }
    }

    points
}

pub fn decode_any_track(bytes: &[u8]) -> Result<(Vec<GpsPoint>, bool), String> {
    if is_gpsl0_bytes(bytes) {
        let tr = gpsl0_decode(bytes).map_err(|e| e.to_string())?;
        let n = tr.t.len();
        let mut pts = Vec::with_capacity(n);
        for i in 0..n {
            pts.push(GpsPoint {
                timestamp: tr.t[i] as u32,
                lat_1e7: tr.lat[i],
                lon_1e7: tr.lon[i],
                alt_1e1: tr.alt[i],
            });
        }
        Ok((pts, true))
    } else {
        Ok((decode_gpz(bytes), false))
    }
}

pub fn encode_gpsl0_default(points: &[GpsPoint]) -> Result<Vec<u8>, String> {
    let n = points.len();
    let mut t = Vec::with_capacity(n);
    let mut lat = Vec::with_capacity(n);
    let mut lon = Vec::with_capacity(n);
    let mut alt = Vec::with_capacity(n);
    for p in points {
        t.push(p.timestamp as i32);
        lat.push(p.lat_1e7);
        lon.push(p.lon_1e7);
        alt.push(p.alt_1e1);
    }
    let opts = EncodeOptions {
        version: 2,
        model_id: Some(22),
        coord_quantum: QuantumSpec::Auto,
        alt_quantum: QuantumSpec::Auto,
        block_points: None,
        sync_blocks: 0,
        alt_mode: None,
        coord_mode: None,
    };
    gpsl0_encode(&t, &lat, &lon, &alt, &opts).map_err(|e| e.to_string())
}

fn perpendicular_distance(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let mag_sq = dx * dx + dy * dy;
    if mag_sq == 0.0 {
        return (p[0] - a[0]).hypot(p[1] - a[1]);
    }
    let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / mag_sq).clamp(0.0, 1.0);
    (p[0] - (a[0] + t * dx)).hypot(p[1] - (a[1] + t * dy))
}

fn rdp_simplify(coords: &[[f64; 2]], epsilon: f64) -> Vec<[f64; 2]> {
    if coords.len() <= 2 {
        return coords.to_vec();
    }
    let mut keep = vec![false; coords.len()];
    keep[0] = true;
    keep[coords.len() - 1] = true;

    let mut stack = vec![(0usize, coords.len() - 1)];
    while let Some((start, end)) = stack.pop() {
        if end - start <= 1 {
            continue;
        }
        let mut max_dist = 0.0f64;
        let mut max_idx: Option<usize> = None;
        for i in (start + 1)..end {
            let d = perpendicular_distance(coords[i], coords[start], coords[end]);
            if d > max_dist {
                max_dist = d;
                max_idx = Some(i);
            }
        }
        if max_dist > epsilon {
            if let Some(idx) = max_idx {
                keep[idx] = true;
                stack.push((start, idx));
                stack.push((idx, end));
            }
        }
    }

    let mut result = Vec::new();
    for (i, &c) in coords.iter().enumerate() {
        if keep[i] {
            result.push(c);
        }
    }
    result
}

pub fn compute_track_summary(points: &[GpsPoint]) -> ComputedTrackSummary {
    if points.is_empty() {
        return ComputedTrackSummary {
            point_count: 0,
            distance_m: 0.0,
            duration_s: 0,
            elev_gain_m: 0.0,
            min_ele: 0.0,
            max_ele: 0.0,
            start_time: 0,
            end_time: 0,
            min_lat: 0.0,
            max_lat: 0.0,
            min_lon: 0.0,
            max_lon: 0.0,
            overview_coords: Vec::new(),
        };
    }

    let mut distance_m = 0.0f64;
    let mut elev_gain_m = 0.0f64;
    let first_ele = points[0].alt_1e1 as f64 / 10.0;
    let mut min_ele = first_ele;
    let mut max_ele = first_ele;
    let mut ele_ref = first_ele;

    let mut min_lat = 90.0f64;
    let mut max_lat = -90.0f64;
    let mut min_lon = 180.0f64;
    let mut max_lon = -180.0f64;

    let mut start_time = points[0].timestamp;
    let mut end_time = points[0].timestamp;

    let mut segments: Vec<Vec<[f64; 2]>> = Vec::new();
    let mut current_seg: Vec<[f64; 2]> = Vec::new();

    for i in 0..points.len() {
        let p = points[i];
        let lat = p.lat_1e7 as f64 / 1e7;
        let lon = p.lon_1e7 as f64 / 1e7;
        let ele = p.alt_1e1 as f64 / 10.0;

        if lat < min_lat {
            min_lat = lat;
        }
        if lat > max_lat {
            max_lat = lat;
        }
        if lon < min_lon {
            min_lon = lon;
        }
        if lon > max_lon {
            max_lon = lon;
        }
        if ele < min_ele {
            min_ele = ele;
        }
        if ele > max_ele {
            max_ele = ele;
        }
        if p.timestamp < start_time {
            start_time = p.timestamp;
        }
        if p.timestamp > end_time {
            end_time = p.timestamp;
        }

        if ele - ele_ref >= 3.0 {
            elev_gain_m += ele - ele_ref;
            ele_ref = ele;
        } else if ele_ref - ele >= 3.0 {
            ele_ref = ele;
        }

        if i > 0 {
            let prev = points[i - 1];
            let seg_dist = haversine_meters(
                prev.lat_1e7 as f64 / 1e7,
                prev.lon_1e7 as f64 / 1e7,
                lat,
                lon,
            );
            if seg_dist <= 5000.0 {
                distance_m += seg_dist;
            }
            if seg_dist > 2000.0 && !current_seg.is_empty() {
                if current_seg.len() >= 2 {
                    segments.push(core::mem::take(&mut current_seg));
                } else {
                    current_seg.clear();
                }
            }
        }

        current_seg.push([(lon * 1e5).round() / 1e5, (lat * 1e5).round() / 1e5]);
    }
    if current_seg.len() >= 2 || (segments.is_empty() && current_seg.len() == 1) {
        segments.push(current_seg);
    }

    let mut epsilon = 0.00015f64;
    let mut simplified: Vec<Vec<[f64; 2]>> = segments
        .iter()
        .map(|s| rdp_simplify(s, epsilon))
        .collect();
    let mut total_verts: usize = simplified.iter().map(|s| s.len()).sum();
    let mut guard = 0u32;
    while total_verts > 260 && guard < 12 {
        epsilon *= 1.65;
        simplified = segments
            .iter()
            .map(|s| rdp_simplify(s, epsilon))
            .collect();
        total_verts = simplified.iter().map(|s| s.len()).sum();
        guard += 1;
    }

    ComputedTrackSummary {
        point_count: points.len(),
        distance_m: (distance_m * 10.0).round() / 10.0,
        duration_s: end_time.saturating_sub(start_time),
        elev_gain_m: (elev_gain_m * 10.0).round() / 10.0,
        min_ele: (min_ele * 10.0).round() / 10.0,
        max_ele: (max_ele * 10.0).round() / 10.0,
        start_time,
        end_time,
        min_lat,
        max_lat,
        min_lon,
        max_lon,
        overview_coords: simplified,
    }
}
