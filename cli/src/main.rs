use std::process::ExitCode;

use clap::{Parser, Subcommand};

use traceveil::api::{clear_blob_cache, TraceveilClient};
use traceveil::commands::auth::{self, AuthSubcmd};
use traceveil::commands::geotag::{self, GeotagArgs};
use traceveil::commands::regions::{self, RegionsSubcmd};
use traceveil::commands::spatial::{self, BboxArgs, NearbyArgs, WhereArgs};
use traceveil::commands::stats::{self, StatsArgs};
use traceveil::commands::tracks::{self, TracksSubcmd};
use traceveil::commands::GlobalOpts;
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
    #[command(flatten)]
    global: GlobalOpts,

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
enum CacheSubcmd {
    /// Remove all cached local .gpsl0 blobs and .etag files
    Clear,
}

fn dispatch(cli: Cli) -> Result<i32> {
    let g = &cli.global;
    match &cli.command {
        Commands::Auth { command } => auth::run(command, g),
        Commands::Geotag(args) => geotag::run(args, g),
        Commands::Cache {
            command: CacheSubcmd::Clear,
        } => {
            let res = clear_blob_cache();
            if g.json_mode() {
                write_json(
                    &serde_json::json!({
                        "ok": true,
                        "cache_dir": res.cache_dir,
                        "removed_files": res.removed_files
                    }),
                    g.pretty,
                )?;
            } else {
                println!(
                    "Cleared {} cached file(s) from {}",
                    res.removed_files, res.cache_dir
                );
            }
            Ok(0)
        }
        other => {
            let client = TraceveilClient::new(g.url.as_deref(), g.token.as_deref())?;
            match other {
                Commands::Stats(args) => stats::run(&client, args, g),
                Commands::Tracks { command } => tracks::run(&client, command, g),
                Commands::Regions { command } => regions::run(&client, command, g),
                Commands::Where(args) => spatial::run_where(&client, args, g),
                Commands::Nearby(args) => spatial::run_nearby(&client, args, g),
                Commands::Bbox(args) => spatial::run_bbox(&client, args, g),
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

    let json_mode = cli.global.json_mode();
    match dispatch(cli) {
        Ok(code) => ExitCode::from((code.clamp(0, 255)) as u8),
        Err(err) => {
            print_error(&err, json_mode);
            ExitCode::from(err.exit_code() as u8)
        }
    }
}
