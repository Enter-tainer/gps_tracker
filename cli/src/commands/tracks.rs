use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::analyze::{
    analyze_track, decode_track_points, downsample_points, format_geojson, format_gpx,
    AnalyzeTrackOptions, TrackAnalysisSummary,
};
use crate::api::{encode_uri_component, AgentTrackItem, AgentTrackRegionRef, TraceveilClient};
use crate::error::{CliError, Result};
use crate::output::{format_duration_human, parse_timestamp_flag, to_iso_utc, write_json};

#[derive(Debug, Clone, Default)]
pub struct TracksCmdFlags {
    pub from: Option<String>,
    pub to: Option<String>,
    pub region: Option<String>,
    pub country: Option<String>,
    pub query: Option<String>,
    pub min_km: Option<f64>,
    pub max_km: Option<f64>,
    pub sort: Option<String>,
    pub asc: bool,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
    pub stop_radius: Option<f64>,
    pub stop_min_min: Option<f64>,
    pub max_waypoints: Option<i64>,
    pub from_ts: Option<String>,
    pub to_ts: Option<String>,
    pub max_points: Option<i64>,
    pub format: Option<String>,
    pub output: Option<String>,
    pub no_cache: bool,
    pub json_mode: bool,
    pub pretty: bool,
}

pub type TracksFlags = TracksCmdFlags;

impl From<&TracksCmdFlags> for TracksCmdFlags {
    fn from(value: &TracksCmdFlags) -> Self {
        value.clone()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TracksListResponse {
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
    pub truncated: bool,
    pub tracks: Vec<AgentTrackItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TrackDetailResponse {
    pub track: AgentTrackItem,
    pub regions: Vec<AgentTrackRegionRef>,
}

#[derive(Serialize)]
struct TrackAnalyzeOutput<'a> {
    track: &'a AgentTrackItem,
    regions: &'a [AgentTrackRegionRef],
    analysis: &'a TrackAnalysisSummary,
}

#[derive(Serialize)]
struct PointOutput {
    ts: u32,
    iso: String,
    lat: f64,
    lon: f64,
    alt: f64,
}

#[derive(Serialize)]
struct TrackPointsPayload {
    track_id: String,
    raw_point_count: usize,
    filtered_point_count: usize,
    returned_point_count: usize,
    points: Vec<PointOutput>,
}

#[derive(Serialize)]
struct WriteOutputSummary {
    ok: bool,
    track_id: String,
    format: String,
    point_count: usize,
    output_path: String,
}

fn js_round_i64(value: f64) -> i64 {
    (value + 0.5).floor() as i64
}

fn resolve_output_path(raw: &str) -> PathBuf {
    let path = Path::new(raw);
    match std::path::absolute(path) {
        Ok(p) => p,
        Err(_) => {
            if path.is_absolute() {
                path.to_path_buf()
            } else {
                std::env::current_dir()
                    .unwrap_or_else(|_| PathBuf::from("."))
                    .join(path)
            }
        }
    }
}

pub fn run_tracks_command<F: Into<TracksCmdFlags>>(
    client: &TraceveilClient,
    subcmd: &str,
    pos_args: &[String],
    flags: F,
) -> Result<i32> {
    let flags = flags.into();
    let pretty = flags.pretty;

    if subcmd == "list" {
        let mut params = url::form_urlencoded::Serializer::new(String::new());
        if let Some(from) = flags.from.as_deref().filter(|s| !s.is_empty()) {
            params.append_pair("from", from);
        }
        if let Some(to) = flags.to.as_deref().filter(|s| !s.is_empty()) {
            params.append_pair("to", to);
        }
        if let Some(region) = flags.region.as_deref().filter(|s| !s.is_empty()) {
            let trimmed = region.trim();
            let is_rid = !trimmed.is_empty() && trimmed.chars().all(|c| c.is_ascii_digit());
            if is_rid {
                params.append_pair("region_id", trimmed);
            } else {
                params.append_pair("region", trimmed);
            }
        }
        if let Some(country) = flags.country.as_deref().filter(|s| !s.is_empty()) {
            params.append_pair("country", country);
        }
        if let Some(query) = flags.query.as_deref().filter(|s| !s.is_empty()) {
            params.append_pair("q", query);
        }
        if let Some(min_km) = flags.min_km {
            params.append_pair("min_distance_m", &js_round_i64(min_km * 1000.0).to_string());
        }
        if let Some(max_km) = flags.max_km {
            params.append_pair("max_distance_m", &js_round_i64(max_km * 1000.0).to_string());
        }
        let sort_base = flags
            .sort
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("date");
        let sort_dir = if flags.asc { "asc" } else { "desc" };
        params.append_pair("sort", &format!("{sort_base}_{sort_dir}"));
        if let Some(limit) = flags.limit {
            params.append_pair("limit", &limit.to_string());
        }
        if let Some(offset) = flags.offset {
            params.append_pair("offset", &offset.to_string());
        }
        let qs = params.finish();
        let res = client.get_json::<TracksListResponse>(&format!("/api/agent/tracks?{qs}"))?;

        if flags.json_mode {
            write_json(&res, pretty)?;
            return Ok(0);
        }

        println!(
            "Tracks ({} of {}, offset={}):",
            res.tracks.len(),
            res.total,
            res.offset
        );
        for t in &res.tracks {
            let duration = format_duration_human(t.duration_s);
            println!(
                "  {}  {:<26}  {:>7.2} km  {:>7}  +{}m  {}",
                t.date,
                t.id,
                t.distance_km,
                duration,
                js_round_i64(t.elev_gain_m),
                t.title
            );
        }
        if res.truncated {
            println!(
                "  ... more results available (--offset {})",
                res.offset + res.tracks.len() as i64
            );
        }
        return Ok(0);
    }

    if subcmd == "show" {
        let Some(id) = pos_args.first() else {
            return Err(CliError::Message(
                "Usage: traceveil tracks show <track-id>".to_string(),
            ));
        };
        let res = client.get_json::<TrackDetailResponse>(&format!(
            "/api/agent/tracks/{}",
            encode_uri_component(id)
        ))?;

        if flags.json_mode {
            write_json(&res, pretty)?;
            return Ok(0);
        }

        let t = &res.track;
        let start_time = t
            .start_iso
            .clone()
            .unwrap_or_else(|| t.start_time.to_string());
        let end_time = t.end_iso.clone().unwrap_or_else(|| t.end_time.to_string());
        println!(
            "ID        : {}\nTitle     : {}\nDate      : {}\nTime      : {} .. {}\nDistance  : {:.3} km\nDuration  : {}\nElevation : +{} m (min {:.1} m, max {:.1} m)\nPoints    : {}\nBBox      : [{:.5}, {:.5}, {:.5}, {:.5}]",
            t.id,
            t.title,
            t.date,
            start_time,
            end_time,
            t.distance_km,
            format_duration_human(t.duration_s),
            js_round_i64(t.elev_gain_m),
            t.min_ele,
            t.max_ele,
            t.point_count,
            t.min_lon,
            t.min_lat,
            t.max_lon,
            t.max_lat
        );
        if !res.regions.is_empty() {
            println!("Regions   :");
            for r in &res.regions {
                let display_name = if !r.name_zh.is_empty() {
                    r.name_zh.as_str()
                } else {
                    r.name_en.as_str()
                };
                println!(
                    "  [L{} rid={}] {} ({}) - {} cells",
                    r.level, r.rid, display_name, r.name_en, r.cell_count
                );
            }
        }
        return Ok(0);
    }

    if subcmd == "analyze" {
        let Some(id) = pos_args.first() else {
            return Err(CliError::Message(
                "Usage: traceveil tracks analyze <track-id>".to_string(),
            ));
        };
        let detail = client.get_json::<TrackDetailResponse>(&format!(
            "/api/agent/tracks/{}",
            encode_uri_component(id)
        ))?;
        let bytes = client.get_track_gpsl0(id, flags.no_cache)?;
        let points = decode_track_points(&bytes)?;
        let analysis = analyze_track(
            &points,
            Some(AnalyzeTrackOptions {
                stop_radius_m: flags.stop_radius.unwrap_or(100.0),
                stop_min_duration_s: flags.stop_min_min.unwrap_or(5.0) * 60.0,
                max_waypoints: flags.max_waypoints.unwrap_or(24).max(0) as usize,
            }),
        );

        if flags.json_mode {
            write_json(
                &TrackAnalyzeOutput {
                    track: &detail.track,
                    regions: &detail.regions,
                    analysis: &analysis,
                },
                pretty,
            )?;
            return Ok(0);
        }

        println!(
            "Track {} ({})\nDecoded {} points, {:.2} km, {}, avg moving {} km/h, max {} km/h\nStops ({}):",
            detail.track.id,
            detail.track.title,
            analysis.point_count,
            analysis.distance_km,
            format_duration_human(analysis.duration_s as f64),
            analysis.avg_moving_speed_kmh,
            analysis.max_speed_kmh,
            analysis.stops.len()
        );
        for s in &analysis.stops {
            println!(
                "  #{} {}..{} ({}) at ({}, {})",
                s.index,
                s.start_iso,
                s.end_iso,
                format_duration_human(s.duration_s as f64),
                s.lat,
                s.lon
            );
        }
        println!("Segments ({}):", analysis.segments.len());
        for seg in &analysis.segments {
            println!(
                "  #{} [{}] {} km in {} ({} km/h, +{}m)",
                seg.index,
                seg.inferred_mode,
                seg.distance_km,
                format_duration_human(seg.duration_s as f64),
                seg.avg_speed_kmh,
                seg.elev_gain_m
            );
        }
        return Ok(0);
    }

    if subcmd == "points" {
        let Some(id) = pos_args.first() else {
            return Err(CliError::Message(
                "Usage: traceveil tracks points <track-id>".to_string(),
            ));
        };
        let detail = client.get_json::<TrackDetailResponse>(&format!(
            "/api/agent/tracks/{}",
            encode_uri_component(id)
        ))?;
        let bytes = client.get_track_gpsl0(id, flags.no_cache)?;
        let mut points = decode_track_points(&bytes)?;
        let raw_count = points.len();

        if let Some(from_ts) = flags.from_ts.as_deref().filter(|s| !s.is_empty()) {
            let min_ts = parse_timestamp_flag(from_ts)?;
            points.retain(|p| p.ts as i64 >= min_ts);
        }
        if let Some(to_ts) = flags.to_ts.as_deref().filter(|s| !s.is_empty()) {
            let max_ts = parse_timestamp_flag(to_ts)?;
            points.retain(|p| p.ts as i64 <= max_ts);
        }

        let filtered_count = points.len();
        let format = flags
            .format
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("json")
            .to_ascii_lowercase();
        let default_max = if format == "json" { 100 } else { 0 };
        let max_points = flags.max_points.unwrap_or(default_max);
        if max_points > 0 && points.len() > max_points as usize {
            points = downsample_points(&points, max_points as usize);
        }

        let output_flag = flags.output.as_deref().filter(|s| !s.is_empty());
        let rendered_text = if format == "gpx" {
            format_gpx(&detail.track, &points)
        } else if format == "geojson" {
            format_geojson(&detail.track, &points)
        } else if format == "json" {
            let payload = TrackPointsPayload {
                track_id: detail.track.id.clone(),
                raw_point_count: raw_count,
                filtered_point_count: filtered_count,
                returned_point_count: points.len(),
                points: points
                    .iter()
                    .map(|p| PointOutput {
                        ts: p.ts,
                        iso: to_iso_utc(p.ts as i64),
                        lat: p.lat,
                        lon: p.lon,
                        alt: p.alt,
                    })
                    .collect(),
            };
            if output_flag.is_some() {
                serde_json::to_string_pretty(&payload)
                    .map_err(|e| CliError::Message(format!("JSON serialization failed: {e}")))?
                    + "\n"
            } else if flags.json_mode {
                write_json(&payload, pretty)?;
                return Ok(0);
            } else {
                println!(
                    "Track {}: {} points (of {})",
                    detail.track.id,
                    points.len(),
                    raw_count
                );
                for p in &payload.points {
                    println!("  {}  ({:.6}, {:.6})  alt={}m", p.iso, p.lat, p.lon, p.alt);
                }
                return Ok(0);
            }
        } else {
            return Err(CliError::Message(format!(
                "Unsupported --format \"{format}\". Expected json | gpx | geojson."
            )));
        };

        if let Some(raw_output) = output_flag {
            let resolved = resolve_output_path(raw_output);
            if let Some(parent) = resolved.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&resolved, rendered_text.as_bytes())?;
            let resolved_str = resolved.to_string_lossy().into_owned();
            if flags.json_mode {
                write_json(
                    &WriteOutputSummary {
                        ok: true,
                        track_id: detail.track.id.clone(),
                        format: format.clone(),
                        point_count: points.len(),
                        output_path: resolved_str,
                    },
                    pretty,
                )?;
            } else {
                println!(
                    "Wrote {} points ({}) to {}",
                    points.len(),
                    format,
                    resolved_str
                );
            }
        } else {
            print!("{rendered_text}");
        }
        return Ok(0);
    }

    Err(CliError::Message(format!(
        "Unknown tracks subcommand: {subcmd}. Expected list | show | analyze | points."
    )))
}
