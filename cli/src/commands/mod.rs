use clap::Args;

use crate::output::is_json_output;

pub mod auth;
pub mod geotag;
pub mod regions;
pub mod spatial;
pub mod stats;
pub mod tracks;

#[derive(Debug, Clone, Default, Args)]
pub struct GlobalOpts {
    /// Override Traceveil base URL (or env TRACEVEIL_URL)
    #[arg(long, global = true)]
    pub url: Option<String>,

    /// Override Bearer token (or env TRACEVEIL_TOKEN)
    #[arg(long, global = true)]
    pub token: Option<String>,

    /// Force compact JSON output (automatic when stdout is not a TTY)
    #[arg(long, global = true)]
    pub json: bool,

    /// Force human-readable output even when piped
    #[arg(long, global = true)]
    pub pretty: bool,

    /// Bypass local GPSL0 blob cache
    #[arg(long = "no-cache", global = true)]
    pub no_cache: bool,
}

impl GlobalOpts {
    pub fn json_mode(&self) -> bool {
        is_json_output(self.json, self.pretty)
    }
}
