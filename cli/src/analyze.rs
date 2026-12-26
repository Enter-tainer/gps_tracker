use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use traceveil_etl::coord::{gcj02_to_wgs84, haversine_meters};

use crate::api::AgentTrackItem;
use crate::error::{CliError, Result};
use crate::output::to_iso_utc;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CoordSystem {
    #[default]
    Wgs84,
    Gcj02,
}

impl CoordSystem {
    pub fn as_str(self) -> &'static str {
        match self {
            CoordSystem::Wgs84 => "wgs84",
            CoordSystem::Gcj02 => "gcj02",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "wgs84" => Some(CoordSystem::Wgs84),
            "gcj02" => Some(CoordSystem::Gcj02),
            _ => None,
        }
    }
}

impl std::str::FromStr for CoordSystem {
    type Err = CliError;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        CoordSystem::parse(s).ok_or_else(|| {
            CliError::InvalidArgs(format!("Invalid --coord \"{s}\". Expected wgs84 or gcj02."))
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DecodedPoint {
    pub ts: u32,
    pub lat: f64,
    pub lon: f64,
    pub alt: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StopCluster {
    pub index: usize,
    pub start_ts: i64,
    pub end_ts: i64,
    pub start_iso: String,
    pub end_iso: String,
    pub duration_s: i64,
    pub lat: f64,
    pub lon: f64,
    pub point_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MovingSegment {
    pub index: usize,
    pub start_ts: i64,
    pub end_ts: i64,
    pub start_iso: String,
    pub end_iso: String,
    pub duration_s: i64,
    pub distance_m: i64,
    pub distance_km: f64,
    pub avg_speed_kmh: f64,
    pub elev_gain_m: i64,
    pub inferred_mode: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TrackWaypoint {
    pub ts: u32,
    pub iso: String,
    pub lat: f64,
    pub lon: f64,
    pub alt: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TrackAnalysisSummary {
    pub point_count: usize,
    pub start_ts: Option<i64>,
    pub end_ts: Option<i64>,
    pub start_iso: Option<String>,
    pub end_iso: Option<String>,
    pub duration_s: i64,
    pub distance_m: i64,
    pub distance_km: f64,
    pub elev_gain_m: i64,
    pub min_alt_m: Option<f64>,
    pub max_alt_m: Option<f64>,
    pub max_speed_kmh: f64,
    pub avg_moving_speed_kmh: f64,
    pub stops: Vec<StopCluster>,
    pub segments: Vec<MovingSegment>,
    pub waypoints: Vec<TrackWaypoint>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TimestampLocationResult {
    pub mode: String,
    pub target_ts: i64,
    pub target_iso: String,
    pub lat: Option<f64>,
    pub lon: Option<f64>,
    pub alt: Option<f64>,
    pub speed_kmh: Option<f64>,
    pub delta_s: Option<i64>,
    pub nearest_point_ts: Option<i64>,
    pub nearest_point_iso: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ExactBboxResult {
    pub matched_points: usize,
    pub first_ts: i64,
    pub last_ts: i64,
    pub first_iso: String,
    pub last_iso: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProximityVisit {
    pub enter_ts: i64,
    pub exit_ts: i64,
    pub enter_iso: String,
    pub exit_iso: String,
    pub dwell_s: i64,
    pub point_count: usize,
    pub min_distance_m: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ExactProximityResult {
    pub min_distance_m: f64,
    pub closest_ts: i64,
    pub closest_iso: String,
    pub closest_lat: f64,
    pub closest_lon: f64,
    pub within_radius: bool,
    pub visits: Vec<ProximityVisit>,
}

#[derive(Debug, Clone, Copy)]
pub struct AnalyzeTrackOptions {
    pub stop_radius_m: f64,
    pub stop_min_duration_s: f64,
    pub max_waypoints: usize,
}

impl Default for AnalyzeTrackOptions {
    fn default() -> Self {
        Self {
            stop_radius_m: 100.0,
            stop_min_duration_s: 300.0,
            max_waypoints: 24,
        }
    }
}

/// JS Math.round semantics: half-way cases round toward +infinity.
#[inline]
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

fn round_to(value: f64, digits: i32) -> f64 {
    let factor = 10f64.powi(digits);
    js_round(value * factor) / factor
}

fn to_iso(ts: i64) -> String {
    to_iso_utc(ts)
}

pub fn normalize_coord_input(lat: f64, lon: f64, coord: CoordSystem) -> (f64, f64) {
    match coord {
        CoordSystem::Gcj02 => gcj02_to_wgs84(lat, lon),
        CoordSystem::Wgs84 => (lat, lon),
    }
}

pub fn decode_track_points(bytes: &[u8]) -> Result<Vec<DecodedPoint>> {
    let decoded = gpsl0_core::decode(bytes)
        .map_err(|e| CliError::Message(format!("Failed to decode GPSL0 track: {e}")))?;
    let n = decoded.t.len();
    let mut points = Vec::with_capacity(n);
    for i in 0..n {
        points.push(DecodedPoint {
            ts: decoded.t[i] as u32,
            lat: round_to(decoded.lat[i] as f64 / 1e7, 7),
            lon: round_to(decoded.lon[i] as f64 / 1e7, 7),
            alt: round_to(decoded.alt[i] as f64 / 10.0, 1),
        });
    }
    Ok(points)
}

pub fn locate_at_timestamp(points: &[DecodedPoint], target_ts: i64) -> TimestampLocationResult {
    if points.is_empty() {
        return TimestampLocationResult {
            mode: "empty".to_string(),
            target_ts,
            target_iso: to_iso(target_ts),
            lat: None,
            lon: None,
            alt: None,
            speed_kmh: None,
            delta_s: None,
            nearest_point_ts: None,
            nearest_point_iso: None,
        };
    }

    let mut lo: i64 = 0;
    let mut hi: i64 = points.len() as i64 - 1;
    while lo <= hi {
        let mid = (lo + hi) >> 1;
        let p = &points[mid as usize];
        let t = p.ts as i64;
        if t == target_ts {
            let mut speed_kmh = 0.0;
            if mid > 0 {
                let prev = &points[(mid - 1) as usize];
                let dt = p.ts as i64 - prev.ts as i64;
                if dt > 0 && dt <= 600 {
                    speed_kmh =
                        (haversine_meters(prev.lat, prev.lon, p.lat, p.lon) / dt as f64) * 3.6;
                }
            }
            return TimestampLocationResult {
                mode: "interpolated".to_string(),
                target_ts,
                target_iso: to_iso(target_ts),
                lat: Some(p.lat),
                lon: Some(p.lon),
                alt: Some(p.alt),
                speed_kmh: Some(round_to(speed_kmh, 1)),
                delta_s: Some(0),
                nearest_point_ts: Some(t),
                nearest_point_iso: Some(to_iso(t)),
            };
        }
        if t < target_ts {
            lo = mid + 1;
        } else {
            hi = mid - 1;
        }
    }

    let last_idx = points.len() as i64 - 1;
    let left_idx = hi.clamp(0, last_idx) as usize;
    let right_idx = lo.clamp(0, last_idx) as usize;
    let left = &points[left_idx];
    let right = &points[right_idx];

    if left_idx != right_idx
        && target_ts >= left.ts as i64
        && target_ts <= right.ts as i64
        && (right.ts as i64 - left.ts as i64) <= 600
        && right.ts > left.ts
    {
        let dt = right.ts as i64 - left.ts as i64;
        let ratio = (target_ts - left.ts as i64) as f64 / dt as f64;
        let lat = round_to(left.lat + (right.lat - left.lat) * ratio, 7);
        let lon = round_to(left.lon + (right.lon - left.lon) * ratio, 7);
        let alt = round_to(left.alt + (right.alt - left.alt) * ratio, 1);
        let dist = haversine_meters(left.lat, left.lon, right.lat, right.lon);
        let speed_kmh = round_to((dist / dt as f64) * 3.6, 1);
        let d_left = (target_ts - left.ts as i64).abs();
        let d_right = (right.ts as i64 - target_ts).abs();
        let nearest = if d_left <= d_right { left } else { right };
        return TimestampLocationResult {
            mode: "interpolated".to_string(),
            target_ts,
            target_iso: to_iso(target_ts),
            lat: Some(lat),
            lon: Some(lon),
            alt: Some(alt),
            speed_kmh: Some(speed_kmh),
            delta_s: Some(0),
            nearest_point_ts: Some(nearest.ts as i64),
            nearest_point_iso: Some(to_iso(nearest.ts as i64)),
        };
    }

    let d_left = (target_ts - left.ts as i64).abs();
    let d_right = (right.ts as i64 - target_ts).abs();
    let nearest = if d_left <= d_right { left } else { right };
    TimestampLocationResult {
        mode: "nearest".to_string(),
        target_ts,
        target_iso: to_iso(target_ts),
        lat: Some(nearest.lat),
        lon: Some(nearest.lon),
        alt: Some(nearest.alt),
        speed_kmh: None,
        delta_s: Some((target_ts - nearest.ts as i64).abs()),
        nearest_point_ts: Some(nearest.ts as i64),
        nearest_point_iso: Some(to_iso(nearest.ts as i64)),
    }
}

pub fn compute_exact_bbox_match(
    points: &[DecodedPoint],
    min_lat: f64,
    min_lon: f64,
    max_lat: f64,
    max_lon: f64,
) -> Option<ExactBboxResult> {
    let mut matched = 0usize;
    let mut first_ts = i64::MAX;
    let mut last_ts = 0i64;

    for p in points {
        if p.lat >= min_lat && p.lat <= max_lat && p.lon >= min_lon && p.lon <= max_lon {
            matched += 1;
            let ts = p.ts as i64;
            if ts < first_ts {
                first_ts = ts;
            }
            if ts > last_ts {
                last_ts = ts;
            }
        }
    }

    if matched == 0 {
        return None;
    }
    Some(ExactBboxResult {
        matched_points: matched,
        first_ts,
        last_ts,
        first_iso: to_iso(first_ts),
        last_iso: to_iso(last_ts),
    })
}

/// Great-circle projected point-to-segment distance in meters, matching
/// `pointToSegmentDistanceMeters` in the TypeScript implementation.
fn point_to_segment_distance_meters(
    lat: f64,
    lon: f64,
    lat1: f64,
    lon1: f64,
    lat2: f64,
    lon2: f64,
) -> f64 {
    let cos_lat = (lat * std::f64::consts::PI / 180.0).cos();
    let m_per_deg_lat = 111_319.9;
    let m_per_deg_lon = 111_319.9 * cos_lat;

    let x1 = (lon1 - lon) * m_per_deg_lon;
    let y1 = (lat1 - lat) * m_per_deg_lat;
    let x2 = (lon2 - lon) * m_per_deg_lon;
    let y2 = (lat2 - lat) * m_per_deg_lat;

    let dx = x2 - x1;
    let dy = y2 - y1;
    let len_sq = dx * dx + dy * dy;
    if len_sq <= 1e-9 {
        return x1.hypot(y1);
    }
    let t = (-(x1 * dx + y1 * dy) / len_sq).clamp(0.0, 1.0);
    let proj_x = x1 + t * dx;
    let proj_y = y1 + t * dy;
    proj_x.hypot(proj_y)
}

fn push_visit(visits: &mut Vec<ProximityVisit>, visit: &ActiveVisit) {
    visits.push(ProximityVisit {
        enter_ts: visit.enter_ts,
        exit_ts: visit.exit_ts,
        enter_iso: to_iso(visit.enter_ts),
        exit_iso: to_iso(visit.exit_ts),
        dwell_s: (visit.exit_ts - visit.enter_ts).max(0),
        point_count: visit.point_count,
        min_distance_m: round_to(visit.min_distance_m, 1),
    });
}

struct ActiveVisit {
    enter_ts: i64,
    exit_ts: i64,
    point_count: usize,
    min_distance_m: f64,
}

pub fn compute_exact_proximity(
    points: &[DecodedPoint],
    target_lat: f64,
    target_lon: f64,
    radius_m: f64,
) -> Option<ExactProximityResult> {
    if points.is_empty() {
        return None;
    }

    let mut min_dist = f64::INFINITY;
    let mut closest_ts = points[0].ts as i64;
    let mut closest_lat = points[0].lat;
    let mut closest_lon = points[0].lon;

    let mut visits: Vec<ProximityVisit> = Vec::new();
    let mut active_visit: Option<ActiveVisit> = None;

    let cos_lat = (target_lat * std::f64::consts::PI / 180.0).cos().max(0.05);
    let meters_per_deg_lat = 111_000.0;
    let meters_per_deg_lon = 111_000.0 * cos_lat;
    let radius_deg_lat = (radius_m * 1.15) / meters_per_deg_lat;
    let radius_deg_lon = (radius_m * 1.15) / meters_per_deg_lon;

    for i in 0..points.len() {
        let p = &points[i];
        let bound_m = if min_dist.is_finite() {
            radius_m.max(min_dist)
        } else {
            f64::INFINITY
        };
        let bound_deg_lat = if bound_m.is_finite() {
            (bound_m * 1.15) / meters_per_deg_lat
        } else {
            f64::INFINITY
        };
        let bound_deg_lon = if bound_m.is_finite() {
            (bound_m * 1.15) / meters_per_deg_lon
        } else {
            f64::INFINITY
        };

        let d_lat_abs = (p.lat - target_lat).abs();
        let d_lon_abs = (p.lon - target_lon).abs();

        let mut d_pt = f64::INFINITY;
        if d_lat_abs <= bound_deg_lat && d_lon_abs <= bound_deg_lon {
            d_pt = haversine_meters(target_lat, target_lon, p.lat, p.lon);
            if d_pt < min_dist {
                min_dist = d_pt;
                closest_ts = p.ts as i64;
                closest_lat = p.lat;
                closest_lon = p.lon;
            }
        }

        if i > 0 {
            let prev = &points[i - 1];
            let seg_bound_m = radius_m.max(min_dist);
            let seg_pad_lat = if seg_bound_m.is_finite() {
                (seg_bound_m * 1.15) / meters_per_deg_lat
            } else {
                f64::INFINITY
            };
            let seg_pad_lon = if seg_bound_m.is_finite() {
                (seg_bound_m * 1.15) / meters_per_deg_lon
            } else {
                f64::INFINITY
            };
            let seg_min_lat = prev.lat.min(p.lat) - seg_pad_lat;
            let seg_max_lat = prev.lat.max(p.lat) + seg_pad_lat;
            let seg_min_lon = prev.lon.min(p.lon) - seg_pad_lon;
            let seg_max_lon = prev.lon.max(p.lon) + seg_pad_lon;

            if target_lat >= seg_min_lat
                && target_lat <= seg_max_lat
                && target_lon >= seg_min_lon
                && target_lon <= seg_max_lon
            {
                let seg_span = haversine_meters(prev.lat, prev.lon, p.lat, p.lon);
                if seg_span <= 2000.0 {
                    let d_seg = point_to_segment_distance_meters(
                        target_lat, target_lon, prev.lat, prev.lon, p.lat, p.lon,
                    );
                    if d_seg < min_dist {
                        min_dist = d_seg;
                        closest_ts = js_round((prev.ts as f64 + p.ts as f64) / 2.0) as i64;
                        closest_lat = round_to((prev.lat + p.lat) / 2.0, 7);
                        closest_lon = round_to((prev.lon + p.lon) / 2.0, 7);
                    }
                }
            }
        }

        let in_radius =
            d_lat_abs <= radius_deg_lat && d_lon_abs <= radius_deg_lon && d_pt <= radius_m;
        if in_radius {
            match &mut active_visit {
                None => {
                    active_visit = Some(ActiveVisit {
                        enter_ts: p.ts as i64,
                        exit_ts: p.ts as i64,
                        point_count: 1,
                        min_distance_m: d_pt,
                    });
                }
                Some(visit) => {
                    visit.exit_ts = p.ts as i64;
                    visit.point_count += 1;
                    if d_pt < visit.min_distance_m {
                        visit.min_distance_m = d_pt;
                    }
                }
            }
        } else if let Some(visit) = active_visit.take() {
            push_visit(&mut visits, &visit);
        }
    }

    if let Some(visit) = active_visit {
        push_visit(&mut visits, &visit);
    }

    Some(ExactProximityResult {
        min_distance_m: round_to(min_dist, 1),
        closest_ts,
        closest_iso: to_iso(closest_ts),
        closest_lat,
        closest_lon,
        within_radius: min_dist <= radius_m,
        visits,
    })
}

fn infer_travel_mode(avg_speed_kmh: f64) -> &'static str {
    if avg_speed_kmh < 1.2 {
        "stationary"
    } else if avg_speed_kmh < 7.0 {
        "walk"
    } else if avg_speed_kmh < 14.0 {
        "run"
    } else if avg_speed_kmh < 28.0 {
        "bike"
    } else if avg_speed_kmh < 130.0 {
        "vehicle"
    } else {
        "high_speed"
    }
}

struct RangeMetrics {
    distance_m: f64,
    elev_gain_m: f64,
    max_speed_kmh: f64,
}

fn compute_range_metrics(
    points: &[DecodedPoint],
    start_idx: usize,
    end_idx: usize,
) -> RangeMetrics {
    let mut distance_m = 0.0;
    let mut elev_gain_m = 0.0;
    let mut max_speed_kmh: f64 = 0.0;
    if start_idx >= points.len() || end_idx >= points.len() || end_idx <= start_idx {
        return RangeMetrics {
            distance_m,
            elev_gain_m,
            max_speed_kmh,
        };
    }
    for i in (start_idx + 1)..=end_idx {
        let prev = &points[i - 1];
        let cur = &points[i];
        let d = haversine_meters(prev.lat, prev.lon, cur.lat, cur.lon);
        let dt = cur.ts as i64 - prev.ts as i64;
        if d <= 50_000.0 {
            distance_m += d;
            if dt > 0 && (d / dt as f64) < 120.0 {
                let kmh = (d / dt as f64) * 3.6;
                if kmh > max_speed_kmh {
                    max_speed_kmh = kmh;
                }
            }
        }
        let d_alt = cur.alt - prev.alt;
        if d_alt > 0.5 && d_alt < 500.0 {
            elev_gain_m += d_alt;
        }
    }
    RangeMetrics {
        distance_m,
        elev_gain_m,
        max_speed_kmh,
    }
}

pub fn analyze_track(
    points: &[DecodedPoint],
    opts: Option<AnalyzeTrackOptions>,
) -> TrackAnalysisSummary {
    let opts = opts.unwrap_or_default();
    let stop_radius_m = opts.stop_radius_m;
    let stop_min_duration_s = opts.stop_min_duration_s;
    let max_waypoints = opts.max_waypoints;

    if points.is_empty() {
        return TrackAnalysisSummary {
            point_count: 0,
            start_ts: None,
            end_ts: None,
            start_iso: None,
            end_iso: None,
            duration_s: 0,
            distance_m: 0,
            distance_km: 0.0,
            elev_gain_m: 0,
            min_alt_m: None,
            max_alt_m: None,
            max_speed_kmh: 0.0,
            avg_moving_speed_kmh: 0.0,
            stops: Vec::new(),
            segments: Vec::new(),
            waypoints: Vec::new(),
        };
    }

    let mut min_alt = points[0].alt;
    let mut max_alt = points[0].alt;
    for p in points {
        if p.alt < min_alt {
            min_alt = p.alt;
        }
        if p.alt > max_alt {
            max_alt = p.alt;
        }
    }

    let total_metrics = compute_range_metrics(points, 0, points.len() - 1);
    let start_ts = points[0].ts as i64;
    let end_ts = points[points.len() - 1].ts as i64;
    let duration_s = (end_ts - start_ts).max(0);

    // Stop detection: sliding anchor cluster (bounded against both mean and anchor to prevent drift)
    let mut stop_ranges: Vec<(usize, usize)> = Vec::new();
    let mut anchor_idx = 0usize;
    while anchor_idx < points.len() {
        let anchor = &points[anchor_idx];
        let mut j = anchor_idx + 1;
        let mut sum_lat = anchor.lat;
        let mut sum_lon = anchor.lon;
        let mut count = 1usize;
        while j < points.len() {
            let mean_lat = sum_lat / count as f64;
            let mean_lon = sum_lon / count as f64;
            let d_mean = haversine_meters(mean_lat, mean_lon, points[j].lat, points[j].lon);
            let d_anchor = haversine_meters(anchor.lat, anchor.lon, points[j].lat, points[j].lon);
            if d_mean > stop_radius_m || d_anchor > stop_radius_m * 1.5 {
                break;
            }
            sum_lat += points[j].lat;
            sum_lon += points[j].lon;
            count += 1;
            j += 1;
        }
        let last_idx = j - 1;
        let span_s = points[last_idx].ts as i64 - anchor.ts as i64;
        if span_s as f64 >= stop_min_duration_s && count >= 2 {
            stop_ranges.push((anchor_idx, last_idx));
            anchor_idx = last_idx + 1;
        } else {
            anchor_idx += 1;
        }
    }

    let mut stops: Vec<StopCluster> = Vec::with_capacity(stop_ranges.len());
    for (idx, &(start_idx, end_idx)) in stop_ranges.iter().enumerate() {
        let mut sum_lat = 0.0;
        let mut sum_lon = 0.0;
        let cnt = end_idx - start_idx + 1;
        for point in &points[start_idx..=end_idx] {
            sum_lat += point.lat;
            sum_lon += point.lon;
        }
        let s_ts = points[start_idx].ts as i64;
        let e_ts = points[end_idx].ts as i64;
        stops.push(StopCluster {
            index: idx + 1,
            start_ts: s_ts,
            end_ts: e_ts,
            start_iso: to_iso(s_ts),
            end_iso: to_iso(e_ts),
            duration_s: (e_ts - s_ts).max(0),
            lat: round_to(sum_lat / cnt as f64, 6),
            lon: round_to(sum_lon / cnt as f64, 6),
            point_count: cnt,
        });
    }

    // Moving segments between stops
    let mut segments: Vec<MovingSegment> = Vec::new();
    let mut cursor = 0usize;
    for &(start_idx, end_idx) in &stop_ranges {
        if start_idx > cursor {
            let m = compute_range_metrics(points, cursor, start_idx);
            let s_ts = points[cursor].ts as i64;
            let e_ts = points[start_idx].ts as i64;
            let dur = (e_ts - s_ts).max(1);
            let avg_kmh = (m.distance_m / dur as f64) * 3.6;
            if m.distance_m >= 20.0 {
                segments.push(MovingSegment {
                    index: segments.len() + 1,
                    start_ts: s_ts,
                    end_ts: e_ts,
                    start_iso: to_iso(s_ts),
                    end_iso: to_iso(e_ts),
                    duration_s: e_ts - s_ts,
                    distance_m: js_round(m.distance_m) as i64,
                    distance_km: round_to(m.distance_m / 1000.0, 3),
                    avg_speed_kmh: round_to(avg_kmh, 1),
                    elev_gain_m: js_round(m.elev_gain_m) as i64,
                    inferred_mode: infer_travel_mode(avg_kmh).to_string(),
                });
            }
        }
        cursor = end_idx;
    }
    if cursor < points.len() - 1 {
        let m = compute_range_metrics(points, cursor, points.len() - 1);
        let s_ts = points[cursor].ts as i64;
        let e_ts = points[points.len() - 1].ts as i64;
        let dur = (e_ts - s_ts).max(1);
        let avg_kmh = (m.distance_m / dur as f64) * 3.6;
        if m.distance_m >= 20.0 || segments.is_empty() {
            segments.push(MovingSegment {
                index: segments.len() + 1,
                start_ts: s_ts,
                end_ts: e_ts,
                start_iso: to_iso(s_ts),
                end_iso: to_iso(e_ts),
                duration_s: e_ts - s_ts,
                distance_m: js_round(m.distance_m) as i64,
                distance_km: round_to(m.distance_m / 1000.0, 3),
                avg_speed_kmh: round_to(avg_kmh, 1),
                elev_gain_m: js_round(m.elev_gain_m) as i64,
                inferred_mode: infer_travel_mode(avg_kmh).to_string(),
            });
        }
    }

    let moving_dur: i64 = segments.iter().map(|s| s.duration_s).sum();
    let moving_dist: i64 = segments.iter().map(|s| s.distance_m).sum();
    let avg_moving_kmh = if moving_dur > 0 {
        (moving_dist as f64 / moving_dur as f64) * 3.6
    } else {
        0.0
    };

    let sampled = downsample_points(points, max_waypoints);
    let waypoints = sampled
        .into_iter()
        .map(|p| TrackWaypoint {
            ts: p.ts,
            iso: to_iso(p.ts as i64),
            lat: p.lat,
            lon: p.lon,
            alt: p.alt,
        })
        .collect();

    TrackAnalysisSummary {
        point_count: points.len(),
        start_ts: Some(start_ts),
        end_ts: Some(end_ts),
        start_iso: Some(to_iso(start_ts)),
        end_iso: Some(to_iso(end_ts)),
        duration_s,
        distance_m: js_round(total_metrics.distance_m) as i64,
        distance_km: round_to(total_metrics.distance_m / 1000.0, 3),
        elev_gain_m: js_round(total_metrics.elev_gain_m) as i64,
        min_alt_m: Some(round_to(min_alt, 1)),
        max_alt_m: Some(round_to(max_alt, 1)),
        max_speed_kmh: round_to(total_metrics.max_speed_kmh, 1),
        avg_moving_speed_kmh: round_to(avg_moving_kmh, 1),
        stops,
        segments,
        waypoints,
    }
}

pub fn downsample_points(points: &[DecodedPoint], max_points: usize) -> Vec<DecodedPoint> {
    if max_points == 0 || points.len() <= max_points {
        return points.to_vec();
    }
    if max_points == 1 {
        return vec![points[0].clone()];
    }
    let mut out = Vec::with_capacity(max_points);
    let step = (points.len() - 1) as f64 / (max_points - 1) as f64;
    let mut last_idx: i64 = -1;
    for i in 0..max_points {
        let idx = if i == max_points - 1 {
            points.len() - 1
        } else {
            js_round(i as f64 * step) as usize
        };
        if idx as i64 != last_idx {
            out.push(points[idx].clone());
            last_idx = idx as i64;
        }
    }
    out
}

fn escape_xml(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

pub trait TrackTitleLike {
    fn track_id(&self) -> &str;
    fn track_title(&self) -> &str;
}

impl TrackTitleLike for AgentTrackItem {
    fn track_id(&self) -> &str {
        &self.id
    }

    fn track_title(&self) -> &str {
        &self.title
    }
}

impl TrackTitleLike for str {
    fn track_id(&self) -> &str {
        self
    }

    fn track_title(&self) -> &str {
        ""
    }
}

impl TrackTitleLike for &str {
    fn track_id(&self) -> &str {
        self
    }

    fn track_title(&self) -> &str {
        ""
    }
}

impl TrackTitleLike for String {
    fn track_id(&self) -> &str {
        self.as_str()
    }

    fn track_title(&self) -> &str {
        ""
    }
}

impl TrackTitleLike for (&str, &str) {
    fn track_id(&self) -> &str {
        self.0
    }

    fn track_title(&self) -> &str {
        self.1
    }
}

pub fn format_gpx<T: TrackTitleLike + ?Sized>(track: &T, points: &[DecodedPoint]) -> String {
    let title = if track.track_title().is_empty() {
        track.track_id()
    } else {
        track.track_title()
    };
    let trkpts = points
        .iter()
        .map(|p| {
            format!(
                "      <trkpt lat=\"{:.7}\" lon=\"{:.7}\"><ele>{:.1}</ele><time>{}</time></trkpt>",
                p.lat,
                p.lon,
                p.alt,
                to_iso(p.ts as i64)
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<gpx version=\"1.1\" creator=\"traceveil-cli\" xmlns=\"http://www.topografix.com/GPX/1/1\">\n  <trk>\n    <name>{}</name>\n    <trkseg>\n{}\n    </trkseg>\n  </trk>\n</gpx>\n",
        escape_xml(title),
        trkpts
    )
}

#[derive(Serialize)]
struct GeoJsonFeatureCollection {
    #[serde(rename = "type")]
    kind: &'static str,
    features: Vec<GeoJsonFeature>,
}

#[derive(Serialize)]
struct GeoJsonFeature {
    #[serde(rename = "type")]
    kind: &'static str,
    properties: GeoJsonProperties,
    geometry: GeoJsonGeometry,
}

#[derive(Serialize)]
struct GeoJsonProperties {
    id: String,
    date: String,
    title: String,
    distance_km: f64,
    duration_s: f64,
    elev_gain_m: f64,
    point_count: usize,
    timestamps: Vec<u32>,
}

#[derive(Serialize)]
struct GeoJsonGeometry {
    #[serde(rename = "type")]
    kind: &'static str,
    coordinates: Vec<[f64; 3]>,
}

pub fn format_geojson(track: &AgentTrackItem, points: &[DecodedPoint]) -> String {
    let collection = GeoJsonFeatureCollection {
        kind: "FeatureCollection",
        features: vec![GeoJsonFeature {
            kind: "Feature",
            properties: GeoJsonProperties {
                id: track.id.clone(),
                date: track.date.clone(),
                title: track.title.clone(),
                distance_km: track.distance_km,
                duration_s: track.duration_s,
                elev_gain_m: track.elev_gain_m,
                point_count: points.len(),
                timestamps: points.iter().map(|p| p.ts).collect(),
            },
            geometry: GeoJsonGeometry {
                kind: "LineString",
                coordinates: points.iter().map(|p| [p.lon, p.lat, p.alt]).collect(),
            },
        }],
    };
    let mut text = serde_json::to_string_pretty(&collection).unwrap_or_else(|_| "{}".to_string());
    text.push('\n');
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpsl0_core::{encode, EncodeOptions, QuantumSpec};
    use serde_json::Value;

    fn encode_points(points: &[(i64, i32, i32, i32)]) -> Vec<u8> {
        let t: Vec<i32> = points.iter().map(|p| p.0 as i32).collect();
        let lat: Vec<i32> = points.iter().map(|p| p.1).collect();
        let lon: Vec<i32> = points.iter().map(|p| p.2).collect();
        let alt: Vec<i32> = points.iter().map(|p| p.3).collect();
        encode(
            &t,
            &lat,
            &lon,
            &alt,
            &EncodeOptions {
                alt_quantum: QuantumSpec::Fixed(1),
                ..Default::default()
            },
        )
        .expect("encode")
    }

    fn synthetic_raw() -> Vec<(i64, i32, i32, i32)> {
        let base_ts: i64 = 1_760_000_000;
        let mut pts = Vec::new();
        // Phase 1: Walking north for 14 samples (130 s range)
        for i in 0..14i64 {
            pts.push((
                base_ts + i * 10,
                ((39.8980 + i as f64 * 0.00025) * 1e7).round() as i32,
                (116.4f64 * 1e7).round() as i32,
                ((50.0 + i as f64 * 0.5) * 10.0).round() as i32,
            ));
        }
        // Phase 2: stop cluster around (39.9015, 116.4) for 600s
        for k in 0..=20i64 {
            pts.push((
                base_ts + 150 + k * 30,
                ((39.9015 + (k % 2) as f64 * 0.00002) * 1e7).round() as i32,
                ((116.4 - (k % 2) as f64 * 0.00002) * 1e7).round() as i32,
                550,
            ));
        }
        // Phase 3: Cycling east for 15 steps
        for m in 1..=15i64 {
            pts.push((
                base_ts + 750 + m * 10,
                (39.9015f64 * 1e7).round() as i32,
                ((116.4 + m as f64 * 0.0006) * 1e7).round() as i32,
                ((55.0 + m as f64) * 10.0).round() as i32,
            ));
        }
        pts
    }

    fn synthetic_track() -> Vec<DecodedPoint> {
        decode_track_points(&encode_points(&synthetic_raw())).expect("decode")
    }

    #[test]
    fn gpsl0_roundtrip_and_track_analysis() {
        let raw = synthetic_raw();
        let decoded = synthetic_track();
        assert_eq!(decoded.len(), raw.len());
        assert_eq!(decoded[0].ts, 1_760_000_000);
        assert!((decoded[0].lat - 39.898).abs() < 1e-6);
        assert!((decoded[0].lon - 116.4).abs() < 1e-6);

        let summary = analyze_track(
            &decoded,
            Some(AnalyzeTrackOptions {
                stop_radius_m: 100.0,
                stop_min_duration_s: 300.0,
                max_waypoints: 12,
            }),
        );
        assert_eq!(summary.point_count, raw.len());
        assert_eq!(summary.stops.len(), 1);
        assert!(summary.stops[0].duration_s >= 550);
        assert!((summary.stops[0].lat - 39.9015).abs() < 0.0005);
        assert_eq!(summary.segments.len(), 2);
        assert!(summary.distance_m > 800);
        assert!(summary.elev_gain_m >= 10);
        assert!(summary.waypoints.len() <= 12);

        let seg_modes: Vec<&str> = summary
            .segments
            .iter()
            .map(|s| s.inferred_mode.as_str())
            .collect();
        assert_eq!(seg_modes[0], "run");
        assert_eq!(seg_modes[1], "bike");
    }

    #[test]
    fn locate_at_timestamp_interpolates_and_falls_back_to_nearest() {
        let decoded = synthetic_track();
        let base_ts: i64 = 1_760_000_000;

        let mid = locate_at_timestamp(&decoded, base_ts + 5);
        assert_eq!(mid.mode, "interpolated");
        assert_eq!(mid.delta_s, Some(0));
        assert!(mid.lat.is_some_and(|lat| (lat - 39.898125).abs() < 1e-4));
        assert!(mid.speed_kmh.is_some_and(|s| s > 1.0));

        let exact = locate_at_timestamp(&decoded, base_ts);
        assert_eq!(exact.mode, "interpolated");
        assert_eq!(exact.delta_s, Some(0));
        assert_eq!(exact.nearest_point_ts, Some(base_ts));

        let before = locate_at_timestamp(&decoded, base_ts - 120);
        assert_eq!(before.mode, "nearest");
        assert_eq!(before.delta_s, Some(120));
        assert_eq!(before.nearest_point_ts, Some(base_ts));

        let empty = locate_at_timestamp(&[], 123);
        assert_eq!(empty.mode, "empty");
        assert!(empty.lat.is_none());
        assert!(empty.lat.is_none());
    }

    #[test]
    fn exact_proximity_and_gcj02_normalization() {
        let decoded = synthetic_track();
        let (g_lat, g_lon) = traceveil_etl::coord::wgs84_to_gcj02(39.9015, 116.4);
        let (w_lat, w_lon) = normalize_coord_input(g_lat, g_lon, CoordSystem::Gcj02);
        assert!((w_lat - 39.9015).abs() < 1e-4);
        assert!((w_lon - 116.4).abs() < 1e-4);

        let prox = compute_exact_proximity(&decoded, w_lat, w_lon, 50.0).expect("prox");
        assert!(prox.within_radius);
        assert!(prox.min_distance_m < 10.0);
        assert!(!prox.visits.is_empty());
        assert!(prox.visits[0].dwell_s > 0);
        let json = serde_json::to_value(&prox).unwrap();
        let obj = json.as_object().unwrap();
        for key in [
            "min_distance_m",
            "closest_ts",
            "closest_iso",
            "closest_lat",
            "closest_lon",
            "within_radius",
            "visits",
        ] {
            assert!(obj.contains_key(key), "missing JSON key {key}");
        }

        let far = compute_exact_proximity(&decoded, 31.2304, 121.4737, 500.0).expect("far");
        assert!(!far.within_radius);
        assert!(compute_exact_proximity(&[], 0.0, 0.0, 100.0).is_none());
    }

    #[test]
    fn exact_bbox_match_within_and_outside() {
        let decoded = synthetic_track();
        let hit = compute_exact_bbox_match(&decoded, 39.897, 116.39, 39.902, 116.41).expect("hit");
        assert!(hit.matched_points > 0);
        assert_eq!(hit.first_ts, 1_760_000_000);
        assert!(hit.last_ts > hit.first_ts);
        assert!(hit.first_iso.ends_with('Z'));

        assert!(compute_exact_bbox_match(&decoded, 10.0, 10.0, 11.0, 11.0).is_none());
    }

    #[test]
    fn downsample_export_gpx_and_geojson() {
        let decoded = synthetic_track();
        let sampled = downsample_points(&decoded, 10);
        assert_eq!(sampled.len(), 10);
        assert_eq!(sampled[0], decoded[0]);
        assert_eq!(sampled[sampled.len() - 1], decoded[decoded.len() - 1]);
        assert_eq!(downsample_points(&decoded, 0).len(), decoded.len());
        assert_eq!(downsample_points(&decoded, 1).len(), 1);

        let gpx = format_gpx(&("t-1", "Morning & Walk"), &sampled);
        assert!(gpx.contains("<name>Morning &amp; Walk</name>"));
        assert!(gpx.contains("<trkpt lat=\"39.8980000\""));
        assert!(gpx.contains("</gpx>\n"));

        let track = AgentTrackItem {
            id: "t-1".to_string(),
            date: "2025-10-09".to_string(),
            title: "Morning Walk".to_string(),
            source_file: "t1.gpz".to_string(),
            point_count: decoded.len() as i64,
            distance_m: 1000.0,
            distance_km: 1.0,
            duration_s: 850.0,
            elev_gain_m: 15.0,
            min_ele: 50.0,
            max_ele: 70.0,
            start_time: decoded[0].ts as i64,
            end_time: decoded[decoded.len() - 1].ts as i64,
            start_iso: None,
            end_iso: None,
            min_lat: 39.9,
            max_lat: 39.902,
            min_lon: 116.4,
            max_lon: 116.41,
            r2_key: "d1://track_blobs/t-1".to_string(),
            created_at: decoded[0].ts as i64,
        };
        let geojson_text = format_geojson(&track, &sampled);
        let geojson: Value = serde_json::from_str(&geojson_text).expect("geojson json");
        assert_eq!(geojson["type"], "FeatureCollection");
        assert_eq!(geojson["features"][0]["geometry"]["type"], "LineString");
        assert_eq!(
            geojson["features"][0]["geometry"]["coordinates"]
                .as_array()
                .unwrap()
                .len(),
            10
        );
        assert_eq!(geojson["features"][0]["properties"]["point_count"], 10);
    }

    #[test]
    fn analyze_track_empty_and_single_point() {
        let empty = analyze_track(&[], None);
        assert_eq!(empty.point_count, 0);
        assert!(empty.start_ts.is_none());
        assert!(empty.stops.is_empty());

        let one = analyze_track(
            &[DecodedPoint {
                ts: 1_700_000_000,
                lat: 31.23,
                lon: 121.47,
                alt: 10.0,
            }],
            None,
        );
        assert_eq!(one.point_count, 1);
        assert_eq!(one.start_ts, Some(1_700_000_000));
        assert_eq!(one.duration_s, 0);
        assert!(one.segments.is_empty());
        assert_eq!(one.waypoints.len(), 1);
    }
}
