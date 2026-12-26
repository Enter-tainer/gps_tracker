use std::collections::{HashMap, HashSet};
use std::io::{self, IsTerminal};
use std::path::PathBuf;
use std::str::FromStr;

use chrono::{DateTime, Duration, FixedOffset, Local, Utc};
use clap::Args;
use rayon::prelude::*;

use crate::analyze::decode_track_points;
use crate::api::{AgentTrackItem, TraceveilClient};
use crate::commands::tracks::TracksListResponse;
use crate::commands::GlobalOpts;
use crate::error::{CliError, Result};
use crate::geotag::{
    run_geotag, FetchedTrack, GeotagOptions, GeotagReport, TrackPoint, TrackSource,
};
use crate::output::write_json;

const MAX_TRACK_LIST_PAGES: usize = 50;
const TRACK_LIST_PAGE_LIMIT: usize = 100;

fn parse_fixed_offset(raw: &str) -> std::result::Result<FixedOffset, String> {
    let s = raw.trim();
    if s.eq_ignore_ascii_case("Z") || s.eq_ignore_ascii_case("UTC") {
        return Ok(FixedOffset::east_opt(0).unwrap());
    }
    if let Ok(off) = FixedOffset::from_str(s) {
        return Ok(off);
    }
    // Also accept compact "+0800" / "-0500" or "+8" / "-5"
    if let Ok(hours) = s.parse::<i32>() {
        if (-14..=14).contains(&hours) {
            return FixedOffset::east_opt(hours * 3600)
                .ok_or_else(|| format!("Timezone offset out of range: \"{s}\""));
        }
    }
    if s.len() == 5 && (s.starts_with('+') || s.starts_with('-')) {
        let with_colon = format!("{}:{}", &s[..3], &s[3..]);
        if let Ok(off) = FixedOffset::from_str(&with_colon) {
            return Ok(off);
        }
    }
    Err(format!(
        "Invalid timezone offset \"{s}\". Expected e.g. +08:00, -05:00, +0900, or Z."
    ))
}

#[derive(Debug, Clone, Args)]
pub struct GeotagArgs {
    /// Photo directories or individual photo files to geotag
    #[arg(value_name = "PATH")]
    pub paths: Vec<PathBuf>,

    /// Additional directories to scan (compatible with legacy geotag CLI)
    #[arg(long = "dirs", alias = "directories", num_args = 1..)]
    pub dirs: Vec<PathBuf>,

    /// Local GPX / GPZ / GPSL0 track files (if omitted, tracks are fetched automatically from Traceveil)
    #[arg(long = "gpx", alias = "gpx-files", num_args = 1..)]
    pub gpx: Vec<PathBuf>,

    /// Optional EXIF capture-date filter expression, e.g. "date >= 2026-01-01 and date < 2026-02-01"
    #[arg(long = "filter", alias = "date-expression")]
    pub filter: Option<String>,

    /// Fallback timezone offset when EXIF lacks OffsetTimeOriginal (e.g. +08:00, -05:00, Z; default: local TZ)
    #[arg(long, value_parser = parse_fixed_offset, allow_hyphen_values = true)]
    pub tz: Option<FixedOffset>,

    /// Camera clock correction in seconds (added to photo capture time, e.g. -3 or 3600)
    #[arg(
        long = "time-offset",
        default_value_t = 0.0,
        allow_hyphen_values = true
    )]
    pub time_offset: f64,

    /// Maximum gap in seconds between consecutive track points for linear interpolation
    #[arg(long = "max-gap", default_value_t = 300)]
    pub max_gap: i64,

    /// Maximum time delta in seconds to snap to nearest track point outside max-gap or track bounds (0 disables snapping)
    #[arg(long = "max-nearest", default_value_t = 60)]
    pub max_nearest: i64,

    /// Overwrite existing GPS tags (by default photos that already have GPS are skipped)
    #[arg(long)]
    pub force: bool,

    /// Preview matched locations and write engines without modifying any files
    #[arg(long = "dry-run")]
    pub dry_run: bool,

    /// Disable ExifTool fallback for unsupported file formats
    #[arg(long = "no-fallback")]
    pub no_fallback: bool,

    /// Do not restore original file mtime after tagging
    #[arg(long = "no-preserve-mtime")]
    pub no_preserve_mtime: bool,

    /// Worker thread count (0 = automatic)
    #[arg(
        short = 't',
        long = "threads",
        alias = "concurrency",
        default_value_t = 0
    )]
    pub concurrency: usize,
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

pub fn run(args: &GeotagArgs, global: &GlobalOpts) -> Result<i32> {
    let mut inputs = args.paths.clone();
    inputs.extend(args.dirs.iter().cloned());
    if inputs.is_empty() {
        return Err(CliError::InvalidArgs(
            "Provide at least one photo directory or file path (e.g. `traceveil geotag ./photos`)."
                .to_string(),
        ));
    }

    let json_mode = global.json_mode();
    let fallback_tz_offset_sec = args
        .tz
        .map(|o| o.local_minus_utc())
        .unwrap_or_else(|| Local::now().offset().local_minus_utc());

    let opts = GeotagOptions {
        inputs,
        gpx_files: args.gpx.clone(),
        filter_expr: args.filter.clone(),
        fallback_tz_offset_sec,
        time_offset_s: args.time_offset,
        max_gap_s: args.max_gap,
        max_nearest_s: args.max_nearest,
        force: args.force,
        dry_run: args.dry_run,
        allow_fallback: !args.no_fallback,
        preserve_mtime: !args.no_preserve_mtime,
        concurrency: args.concurrency,
        show_progress: !json_mode && io::stderr().is_terminal(),
    };

    let report = if opts.gpx_files.is_empty() {
        let client = TraceveilClient::new(global.url.as_deref(), global.token.as_deref())?;
        let src = TraceveilTrackSource {
            client: &client,
            no_cache: global.no_cache,
        };
        run_geotag(Some(&src), &opts)?
    } else {
        run_geotag(None, &opts)?
    };

    if json_mode {
        write_json(&report, global.pretty)?;
    } else {
        print_human_report(&report, args.dry_run);
    }

    Ok(if report.failed > 0 { 1 } else { 0 })
}
