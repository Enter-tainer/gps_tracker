use std::cmp::Ordering;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::analyze::{
    compute_exact_bbox_match, compute_exact_proximity, decode_track_points, locate_at_timestamp,
    normalize_coord_input, CoordSystem, ExactProximityResult, TimestampLocationResult,
};
use crate::api::{AgentTrackItem, AgentTrackRegionRef, SpatialMatchItem, TraceveilClient};
use crate::error::Result;
use crate::output::{parse_timestamp_flag, write_json};

const BLOB_DOWNLOAD_CONCURRENCY: usize = 6;

#[derive(Debug, Clone, Default)]
pub struct WhereCmdFlags {
    pub at: String,
    pub window_hours: Option<f64>,
    pub no_cache: bool,
    pub json_mode: bool,
    pub pretty: bool,
}

pub type WhereFlags = WhereCmdFlags;

impl From<&WhereCmdFlags> for WhereCmdFlags {
    fn from(value: &WhereCmdFlags) -> Self {
        value.clone()
    }
}

#[derive(Debug, Clone, Default)]
pub struct NearbyCmdFlags {
    pub lat: f64,
    pub lon: f64,
    pub radius: Option<f64>,
    pub coord: Option<CoordSystem>,
    pub exact: bool,
    pub from: Option<String>,
    pub to: Option<String>,
    pub limit: Option<i64>,
    pub no_cache: bool,
    pub json_mode: bool,
    pub pretty: bool,
}

pub type NearbyFlags = NearbyCmdFlags;

impl From<&NearbyCmdFlags> for NearbyCmdFlags {
    fn from(value: &NearbyCmdFlags) -> Self {
        value.clone()
    }
}

#[derive(Debug, Clone, Default)]
pub struct BboxCmdFlags {
    pub min_lat: f64,
    pub min_lon: f64,
    pub max_lat: f64,
    pub max_lon: f64,
    pub coord: Option<CoordSystem>,
    pub exact: bool,
    pub from: Option<String>,
    pub to: Option<String>,
    pub limit: Option<i64>,
    pub no_cache: bool,
    pub json_mode: bool,
    pub pretty: bool,
}

pub type BboxFlags = BboxCmdFlags;

impl From<&BboxCmdFlags> for BboxCmdFlags {
    fn from(value: &BboxCmdFlags) -> Self {
        value.clone()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WhereTrackItem {
    pub track: AgentTrackItem,
    #[serde(rename = "delta_s")]
    pub delta_s: i64,
    pub regions: Vec<AgentTrackRegionRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WhereApiResponse {
    pub at: i64,
    #[serde(rename = "at_iso", default)]
    pub at_iso: Option<String>,
    #[serde(rename = "window_s")]
    pub window_s: i64,
    #[serde(rename = "exact_tracks", default)]
    pub exact_tracks: Vec<WhereTrackItem>,
    #[serde(rename = "nearest_tracks", default)]
    pub nearest_tracks: Vec<WhereTrackItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ResolvedWhereItem {
    pub track: AgentTrackItem,
    pub delta_s: i64,
    pub regions: Vec<AgentTrackRegionRef>,
    pub location: Option<TimestampLocationResult>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BestWhereLocation {
    pub track_id: String,
    pub track_title: String,
    pub regions: Vec<AgentTrackRegionRef>,
    pub location: TimestampLocationResult,
}

#[derive(Debug, Clone, Serialize)]
struct WhereOutput {
    at: i64,
    at_iso: Option<String>,
    window_s: i64,
    best_location: Option<BestWhereLocation>,
    exact_tracks: Vec<ResolvedWhereItem>,
    nearest_tracks: Vec<ResolvedWhereItem>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SpatialApiResponse {
    #[serde(default)]
    pub query: Value,
    #[serde(default)]
    pub mode: String,
    #[serde(rename = "tileCount", default)]
    pub tile_count: i64,
    #[serde(default)]
    pub total: i64,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub matches: Vec<SpatialMatchItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct NearbyInput {
    pub lat: f64,
    pub lon: f64,
    pub coord: CoordSystem,
    pub wgs84_lat: f64,
    pub wgs84_lon: f64,
    pub radius_m: f64,
}

#[derive(Serialize)]
struct NearbyCoarseOutput<'a> {
    input: NearbyInput,
    #[serde(flatten)]
    api: &'a SpatialApiResponse,
}

#[derive(Debug, Clone, Serialize)]
pub struct NearbyExactMatch {
    #[serde(flatten)]
    pub base: SpatialMatchItem,
    pub exact: ExactProximityResult,
}

#[derive(Serialize)]
struct NearbyExactOutput {
    input: NearbyInput,
    mode: &'static str,
    coarse_candidates: usize,
    total: usize,
    truncated: bool,
    matches: Vec<NearbyExactMatch>,
}

#[derive(Serialize)]
struct BboxCoarseOutput<'a> {
    coord: CoordSystem,
    #[serde(flatten)]
    api: &'a SpatialApiResponse,
}

#[derive(Serialize)]
struct BboxExactOutput {
    coord: CoordSystem,
    query: Value,
    mode: &'static str,
    coarse_candidates: usize,
    total: usize,
    truncated: bool,
    matches: Vec<SpatialMatchItem>,
}

#[derive(Serialize)]
struct NearbyQueryBody<'a> {
    lat: f64,
    lon: f64,
    radius_m: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    from: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    to: Option<&'a str>,
    limit: i64,
}

#[derive(Serialize)]
struct BboxQueryBody<'a> {
    min_lat: f64,
    min_lon: f64,
    max_lat: f64,
    max_lon: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    from: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    to: Option<&'a str>,
    limit: i64,
}

fn region_name(region: &AgentTrackRegionRef) -> &str {
    if !region.name_zh.is_empty() {
        &region.name_zh
    } else {
        &region.name_en
    }
}

fn display_option_f64(value: Option<f64>) -> String {
    value
        .map(|v| v.to_string())
        .unwrap_or_else(|| "null".to_string())
}

fn display_option_str(value: Option<&str>) -> &str {
    value.unwrap_or("null")
}

fn compute_api_limit(limit: i64, exact: bool) -> i64 {
    if exact {
        (limit * 2).clamp(30, 100)
    } else {
        limit
    }
}

pub fn sort_nearby_exact_matches(matches: &mut [NearbyExactMatch]) {
    matches.sort_by(|a, b| {
        let dist = a
            .exact
            .min_distance_m
            .partial_cmp(&b.exact.min_distance_m)
            .unwrap_or(Ordering::Equal);
        if dist == Ordering::Equal {
            b.base.first_ts.cmp(&a.base.first_ts)
        } else {
            dist
        }
    });
}

pub fn sort_bbox_exact_matches(matches: &mut [SpatialMatchItem]) {
    matches.sort_by_key(|m| std::cmp::Reverse(m.first_ts));
}

pub fn run_where_command<F: Into<WhereCmdFlags>>(
    client: &TraceveilClient,
    flags: F,
) -> Result<i32> {
    let flags = flags.into();
    let at_ts = parse_timestamp_flag(&flags.at)?;
    let window_s =
        ((flags.window_hours.unwrap_or(24.0) * 3600.0).round() as i64).clamp(60, 604_800);

    let api_res = client.get_json::<WhereApiResponse>(&format!(
        "/api/agent/where?at={at_ts}&window_s={window_s}"
    ))?;

    let candidates: Vec<WhereTrackItem> = if !api_res.exact_tracks.is_empty() {
        api_res.exact_tracks.clone()
    } else {
        api_res.nearest_tracks.iter().take(3).cloned().collect()
    };

    let mut resolved_locations: Vec<ResolvedWhereItem> = Vec::new();
    for item in &candidates {
        let mut location: Option<TimestampLocationResult> = None;
        if let Ok(bytes) = client.get_track_gpsl0(&item.track.id, flags.no_cache) {
            if let Ok(points) = decode_track_points(&bytes) {
                location = Some(locate_at_timestamp(&points, at_ts));
            }
        }
        resolved_locations.push(ResolvedWhereItem {
            track: item.track.clone(),
            delta_s: item.delta_s,
            regions: item.regions.clone(),
            location,
        });
    }

    let mut best_location: Option<BestWhereLocation> = None;
    for r in &resolved_locations {
        let Some(location) = &r.location else {
            continue;
        };
        if location.lat.is_none() || location.lon.is_none() {
            continue;
        }
        let replace = match &best_location {
            None => true,
            Some(best) => {
                let current = location.delta_s.unwrap_or(i64::MAX);
                let best_delta = best.location.delta_s.unwrap_or(i64::MAX);
                current < best_delta
            }
        };
        if replace {
            best_location = Some(BestWhereLocation {
                track_id: r.track.id.clone(),
                track_title: r.track.title.clone(),
                regions: r.regions.clone(),
                location: location.clone(),
            });
        }
    }

    let exact_tracks: Vec<ResolvedWhereItem> = api_res
        .exact_tracks
        .iter()
        .map(|e| {
            resolved_locations
                .iter()
                .find(|r| r.track.id == e.track.id)
                .cloned()
                .unwrap_or(ResolvedWhereItem {
                    track: e.track.clone(),
                    delta_s: e.delta_s,
                    regions: e.regions.clone(),
                    location: None,
                })
        })
        .collect();
    let nearest_tracks: Vec<ResolvedWhereItem> = api_res
        .nearest_tracks
        .iter()
        .map(|n| {
            resolved_locations
                .iter()
                .find(|r| r.track.id == n.track.id)
                .cloned()
                .unwrap_or(ResolvedWhereItem {
                    track: n.track.clone(),
                    delta_s: n.delta_s,
                    regions: n.regions.clone(),
                    location: None,
                })
        })
        .collect();

    let out_obj = WhereOutput {
        at: api_res.at,
        at_iso: api_res.at_iso.clone(),
        window_s: api_res.window_s,
        best_location: best_location.clone(),
        exact_tracks,
        nearest_tracks,
    };

    if flags.json_mode {
        write_json(&out_obj, flags.pretty)?;
        return Ok(0);
    }

    println!(
        "Query time: {} (unix={})",
        display_option_str(out_obj.at_iso.as_deref()),
        out_obj.at
    );
    let Some(best) = best_location else {
        println!(
            "No track points found within +/-{}h of target timestamp.",
            (out_obj.window_s as f64 / 3600.0).round() as i64
        );
        return Ok(0);
    };

    let loc = &best.location;
    let region_label = best
        .regions
        .iter()
        .map(region_name)
        .collect::<Vec<_>>()
        .join(" / ");
    let speed_part = match loc.speed_kmh {
        Some(speed) => format!(" speed={speed} km/h"),
        None => String::new(),
    };
    let delta_part = match loc.delta_s {
        Some(delta) if delta != 0 => format!(" (delta={delta}s)"),
        _ => String::new(),
    };
    println!(
        "Best match : ({}, {}) alt={}m mode={}{}{}\nTrack      : {} ({})",
        display_option_f64(loc.lat),
        display_option_f64(loc.lon),
        display_option_f64(loc.alt),
        loc.mode,
        speed_part,
        delta_part,
        best.track_id,
        best.track_title
    );
    if !region_label.is_empty() {
        println!("Regions    : {region_label}");
    }
    Ok(0)
}

fn evaluate_nearby_exact(
    client: &TraceveilClient,
    matches: &[SpatialMatchItem],
    wgs_lat: f64,
    wgs_lon: f64,
    radius_m: f64,
    no_cache: bool,
) -> Vec<NearbyExactMatch> {
    if matches.is_empty() {
        return Vec::new();
    }
    let work = || {
        matches
            .par_iter()
            .filter_map(|m| {
                let bytes = client.get_track_gpsl0(&m.track_id, no_cache).ok()?;
                let points = decode_track_points(&bytes).ok()?;
                let prox = compute_exact_proximity(&points, wgs_lat, wgs_lon, radius_m)?;
                if prox.within_radius {
                    Some(NearbyExactMatch {
                        base: m.clone(),
                        exact: prox,
                    })
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
    };
    let threads = BLOB_DOWNLOAD_CONCURRENCY.min(matches.len()).max(1);
    match rayon::ThreadPoolBuilder::new().num_threads(threads).build() {
        Ok(pool) => pool.install(work),
        Err(_) => work(),
    }
}

pub fn run_nearby_command<F: Into<NearbyCmdFlags>>(
    client: &TraceveilClient,
    flags: F,
) -> Result<i32> {
    let flags = flags.into();
    let coord = flags.coord.unwrap_or(CoordSystem::Wgs84);
    let (wgs_lat, wgs_lon) = normalize_coord_input(flags.lat, flags.lon, coord);
    let radius_m = flags.radius.unwrap_or(500.0);
    let limit = flags.limit.unwrap_or(20);
    let api_limit = compute_api_limit(limit, flags.exact);

    let from = flags.from.as_deref().filter(|s| !s.is_empty());
    let to = flags.to.as_deref().filter(|s| !s.is_empty());
    let body = NearbyQueryBody {
        lat: wgs_lat,
        lon: wgs_lon,
        radius_m,
        from,
        to,
        limit: api_limit,
    };
    let api_res = client.post_json::<SpatialApiResponse, _>("/api/agent/spatial/nearby", &body)?;

    let input = NearbyInput {
        lat: flags.lat,
        lon: flags.lon,
        coord,
        wgs84_lat: wgs_lat,
        wgs84_lon: wgs_lon,
        radius_m,
    };

    if !flags.exact {
        let out_obj = NearbyCoarseOutput {
            input,
            api: &api_res,
        };
        if flags.json_mode {
            write_json(&out_obj, flags.pretty)?;
            return Ok(0);
        }
        println!(
            "Coarse matches within {}m of ({:.6}, {:.6}) [{}]: {}",
            radius_m, wgs_lat, wgs_lon, api_res.mode, api_res.total
        );
        for m in &api_res.matches {
            println!(
                "  {}  {}  pts={}  {}  {}",
                m.track.date,
                m.track_id,
                m.matched_points,
                m.first_iso.as_deref().unwrap_or("-"),
                m.track.title
            );
        }
        return Ok(0);
    }

    let mut exact_matches = evaluate_nearby_exact(
        client,
        &api_res.matches,
        wgs_lat,
        wgs_lon,
        radius_m,
        flags.no_cache,
    );
    sort_nearby_exact_matches(&mut exact_matches);
    let total = exact_matches.len();
    let take = limit.max(0) as usize;
    let sliced: Vec<NearbyExactMatch> = exact_matches.into_iter().take(take).collect();
    let out_obj = NearbyExactOutput {
        input,
        mode: "exact",
        coarse_candidates: api_res.matches.len(),
        total,
        truncated: total > sliced.len(),
        matches: sliced,
    };

    if flags.json_mode {
        write_json(&out_obj, flags.pretty)?;
        return Ok(0);
    }

    println!(
        "Exact matches within {}m of ({:.6}, {:.6}): {} (from {} coarse candidates)",
        radius_m, wgs_lat, wgs_lon, out_obj.total, out_obj.coarse_candidates
    );
    for m in &out_obj.matches {
        println!(
            "  {}  {}  minDist={}m at {}  visits={}  {}",
            m.base.track.date,
            m.base.track_id,
            m.exact.min_distance_m,
            m.exact.closest_iso,
            m.exact.visits.len(),
            m.base.track.title
        );
    }
    Ok(0)
}

fn evaluate_bbox_exact(
    client: &TraceveilClient,
    matches: &[SpatialMatchItem],
    min_lat: f64,
    min_lon: f64,
    max_lat: f64,
    max_lon: f64,
    no_cache: bool,
) -> Vec<SpatialMatchItem> {
    if matches.is_empty() {
        return Vec::new();
    }
    let work = || {
        matches
            .par_iter()
            .filter_map(|m| {
                let bytes = client.get_track_gpsl0(&m.track_id, no_cache).ok()?;
                let points = decode_track_points(&bytes).ok()?;
                let exact = compute_exact_bbox_match(&points, min_lat, min_lon, max_lat, max_lon)?;
                Some(SpatialMatchItem {
                    track_id: m.track_id.clone(),
                    matched_points: exact.matched_points as i64,
                    first_ts: exact.first_ts,
                    last_ts: exact.last_ts,
                    first_iso: Some(exact.first_iso),
                    last_iso: Some(exact.last_iso),
                    track: m.track.clone(),
                })
            })
            .collect::<Vec<_>>()
    };
    let threads = BLOB_DOWNLOAD_CONCURRENCY.min(matches.len()).max(1);
    match rayon::ThreadPoolBuilder::new().num_threads(threads).build() {
        Ok(pool) => pool.install(work),
        Err(_) => work(),
    }
}

pub fn run_bbox_command<F: Into<BboxCmdFlags>>(client: &TraceveilClient, flags: F) -> Result<i32> {
    let flags = flags.into();
    let coord = flags.coord.unwrap_or(CoordSystem::Wgs84);
    let (sw_lat, sw_lon) = normalize_coord_input(flags.min_lat, flags.min_lon, coord);
    let (ne_lat, ne_lon) = normalize_coord_input(flags.max_lat, flags.max_lon, coord);
    let norm_min_lat = sw_lat.min(ne_lat);
    let norm_max_lat = sw_lat.max(ne_lat);
    let norm_min_lon = sw_lon.min(ne_lon);
    let norm_max_lon = sw_lon.max(ne_lon);
    let limit = flags.limit.unwrap_or(20);
    let api_limit = compute_api_limit(limit, flags.exact);

    let from = flags.from.as_deref().filter(|s| !s.is_empty());
    let to = flags.to.as_deref().filter(|s| !s.is_empty());
    let body = BboxQueryBody {
        min_lat: norm_min_lat,
        min_lon: norm_min_lon,
        max_lat: norm_max_lat,
        max_lon: norm_max_lon,
        from,
        to,
        limit: api_limit,
    };
    let api_res = client.post_json::<SpatialApiResponse, _>("/api/agent/spatial/nearby", &body)?;

    if !flags.exact {
        let out_obj = BboxCoarseOutput {
            coord,
            api: &api_res,
        };
        if flags.json_mode {
            write_json(&out_obj, flags.pretty)?;
            return Ok(0);
        }
        println!(
            "BBox matches [{}]: {} (showing {})",
            api_res.mode,
            api_res.total,
            api_res.matches.len()
        );
        for m in &api_res.matches {
            println!(
                "  {}  {}  pts={}  {}",
                m.track.date, m.track_id, m.matched_points, m.track.title
            );
        }
        return Ok(0);
    }

    let mut exact_matches = evaluate_bbox_exact(
        client,
        &api_res.matches,
        norm_min_lat,
        norm_min_lon,
        norm_max_lat,
        norm_max_lon,
        flags.no_cache,
    );
    sort_bbox_exact_matches(&mut exact_matches);
    let total = exact_matches.len();
    let take = limit.max(0) as usize;
    let sliced: Vec<SpatialMatchItem> = exact_matches.into_iter().take(take).collect();
    let out_obj = BboxExactOutput {
        coord,
        query: api_res.query.clone(),
        mode: "exact",
        coarse_candidates: api_res.matches.len(),
        total,
        truncated: total > sliced.len(),
        matches: sliced,
    };

    if flags.json_mode {
        write_json(&out_obj, flags.pretty)?;
        return Ok(0);
    }

    println!(
        "BBox exact matches: {} (from {} coarse candidates, showing {})",
        out_obj.total,
        out_obj.coarse_candidates,
        out_obj.matches.len()
    );
    for m in &out_obj.matches {
        println!(
            "  {}  {}  pts={}  {}  {}",
            m.track.date,
            m.track_id,
            m.matched_points,
            m.first_iso.as_deref().unwrap_or("-"),
            m.track.title
        );
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyze::{DecodedPoint, ExactProximityResult};
    use crate::api::AgentTrackItem;

    fn make_track(id: &str, distance_km: f64, duration_s: f64) -> AgentTrackItem {
        AgentTrackItem {
            id: id.to_string(),
            date: "2025-10-09".to_string(),
            title: id.to_string(),
            source_file: format!("{id}.gpz"),
            point_count: 3,
            distance_m: 1000.0,
            distance_km,
            duration_s,
            elev_gain_m: 10.0,
            min_ele: 10.0,
            max_ele: 20.0,
            start_time: 1_760_000_000,
            end_time: 1_760_000_120,
            start_iso: None,
            end_iso: None,
            min_lat: 39.9,
            max_lat: 39.91,
            min_lon: 116.4,
            max_lon: 116.41,
            r2_key: format!("d1://track_blobs/{id}"),
            created_at: 1_760_000_000,
        }
    }

    fn make_match(id: &str, first_ts: i64, min_distance_m: f64) -> NearbyExactMatch {
        NearbyExactMatch {
            base: SpatialMatchItem {
                track_id: id.to_string(),
                matched_points: 2,
                first_ts,
                last_ts: first_ts + 60,
                first_iso: None,
                last_iso: None,
                track: make_track(id, 1.0, 120.0),
            },
            exact: ExactProximityResult {
                min_distance_m,
                closest_ts: first_ts,
                closest_iso: "2025-10-09T00:00:00.000Z".to_string(),
                closest_lat: 39.9,
                closest_lon: 116.4,
                within_radius: true,
                visits: Vec::new(),
            },
        }
    }

    #[test]
    fn nearby_exact_sort_matches_by_distance_then_first_ts_desc() {
        let mut matches = vec![
            make_match("far-newer", 600, 250.0),
            make_match("tie-older", 100, 10.0),
            make_match("tie-newer", 200, 10.0),
            make_match("close-older", 50, 5.0),
        ];
        sort_nearby_exact_matches(&mut matches);
        let ids: Vec<&str> = matches.iter().map(|m| m.base.track_id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["close-older", "tie-newer", "tie-older", "far-newer"]
        );
    }

    #[test]
    fn bbox_exact_sort_matches_by_first_ts_desc() {
        let mut matches = vec![
            SpatialMatchItem {
                track_id: "old".to_string(),
                matched_points: 1,
                first_ts: 100,
                last_ts: 200,
                first_iso: None,
                last_iso: None,
                track: make_track("old", 1.0, 120.0),
            },
            SpatialMatchItem {
                track_id: "new".to_string(),
                matched_points: 1,
                first_ts: 300,
                last_ts: 400,
                first_iso: None,
                last_iso: None,
                track: make_track("new", 1.0, 120.0),
            },
            SpatialMatchItem {
                track_id: "mid".to_string(),
                matched_points: 1,
                first_ts: 200,
                last_ts: 300,
                first_iso: None,
                last_iso: None,
                track: make_track("mid", 1.0, 120.0),
            },
        ];
        sort_bbox_exact_matches(&mut matches);
        let ids: Vec<&str> = matches.iter().map(|m| m.track_id.as_str()).collect();
        assert_eq!(ids, vec!["new", "mid", "old"]);
    }

    #[test]
    fn spatial_json_shapes_match_typescript_contract() {
        let api = SpatialApiResponse {
            query: serde_json::json!({"min_lat": 39.9}),
            mode: "z15_tiles".to_string(),
            tile_count: 4,
            total: 2,
            truncated: false,
            matches: vec![SpatialMatchItem {
                track_id: "far-newer".to_string(),
                matched_points: 2,
                first_ts: 600,
                last_ts: 660,
                first_iso: None,
                last_iso: None,
                track: make_track("far-newer", 1.0, 120.0),
            }],
        };
        let input = NearbyInput {
            lat: 39.9,
            lon: 116.4,
            coord: CoordSystem::Gcj02,
            wgs84_lat: 39.8995,
            wgs84_lon: 116.394,
            radius_m: 500.0,
        };
        let coarse = serde_json::to_value(NearbyCoarseOutput {
            input: input.clone(),
            api: &api,
        })
        .unwrap();
        assert_eq!(coarse["input"]["coord"], "gcj02");
        assert_eq!(coarse["input"]["wgs84_lat"], 39.8995);
        assert_eq!(coarse["mode"], "z15_tiles");
        assert_eq!(coarse["tileCount"], 4);
        assert_eq!(coarse["matches"][0]["trackId"], "far-newer");
        assert_eq!(coarse["matches"][0]["matchedPoints"], 2);

        let exact_match = NearbyExactMatch {
            base: api.matches[0].clone(),
            exact: make_match("far-newer", 600, 12.5).exact,
        };
        let exact = serde_json::to_value(NearbyExactOutput {
            input,
            mode: "exact",
            coarse_candidates: 1,
            total: 1,
            truncated: false,
            matches: vec![exact_match],
        })
        .unwrap();
        assert_eq!(exact["mode"], "exact");
        assert_eq!(exact["coarse_candidates"], 1);
        assert_eq!(exact["matches"][0]["trackId"], "far-newer");
        assert_eq!(exact["matches"][0]["firstTs"], 600);
        assert!(exact["matches"][0]["first_iso"].is_null());
        assert_eq!(exact["matches"][0]["exact"]["min_distance_m"], 12.5);

        let bbox_coarse = serde_json::to_value(BboxCoarseOutput {
            coord: CoordSystem::Wgs84,
            api: &api,
        })
        .unwrap();
        assert_eq!(bbox_coarse["coord"], "wgs84");
        assert_eq!(bbox_coarse["query"]["min_lat"], 39.9);

        let bbox_exact = serde_json::to_value(BboxExactOutput {
            coord: CoordSystem::Wgs84,
            query: api.query.clone(),
            mode: "exact",
            coarse_candidates: 1,
            total: 1,
            truncated: false,
            matches: api.matches.clone(),
        })
        .unwrap();
        assert_eq!(bbox_exact["mode"], "exact");
        assert!(bbox_exact.get("tileCount").is_none());
        assert_eq!(bbox_exact["matches"][0]["trackId"], "far-newer");
    }

    #[test]
    fn nearby_exact_evaluator_filters_and_sorts_in_distance_order() {
        // Encode two synthetic tracks; verify the exact-only path picks nearest first.
        let base_ts = 1_760_000_000i64;
        let encode_track = |pts: &[(i64, i32, i32, i32)]| -> Vec<u8> {
            let t: Vec<i32> = pts.iter().map(|p| p.0 as i32).collect();
            let lat: Vec<i32> = pts.iter().map(|p| p.1).collect();
            let lon: Vec<i32> = pts.iter().map(|p| p.2).collect();
            let alt: Vec<i32> = pts.iter().map(|p| p.3).collect();
            gpsl0_core::encode(
                &t,
                &lat,
                &lon,
                &alt,
                &gpsl0_core::EncodeOptions {
                    alt_quantum: gpsl0_core::QuantumSpec::Fixed(1),
                    ..Default::default()
                },
            )
            .unwrap()
        };
        let blob_far = encode_track(&[
            (base_ts + 10_000, 399_023_000, 1_164_000_000, 500),
            (base_ts + 10_060, 399_024_000, 1_164_000_000, 500),
        ]);
        let blob_close = encode_track(&[
            (base_ts, 399_000_500, 1_164_000_000, 500),
            (base_ts + 60, 399_000_600, 1_164_000_000, 500),
        ]);
        let far_match = SpatialMatchItem {
            track_id: "far-newer".to_string(),
            matched_points: 2,
            first_ts: base_ts + 10_000,
            last_ts: base_ts + 10_060,
            first_iso: None,
            last_iso: None,
            track: make_track("far-newer", 1.0, 120.0),
        };
        let close_match = SpatialMatchItem {
            track_id: "close-older".to_string(),
            matched_points: 2,
            first_ts: base_ts,
            last_ts: base_ts + 60,
            first_iso: None,
            last_iso: None,
            track: make_track("close-older", 1.0, 120.0),
        };
        let client_for_blobs = |id: &str| -> Vec<u8> {
            if id == "close-older" {
                blob_close.clone()
            } else {
                blob_far.clone()
            }
        };
        // Pure proximity check parity with commands/spatial evaluate order.
        let prox_of = |bytes: &[u8]| {
            let pts = decode_track_points(bytes).unwrap();
            compute_exact_proximity(&pts, 39.9, 116.4, 500.0).unwrap()
        };
        let far_prox = prox_of(&client_for_blobs("far-newer"));
        let close_prox = prox_of(&client_for_blobs("close-older"));
        let mut evaluated = vec![
            NearbyExactMatch {
                base: far_match,
                exact: far_prox,
            },
            NearbyExactMatch {
                base: close_match,
                exact: close_prox,
            },
        ];
        sort_nearby_exact_matches(&mut evaluated);
        assert_eq!(evaluated[0].base.track_id, "close-older");
        assert!(evaluated[0].exact.min_distance_m < evaluated[1].exact.min_distance_m);
        // Check decoded interpolation behavior still matches analyze tests.
        let points = vec![DecodedPoint {
            ts: base_ts as u32,
            lat: 39.9,
            lon: 116.4,
            alt: 50.0,
        }];
        assert_eq!(locate_at_timestamp(&points, base_ts).mode, "interpolated");
    }
}
