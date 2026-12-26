use std::collections::{HashMap, HashSet};
use std::io::{self, IsTerminal};
use std::path::PathBuf;

use chrono::{DateTime, Duration, Local, Utc};
use rayon::prelude::*;

use crate::analyze::decode_track_points;
use crate::api::{AgentTrackItem, TraceveilClient};
use crate::commands::tracks::TracksListResponse;
use crate::error::{CliError, Result};
use crate::geotag::{
    run_geotag, FetchedTrack, GeotagOptions, GeotagReport, TrackPoint, TrackSource,
};
use crate::output::write_json;

const MAX_TRACK_LIST_PAGES: usize = 50;
const TRACK_LIST_PAGE_LIMIT: usize = 100;

#[derive(Debug, Clone)]
pub struct GeotagCmdFlags {
    pub inputs: Vec<PathBuf>,
    pub gpx_files: Vec<PathBuf>,
    pub filter: Option<String>,
    pub tz: Option<String>,
    pub time_offset: f64,
    pub max_gap: i64,
    pub max_nearest: i64,
    pub force: bool,
    pub dry_run: bool,
    pub no_fallback: bool,
    pub no_preserve_mtime: bool,
    pub concurrency: usize,
    pub no_cache: bool,
    pub json_mode: bool,
    pub pretty: bool,
}

pub fn parse_tz_offset_arg(raw: Option<&str>) -> Result<i32> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(Local::now().offset().local_minus_utc());
    };
    if s.eq_ignore_ascii_case("Z") || s.eq_ignore_ascii_case("UTC") {
        return Ok(0);
    }
    let bytes = s.as_bytes();
    let sign = match bytes.first().copied() {
        Some(b'+') => 1,
        Some(b'-') => -1,
        _ => {
            return Err(CliError::InvalidArgs(format!(
                "Invalid --tz \"{s}\". Expected format like +08:00, -05:00, +0900, or Z."
            )));
        }
    };
    let rest = &s[1..];
    let (h_str, m_str) = if let Some((h, m)) = rest.split_once(':') {
        (h, m)
    } else if rest.len() == 4 {
        (&rest[0..2], &rest[2..4])
    } else if rest.len() == 1 || rest.len() == 2 {
        (rest, "0")
    } else {
        return Err(CliError::InvalidArgs(format!(
            "Invalid --tz \"{s}\". Expected format like +08:00, -05:00, or Z."
        )));
    };
    let hours: i32 = h_str
        .parse()
        .map_err(|_| CliError::InvalidArgs(format!("Invalid --tz hours in \"{s}\"")))?;
    let mins: i32 = m_str
        .parse()
        .map_err(|_| CliError::InvalidArgs(format!("Invalid --tz minutes in \"{s}\"")))?;
    if !(0..=14).contains(&hours) || !(0..=59).contains(&mins) {
        return Err(CliError::InvalidArgs(format!(
            "Timezone offset out of range in --tz \"{s}\""
        )));
    }
    Ok(sign * (hours * 3600 + mins * 60))
}

struct TraceveilTrackSource<'a> {
    client: &'a TraceveilClient,
    no_cache: bool,
}

impl<'a> TrackSource for TraceveilTrackSource<'a> {
    fn fetch_for_ranges(&self, ranges: &[(i64, i64)]) -> Result<Vec<FetchedTrack>> {
        if ranges.is_empty() {
            return Ok(Vec::new());
        }

        let mut matched_by_id: HashMap<String, AgentTrackItem> = HashMap::new();
        let mut queried_date_windows: HashSet<(String, String)> = HashSet::new();

        for &(start_s, end_s) in ranges {
            // Pad by +/- 1 full day on the YYYY-MM-DD query to cover timezone & cross-midnight boundaries,
            // then filter precisely against each track's Unix epoch [start_time, end_time].
            let from_dt = DateTime::<Utc>::from_timestamp(start_s, 0)
                .unwrap_or_else(|| DateTime::<Utc>::from_timestamp(0, 0).unwrap())
                - Duration::days(1);
            let to_dt = DateTime::<Utc>::from_timestamp(end_s, 0)
                .unwrap_or_else(|| DateTime::<Utc>::from_timestamp(0, 0).unwrap())
                + Duration::days(1);
            let from_str = from_dt.format("%Y-%m-%d").to_string();
            let to_str = to_dt.format("%Y-%m-%d").to_string();

            if !queried_date_windows.insert((from_str.clone(), to_str.clone())) {
                continue;
            }

            let mut offset = 0usize;
            for _ in 0..MAX_TRACK_LIST_PAGES {
                let mut params = url::form_urlencoded::Serializer::new(String::new());
                params.append_pair("from", &from_str);
                params.append_pair("to", &to_str);
                params.append_pair("sort", "date_asc");
                params.append_pair("limit", &TRACK_LIST_PAGE_LIMIT.to_string());
                params.append_pair("offset", &offset.to_string());

                let res: TracksListResponse = self
                    .client
                    .get_json(&format!("/api/agent/tracks?{}", params.finish()))?;
                let page_len = res.tracks.len();
                for track in res.tracks {
                    let overlaps = ranges.iter().any(|&(r_start, r_end)| {
                        track.end_time >= r_start && track.start_time <= r_end
                    });
                    if overlaps {
                        matched_by_id.entry(track.id.clone()).or_insert(track);
                    }
                }
                if !res.truncated || page_len == 0 {
                    break;
                }
                offset += page_len;
            }
        }

        let mut matched_tracks: Vec<AgentTrackItem> = matched_by_id.into_values().collect();
        matched_tracks.sort_by_key(|t| (t.start_time, t.id.clone()));

        if matched_tracks.is_empty() {
            return Ok(Vec::new());
        }

        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(6.min(matched_tracks.len().max(1)))
            .build()
            .map_err(|e| CliError::Message(format!("Failed to build download thread pool: {e}")))?;

        let results: Vec<Result<FetchedTrack>> = pool.install(|| {
            matched_tracks
                .into_par_iter()
                .map(|track| {
                    let bytes = self.client.get_track_gpsl0(&track.id, self.no_cache)?;
                    let decoded = decode_track_points(&bytes)?;
                    let points = decoded
                        .into_iter()
                        .map(|p| TrackPoint {
                            ts_ms: i64::from(p.ts) * 1000,
                            lat: p.lat,
                            lon: p.lon,
                            alt: Some(p.alt),
                        })
                        .collect();
                    Ok(FetchedTrack {
                        id: track.id,
                        title: track.title,
                        points,
                    })
                })
                .collect()
        });

        let mut fetched = Vec::with_capacity(results.len());
        for res in results {
            fetched.push(res?);
        }
        Ok(fetched)
    }
}

fn print_human_report(report: &GeotagReport, dry_run: bool) {
    let total_tagged = report.tagged_tiff_append + report.tagged_jpeg_app1 + report.tagged_exiftool;
    let mode_label = if dry_run { " (DRY RUN)" } else { "" };
    println!(
        "Geotag complete{mode_label} in {:.2}s (tracks used: {})",
        report.elapsed_ms as f64 / 1000.0,
        report.tracks_used
    );
    println!("  Scanned            : {}", report.scanned);
    println!(
        "  Tagged             : {} (TIFF append: {}, JPEG APP1: {}, ExifTool fallback: {})",
        total_tagged, report.tagged_tiff_append, report.tagged_jpeg_app1, report.tagged_exiftool
    );
    if report.skipped_existing_gps > 0 {
        println!("  Skipped (has GPS)  : {}", report.skipped_existing_gps);
    }
    if report.skipped_filtered > 0 {
        println!("  Skipped (filtered) : {}", report.skipped_filtered);
    }
    if report.skipped_no_time > 0 {
        println!("  Skipped (no time)  : {}", report.skipped_no_time);
    }
    if report.skipped_no_match > 0 {
        println!("  Skipped (no match) : {}", report.skipped_no_match);
    }
    if report.failed > 0 {
        println!("  Failed             : {}", report.failed);
        for err in report.errors.iter().take(10) {
            eprintln!("    [FAIL] {}: {}", err.path.display(), err.message);
        }
        if report.errors.len() > 10 {
            eprintln!("    ... and {} more error(s)", report.errors.len() - 10);
        }
    }
    if dry_run && !report.items.is_empty() {
        println!(
            "\nPreview (first {} matched items):",
            report.items.len().min(20)
        );
        for item in report.items.iter().take(20) {
            if let (Some(lat), Some(lon)) = (item.lat, item.lon) {
                let alt_str = item
                    .alt
                    .map(|a| format!(" alt={a:.1}m"))
                    .unwrap_or_default();
                let eng = item
                    .engine
                    .map(|e| format!("{e:?}"))
                    .unwrap_or_else(|| "-".to_string());
                println!(
                    "  [{}] {} -> ({:.6}, {:.6}){}",
                    eng,
                    item.path.display(),
                    lat,
                    lon,
                    alt_str
                );
            }
        }
        if report.items.len() > 20 {
            println!("  ... and {} more item(s)", report.items.len() - 20);
        }
    }
}

pub fn run_geotag_command(client: Option<&TraceveilClient>, flags: GeotagCmdFlags) -> Result<i32> {
    if flags.inputs.is_empty() {
        return Err(CliError::InvalidArgs(
            "Provide at least one photo directory or file path (e.g. `traceveil geotag ./photos`)."
                .to_string(),
        ));
    }

    let fallback_tz_offset_sec = parse_tz_offset_arg(flags.tz.as_deref())?;

    let opts = GeotagOptions {
        inputs: flags.inputs,
        gpx_files: flags.gpx_files,
        filter_expr: flags.filter,
        fallback_tz_offset_sec,
        time_offset_s: flags.time_offset,
        max_gap_s: flags.max_gap,
        max_nearest_s: flags.max_nearest,
        force: flags.force,
        dry_run: flags.dry_run,
        allow_fallback: !flags.no_fallback,
        preserve_mtime: !flags.no_preserve_mtime,
        concurrency: flags.concurrency,
        show_progress: !flags.json_mode && io::stderr().is_terminal(),
    };

    let report = if opts.gpx_files.is_empty() {
        let Some(c) = client else {
            return Err(CliError::auth_required(
                "Not logged in and no local --gpx files provided. Run `traceveil auth login --url https://<your-host>` first.",
            ));
        };
        let src = TraceveilTrackSource {
            client: c,
            no_cache: flags.no_cache,
        };
        run_geotag(Some(&src), &opts)?
    } else {
        run_geotag(None, &opts)?
    };

    if flags.json_mode {
        write_json(&report, flags.pretty)?;
    } else {
        print_human_report(&report, flags.dry_run);
    }

    Ok(if report.failed > 0 { 1 } else { 0 })
}
