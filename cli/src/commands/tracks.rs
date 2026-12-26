use std::fs;
use std::path::{Path, PathBuf};

use clap::{Subcommand, ValueEnum};
use serde::{Deserialize, Serialize};

use crate::analyze::{
    analyze_track, decode_track_points, downsample_points, format_geojson, format_gpx,
    AnalyzeTrackOptions, TrackAnalysisSummary,
};
use crate::api::{encode_uri_component, AgentTrackItem, AgentTrackRegionRef, TraceveilClient};
use crate::commands::GlobalOpts;
use crate::error::{CliError, Result};
use crate::output::{format_duration_human, parse_timestamp_flag, to_iso_utc, write_json};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum PointsFormat {
    #[default]
    Json,
    Gpx,
    Geojson,
}

impl PointsFormat {
    fn as_str(self) -> &'static str {
        match self {
            PointsFormat::Json => "json",
            PointsFormat::Gpx => "gpx",
            PointsFormat::Geojson => "geojson",
        }
    }
}

#[derive(Debug, Clone, Subcommand)]
pub enum TracksSubcmd {
    /// List tracks with optional filters
    List {
        #[arg(long)]
        from: Option<String>,
        #[arg(long)]
        to: Option<String>,
        #[arg(long)]
        region: Option<String>,
        #[arg(long)]
        country: Option<String>,
        #[arg(short = 'q', long)]
        query: Option<String>,
        #[arg(long = "min-km")]
        min_km: Option<f64>,
        #[arg(long = "max-km")]
        max_km: Option<f64>,
        #[arg(long)]
        sort: Option<String>,
        #[arg(long)]
        asc: bool,
        #[arg(long)]
        limit: Option<i64>,
        #[arg(long)]
        offset: Option<i64>,
    },
    /// Show metadata and crossed regions for a track
    Show { id: String },
    /// Decode GPSL0 and analyze stops, segments, and waypoints
    Analyze {
        id: String,
        #[arg(long = "stop-radius", default_value_t = 100.0)]
        stop_radius: f64,
        #[arg(long = "stop-min-min", default_value_t = 5.0)]
        stop_min_min: f64,
        #[arg(long = "max-waypoints", default_value_t = 24)]
        max_waypoints: usize,
    },
    /// Export decoded track points as JSON, GPX, or GeoJSON
    Points {
        id: String,
        #[arg(long = "from-ts")]
        from_ts: Option<String>,
        #[arg(long = "to-ts")]
        to_ts: Option<String>,
        #[arg(long = "max-points")]
        max_points: Option<i64>,
        #[arg(long, value_enum, default_value_t = PointsFormat::Json)]
        format: PointsFormat,
        #[arg(short = 'o', long)]
        output: Option<String>,
    },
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

pub fn run(client: &TraceveilClient, cmd: &TracksSubcmd, global: &GlobalOpts) -> Result<i32> {
    let json_mode = global.json_mode();
    let pretty = global.pretty;

    match cmd {
        TracksSubcmd::List {
            from,
            to,
            region,
            country,
            query,
            min_km,
            max_km,
            sort,
            asc,
            limit,
            offset,
        } => {
            let mut params = url::form_urlencoded::Serializer::new(String::new());
            if let Some(from) = from.as_deref().filter(|s| !s.is_empty()) {
                params.append_pair("from", from);
            }
            if let Some(to) = to.as_deref().filter(|s| !s.is_empty()) {
                params.append_pair("to", to);
            }
            if let Some(region) = region.as_deref().filter(|s| !s.is_empty()) {
                let trimmed = region.trim();
                let is_rid = !trimmed.is_empty() && trimmed.chars().all(|c| c.is_ascii_digit());
                if is_rid {
                    params.append_pair("region_id", trimmed);
                } else {
                    params.append_pair("region", trimmed);
                }
            }
            if let Some(country) = country.as_deref().filter(|s| !s.is_empty()) {
                params.append_pair("country", country);
            }
            if let Some(query) = query.as_deref().filter(|s| !s.is_empty()) {
                params.append_pair("q", query);
            }
            if let Some(min_km) = min_km {
                params.append_pair("min_distance_m", &js_round_i64(min_km * 1000.0).to_string());
            }
            if let Some(max_km) = max_km {
                params.append_pair("max_distance_m", &js_round_i64(max_km * 1000.0).to_string());
            }
            let sort_base = sort.as_deref().filter(|s| !s.is_empty()).unwrap_or("date");
            let sort_dir = if *asc { "asc" } else { "desc" };
            params.append_pair("sort", &format!("{sort_base}_{sort_dir}"));
            if let Some(limit) = limit {
                params.append_pair("limit", &limit.to_string());
            }
            if let Some(offset) = offset {
                params.append_pair("offset", &offset.to_string());
            }
            let qs = params.finish();
            let res = client.get_json::<TracksListResponse>(&format!("/api/agent/tracks?{qs}"))?;

            if json_mode {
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
            Ok(0)
        }
        TracksSubcmd::Show { id } => {
            let res = client.get_json::<TrackDetailResponse>(&format!(
                "/api/agent/tracks/{}",
                encode_uri_component(id)
            ))?;

            if json_mode {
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
            Ok(0)
        }
        TracksSubcmd::Analyze {
            id,
            stop_radius,
            stop_min_min,
            max_waypoints,
        } => {
            let detail = client.get_json::<TrackDetailResponse>(&format!(
                "/api/agent/tracks/{}",
                encode_uri_component(id)
            ))?;
            let bytes = client.get_track_gpsl0(id, global.no_cache)?;
            let points = decode_track_points(&bytes)?;
            let analysis = analyze_track(
                &points,
                Some(AnalyzeTrackOptions {
                    stop_radius_m: *stop_radius,
                    stop_min_duration_s: *stop_min_min * 60.0,
                    max_waypoints: *max_waypoints,
                }),
            );

            if json_mode {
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
            Ok(0)
        }
        TracksSubcmd::Points {
            id,
            from_ts,
            to_ts,
            max_points,
            format,
            output,
        } => {
            let detail = client.get_json::<TrackDetailResponse>(&format!(
                "/api/agent/tracks/{}",
                encode_uri_component(id)
            ))?;
            let bytes = client.get_track_gpsl0(id, global.no_cache)?;
            let mut points = decode_track_points(&bytes)?;
            let raw_count = points.len();

            if let Some(from_ts) = from_ts.as_deref().filter(|s| !s.is_empty()) {
                let min_ts = parse_timestamp_flag(from_ts)?;
                points.retain(|p| p.ts as i64 >= min_ts);
            }
            if let Some(to_ts) = to_ts.as_deref().filter(|s| !s.is_empty()) {
                let max_ts = parse_timestamp_flag(to_ts)?;
                points.retain(|p| p.ts as i64 <= max_ts);
            }

            let filtered_count = points.len();
            let default_max = if *format == PointsFormat::Json {
                100
            } else {
                0
            };
            let effective_max = max_points.unwrap_or(default_max);
            if effective_max > 0 && points.len() > effective_max as usize {
                points = downsample_points(&points, effective_max as usize);
            }

            let output_flag = output.as_deref().filter(|s| !s.is_empty());
            let rendered_text = match format {
                PointsFormat::Gpx => format_gpx(&detail.track.id, &detail.track.title, &points),
                PointsFormat::Geojson => format_geojson(&detail.track, &points),
                PointsFormat::Json => {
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
                        serde_json::to_string_pretty(&payload).map_err(|e| {
                            CliError::Message(format!("JSON serialization failed: {e}"))
                        })? + "\n"
                    } else if json_mode {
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
                }
            };

            if let Some(raw_output) = output_flag {
                let resolved = resolve_output_path(raw_output);
                if let Some(parent) = resolved.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(&resolved, rendered_text.as_bytes())?;
                let resolved_str = resolved.to_string_lossy().into_owned();
                if json_mode {
                    write_json(
                        &WriteOutputSummary {
                            ok: true,
                            track_id: detail.track.id.clone(),
                            format: format.as_str().to_string(),
                            point_count: points.len(),
                            output_path: resolved_str,
                        },
                        pretty,
                    )?;
                } else {
                    println!(
                        "Wrote {} points ({}) to {}",
                        points.len(),
                        format.as_str(),
                        resolved_str
                    );
                }
            } else {
                print!("{rendered_text}");
            }
            Ok(0)
        }
    }
}
