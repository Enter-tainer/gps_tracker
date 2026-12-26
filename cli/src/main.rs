use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};

use traceveil::analyze::CoordSystem;
use traceveil::api::{clear_blob_cache, TraceveilClient};
use traceveil::commands::{
    run_auth_command, run_bbox_command, run_geotag_command, run_nearby_command,
    run_regions_command, run_stats_command, run_tracks_command, run_where_command, AuthCmdFlags,
    BboxCmdFlags, GeotagCmdFlags, NearbyCmdFlags, RegionsCmdFlags, StatsCmdFlags, TracksCmdFlags,
    WhereCmdFlags,
};
use traceveil::error::{CliError, Result};
use traceveil::output::{is_json_output, print_error, write_json};

#[derive(Debug, Parser)]
#[command(
    name = "traceveil",
    version,
    about = "Fast native CLI for Traceveil GPS tracks, spatial queries, and zero-copy RAW photo geotagging",
    after_help = "Exit Codes:\n  0  Success\n  1  Usage, validation, or API error\n  2  Authentication required / expired (run `traceveil auth login`)"
)]
struct Cli {
    /// Override Traceveil base URL (or env TRACEVEIL_URL)
    #[arg(long, global = true)]
    url: Option<String>,

    /// Override Bearer token (or env TRACEVEIL_TOKEN)
    #[arg(long, global = true)]
    token: Option<String>,

    /// Force compact JSON output (automatic when stdout is not a TTY)
    #[arg(long, global = true)]
    json: bool,

    /// Force human-readable output even when piped
    #[arg(long, global = true)]
    pretty: bool,

    /// Bypass local GPSL0 blob cache
    #[arg(long = "no-cache", global = true)]
    no_cache: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Authenticate with Cloudflare Access Managed OAuth
    Auth {
        #[command(subcommand)]
        command: AuthSubcmd,
    },
    /// Show aggregated track, fog, and visited region statistics
    Stats(StatsArgs),
    /// List, inspect, analyze, or export GPS tracks
    Tracks {
        #[command(subcommand)]
        command: TracksSubcmd,
    },
    /// List or inspect visited administrative regions
    Regions {
        #[command(subcommand)]
        command: RegionsSubcmd,
    },
    /// Query location at a specific timestamp
    Where(WhereArgs),
    /// Find tracks near a point (supports WGS-84 and GCJ-02)
    Nearby(NearbyArgs),
    /// Find tracks inside a geographic bounding box
    Bbox(BboxArgs),
    /// Manage local GPSL0 blob cache
    Cache {
        #[command(subcommand)]
        command: CacheSubcmd,
    },
    /// Geotag RAW/JPEG photos using Traceveil online tracks or local GPX/GPZ/GPSL0 files
    Geotag(GeotagArgs),
}

#[derive(Debug, Subcommand)]
enum AuthSubcmd {
    /// Log in via Cloudflare Access Managed OAuth (PKCE + DCR)
    Login {
        #[arg(long)]
        port: Option<u16>,
        #[arg(long = "redirect-host")]
        redirect_host: Option<String>,
        #[arg(long = "redirect-uri")]
        redirect_uri: Option<String>,
        #[arg(long)]
        resource: Option<String>,
        #[arg(long)]
        manual: bool,
        #[arg(long = "no-browser")]
        no_browser: bool,
        #[arg(long)]
        scope: Option<String>,
        #[arg(long = "client-id")]
        client_id: Option<String>,
    },
    /// Check current authentication session status
    Status,
    /// Print current access token (auto-refreshing if expired)
    Token,
    /// Revoke remote token (if supported) and remove local credentials
    Logout,
}

#[derive(Debug, Args)]
struct StatsArgs {
    #[arg(long)]
    year: Option<String>,
    #[arg(long)]
    month: Option<String>,
    #[arg(long)]
    from: Option<String>,
    #[arg(long)]
    to: Option<String>,
}

#[derive(Debug, Subcommand)]
enum TracksSubcmd {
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
        #[arg(long = "stop-radius")]
        stop_radius: Option<f64>,
        #[arg(long = "stop-min-min")]
        stop_min_min: Option<f64>,
        #[arg(long = "max-waypoints")]
        max_waypoints: Option<i64>,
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
        #[arg(long)]
        format: Option<String>,
        #[arg(short = 'o', long)]
        output: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
enum RegionsSubcmd {
    /// List visited regions
    List {
        #[arg(long)]
        level: Option<i64>,
        #[arg(long)]
        country: Option<String>,
        #[arg(long)]
        parent: Option<i64>,
        #[arg(short = 'q', long, alias = "query")]
        search: Option<String>,
        #[arg(long)]
        sort: Option<String>,
        #[arg(long)]
        limit: Option<i64>,
        #[arg(long)]
        offset: Option<i64>,
    },
    /// Show details, hierarchy, and tracks for a visited region
    Show {
        target: String,
        #[arg(long)]
        level: Option<i64>,
        #[arg(long)]
        country: Option<String>,
        #[arg(long)]
        limit: Option<i64>,
        #[arg(long)]
        offset: Option<i64>,
    },
}

#[derive(Debug, Args)]
struct WhereArgs {
    #[arg(long)]
    at: String,
    #[arg(long = "window-hours")]
    window_hours: Option<f64>,
}

#[derive(Debug, Args)]
struct NearbyArgs {
    #[arg(long, allow_hyphen_values = true)]
    lat: f64,
    #[arg(long, allow_hyphen_values = true)]
    lon: f64,
    #[arg(long)]
    radius: Option<f64>,
    #[arg(long)]
    coord: Option<String>,
    #[arg(long)]
    exact: bool,
    #[arg(long)]
    from: Option<String>,
    #[arg(long)]
    to: Option<String>,
    #[arg(long)]
    limit: Option<i64>,
}

#[derive(Debug, Args)]
struct BboxArgs {
    #[arg(long = "min-lat", allow_hyphen_values = true)]
    min_lat: f64,
    #[arg(long = "min-lon", allow_hyphen_values = true)]
    min_lon: f64,
    #[arg(long = "max-lat", allow_hyphen_values = true)]
    max_lat: f64,
    #[arg(long = "max-lon", allow_hyphen_values = true)]
    max_lon: f64,
    #[arg(long)]
    coord: Option<String>,
    #[arg(long)]
    exact: bool,
    #[arg(long)]
    from: Option<String>,
    #[arg(long)]
    to: Option<String>,
    #[arg(long)]
    limit: Option<i64>,
}

#[derive(Debug, Subcommand)]
enum CacheSubcmd {
    /// Remove all cached local .gpsl0 blobs and .etag files
    Clear,
}

#[derive(Debug, Args)]
struct GeotagArgs {
    /// Photo directories or individual photo files to geotag
    #[arg(value_name = "PATH")]
    paths: Vec<PathBuf>,

    /// Additional directories to scan (compatible with legacy geotag CLI)
    #[arg(long = "dirs", alias = "directories", num_args = 1..)]
    dirs: Vec<PathBuf>,

    /// Local GPX / GPZ / GPSL0 track files (if omitted, tracks are fetched automatically from Traceveil)
    #[arg(long = "gpx", alias = "gpx-files", num_args = 1..)]
    gpx: Vec<PathBuf>,

    /// Optional EXIF capture-date filter expression, e.g. "date >= 2026-01-01 and date < 2026-02-01"
    #[arg(long = "filter", alias = "date-expression")]
    filter: Option<String>,

    /// Fallback timezone offset when EXIF lacks OffsetTimeOriginal (e.g. +08:00, -05:00, Z; default: local TZ)
    #[arg(long, allow_hyphen_values = true)]
    tz: Option<String>,

    /// Camera clock correction in seconds (added to photo capture time, e.g. -3 or 3600)
    #[arg(
        long = "time-offset",
        default_value_t = 0.0,
        allow_hyphen_values = true
    )]
    time_offset: f64,

    /// Maximum gap in seconds between consecutive track points for linear interpolation
    #[arg(long = "max-gap", default_value_t = 300)]
    max_gap: i64,

    /// Maximum time delta in seconds to snap to nearest track point outside max-gap or track bounds (0 disables snapping)
    #[arg(long = "max-nearest", default_value_t = 60)]
    max_nearest: i64,

    /// Overwrite existing GPS tags (by default photos that already have GPS are skipped)
    #[arg(long)]
    force: bool,

    /// Preview matched locations and write engines without modifying any files
    #[arg(long = "dry-run")]
    dry_run: bool,

    /// Disable ExifTool fallback for unsupported file formats
    #[arg(long = "no-fallback")]
    no_fallback: bool,

    /// Do not restore original file mtime after tagging
    #[arg(long = "no-preserve-mtime")]
    no_preserve_mtime: bool,

    /// Worker thread count (0 = automatic)
    #[arg(
        short = 't',
        long = "threads",
        alias = "concurrency",
        default_value_t = 0
    )]
    concurrency: usize,
}

fn parse_coord_opt(raw: Option<&str>) -> Result<Option<CoordSystem>> {
    let Some(s) = raw else {
        return Ok(None);
    };
    match s.trim().to_ascii_lowercase().as_str() {
        "wgs84" => Ok(Some(CoordSystem::Wgs84)),
        "gcj02" => Ok(Some(CoordSystem::Gcj02)),
        other => Err(CliError::InvalidArgs(format!(
            "Invalid --coord \"{other}\". Expected wgs84 or gcj02."
        ))),
    }
}

fn dispatch(cli: Cli, json_mode: bool) -> Result<i32> {
    let pretty = cli.pretty;
    let no_cache = cli.no_cache;

    match cli.command {
        Commands::Auth { command } => match command {
            AuthSubcmd::Login {
                port,
                redirect_host,
                redirect_uri,
                resource,
                manual,
                no_browser,
                scope,
                client_id,
            } => run_auth_command(
                "login",
                AuthCmdFlags {
                    url: cli.url,
                    port,
                    redirect_host,
                    redirect_uri,
                    resource,
                    manual,
                    no_browser,
                    scope,
                    client_id,
                    json_mode,
                    pretty,
                },
            ),
            AuthSubcmd::Status => run_auth_command(
                "status",
                AuthCmdFlags {
                    url: cli.url,
                    json_mode,
                    pretty,
                    ..Default::default()
                },
            ),
            AuthSubcmd::Token => run_auth_command(
                "token",
                AuthCmdFlags {
                    url: cli.url,
                    json_mode,
                    pretty,
                    ..Default::default()
                },
            ),
            AuthSubcmd::Logout => run_auth_command(
                "logout",
                AuthCmdFlags {
                    url: cli.url,
                    json_mode,
                    pretty,
                    ..Default::default()
                },
            ),
        },
        Commands::Cache { command } => match command {
            CacheSubcmd::Clear => {
                let res = clear_blob_cache();
                if json_mode {
                    let obj = serde_json::json!({
                        "ok": true,
                        "cache_dir": res.cache_dir,
                        "removed_files": res.removed_files
                    });
                    write_json(&obj, pretty)?;
                } else {
                    println!(
                        "Cleared {} cached file(s) from {}",
                        res.removed_files, res.cache_dir
                    );
                }
                Ok(0)
            }
        },
        Commands::Geotag(args) => {
            let mut inputs = args.paths;
            inputs.extend(args.dirs);
            let client = if args.gpx.is_empty() {
                Some(TraceveilClient::new(
                    cli.url.as_deref(),
                    cli.token.as_deref(),
                )?)
            } else {
                None
            };
            run_geotag_command(
                client.as_ref(),
                GeotagCmdFlags {
                    inputs,
                    gpx_files: args.gpx,
                    filter: args.filter,
                    tz: args.tz,
                    time_offset: args.time_offset,
                    max_gap: args.max_gap,
                    max_nearest: args.max_nearest,
                    force: args.force,
                    dry_run: args.dry_run,
                    no_fallback: args.no_fallback,
                    no_preserve_mtime: args.no_preserve_mtime,
                    concurrency: args.concurrency,
                    no_cache,
                    json_mode,
                    pretty,
                },
            )
        }
        other => {
            let client = TraceveilClient::new(cli.url.as_deref(), cli.token.as_deref())?;
            match other {
                Commands::Stats(args) => run_stats_command(
                    &client,
                    StatsCmdFlags {
                        year: args.year,
                        month: args.month,
                        from: args.from,
                        to: args.to,
                        json_mode,
                        pretty,
                    },
                ),
                Commands::Tracks { command } => match command {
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
                    } => run_tracks_command(
                        &client,
                        "list",
                        &[],
                        TracksCmdFlags {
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
                            no_cache,
                            json_mode,
                            pretty,
                            ..Default::default()
                        },
                    ),
                    TracksSubcmd::Show { id } => run_tracks_command(
                        &client,
                        "show",
                        &[id],
                        TracksCmdFlags {
                            no_cache,
                            json_mode,
                            pretty,
                            ..Default::default()
                        },
                    ),
                    TracksSubcmd::Analyze {
                        id,
                        stop_radius,
                        stop_min_min,
                        max_waypoints,
                    } => run_tracks_command(
                        &client,
                        "analyze",
                        &[id],
                        TracksCmdFlags {
                            stop_radius,
                            stop_min_min,
                            max_waypoints,
                            no_cache,
                            json_mode,
                            pretty,
                            ..Default::default()
                        },
                    ),
                    TracksSubcmd::Points {
                        id,
                        from_ts,
                        to_ts,
                        max_points,
                        format,
                        output,
                    } => run_tracks_command(
                        &client,
                        "points",
                        &[id],
                        TracksCmdFlags {
                            from_ts,
                            to_ts,
                            max_points,
                            format,
                            output,
                            no_cache,
                            json_mode,
                            pretty,
                            ..Default::default()
                        },
                    ),
                },
                Commands::Regions { command } => match command {
                    RegionsSubcmd::List {
                        level,
                        country,
                        parent,
                        search,
                        sort,
                        limit,
                        offset,
                    } => run_regions_command(
                        &client,
                        "list",
                        &[],
                        RegionsCmdFlags {
                            level,
                            country,
                            parent,
                            search,
                            sort,
                            limit,
                            offset,
                            json_mode,
                            pretty,
                        },
                    ),
                    RegionsSubcmd::Show {
                        target,
                        level,
                        country,
                        limit,
                        offset,
                    } => run_regions_command(
                        &client,
                        "show",
                        &[target],
                        RegionsCmdFlags {
                            level,
                            country,
                            limit,
                            offset,
                            json_mode,
                            pretty,
                            ..Default::default()
                        },
                    ),
                },
                Commands::Where(args) => run_where_command(
                    &client,
                    WhereCmdFlags {
                        at: args.at,
                        window_hours: args.window_hours,
                        no_cache,
                        json_mode,
                        pretty,
                    },
                ),
                Commands::Nearby(args) => run_nearby_command(
                    &client,
                    NearbyCmdFlags {
                        lat: args.lat,
                        lon: args.lon,
                        radius: args.radius,
                        coord: parse_coord_opt(args.coord.as_deref())?,
                        exact: args.exact,
                        from: args.from,
                        to: args.to,
                        limit: args.limit,
                        no_cache,
                        json_mode,
                        pretty,
                    },
                ),
                Commands::Bbox(args) => run_bbox_command(
                    &client,
                    BboxCmdFlags {
                        min_lat: args.min_lat,
                        min_lon: args.min_lon,
                        max_lat: args.max_lat,
                        max_lon: args.max_lon,
                        coord: parse_coord_opt(args.coord.as_deref())?,
                        exact: args.exact,
                        from: args.from,
                        to: args.to,
                        limit: args.limit,
                        no_cache,
                        json_mode,
                        pretty,
                    },
                ),
                Commands::Auth { .. } | Commands::Cache { .. } | Commands::Geotag(_) => {
                    unreachable!()
                }
            }
        }
    }
}

fn main() -> ExitCode {
    let raw_args: Vec<String> = std::env::args().collect();
    let json_hint = is_json_output(
        raw_args.iter().any(|a| a == "--json"),
        raw_args.iter().any(|a| a == "--pretty"),
    );

    let cli = match Cli::try_parse() {
        Ok(c) => c,
        Err(e) => {
            use clap::error::ErrorKind;
            if matches!(e.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion) {
                let _ = e.print();
                return ExitCode::SUCCESS;
            }
            if json_hint {
                print_error(&CliError::InvalidArgs(e.to_string()), true);
            } else {
                let _ = e.print();
            }
            return ExitCode::from(1);
        }
    };

    let json_mode = is_json_output(cli.json, cli.pretty);
    match dispatch(cli, json_mode) {
        Ok(code) => ExitCode::from((code.clamp(0, 255)) as u8),
        Err(err) => {
            print_error(&err, json_mode);
            ExitCode::from(err.exit_code() as u8)
        }
    }
}
