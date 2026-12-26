use serde::{Deserialize, Serialize};

use crate::api::TraceveilClient;
use crate::error::Result;
use crate::output::{format_duration_human, write_json};

#[derive(Debug, Clone, Default)]
pub struct StatsCmdFlags {
    pub year: Option<String>,
    pub month: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub json_mode: bool,
    pub pretty: bool,
}

pub type StatsFlags = StatsCmdFlags;

impl From<&StatsCmdFlags> for StatsCmdFlags {
    fn from(value: &StatsCmdFlags) -> Self {
        value.clone()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StatsFilter {
    pub year: Option<String>,
    pub month: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StatsData {
    #[serde(rename = "trackCount")]
    pub track_count: i64,
    #[serde(rename = "totalPoints")]
    pub total_points: i64,
    #[serde(rename = "totalDistanceM")]
    pub total_distance_m: i64,
    #[serde(rename = "totalDistanceKm")]
    pub total_distance_km: f64,
    #[serde(rename = "totalDurationS")]
    pub total_duration_s: i64,
    #[serde(rename = "totalElevGainM")]
    pub total_elev_gain_m: i64,
    #[serde(rename = "firstDate")]
    pub first_date: Option<String>,
    #[serde(rename = "lastDate")]
    pub last_date: Option<String>,
    #[serde(rename = "visitedTilesZ15", default)]
    pub visited_tiles_z15: Option<i64>,
    #[serde(rename = "exploredCellsZ21", default)]
    pub explored_cells_z21: Option<i64>,
    #[serde(rename = "exploredAreaKm2", default)]
    pub explored_area_km2: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct VisitedRegionCounts {
    pub l0: i64,
    pub l1: i64,
    pub l2: i64,
    pub l3: i64,
    pub total: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StatsByYear {
    pub year: String,
    #[serde(rename = "trackCount")]
    pub track_count: i64,
    #[serde(rename = "distanceM")]
    pub distance_m: i64,
    #[serde(rename = "distanceKm")]
    pub distance_km: f64,
    #[serde(rename = "durationS")]
    pub duration_s: i64,
    #[serde(rename = "elevGainM")]
    pub elev_gain_m: i64,
    #[serde(rename = "pointCount")]
    pub point_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StatsResponse {
    pub filter: StatsFilter,
    pub stats: StatsData,
    #[serde(rename = "visitedRegionCounts", default)]
    pub visited_region_counts: Option<VisitedRegionCounts>,
    #[serde(rename = "byYear", default)]
    pub by_year: Vec<StatsByYear>,
}

pub fn run_stats_command<F: Into<StatsCmdFlags>>(
    client: &TraceveilClient,
    flags: F,
) -> Result<i32> {
    let flags = flags.into();
    let mut params = url::form_urlencoded::Serializer::new(String::new());
    if let Some(year) = flags.year.as_deref().filter(|s| !s.is_empty()) {
        params.append_pair("year", year);
    }
    if let Some(month) = flags.month.as_deref().filter(|s| !s.is_empty()) {
        params.append_pair("month", month);
    }
    if let Some(from) = flags.from.as_deref().filter(|s| !s.is_empty()) {
        params.append_pair("from", from);
    }
    if let Some(to) = flags.to.as_deref().filter(|s| !s.is_empty()) {
        params.append_pair("to", to);
    }
    let qs = params.finish();
    let path = if qs.is_empty() {
        "/api/agent/stats".to_string()
    } else {
        format!("/api/agent/stats?{qs}")
    };
    let res = client.get_json::<StatsResponse>(&path)?;

    if flags.json_mode {
        write_json(&res, flags.pretty)?;
        return Ok(0);
    }

    let s = &res.stats;
    println!(
        "Tracks      : {}\nDistance    : {:.2} km\nDuration    : {}\nElev Gain   : {} m\nPoints      : {}\nDate Range  : {} .. {}",
        s.track_count,
        s.total_distance_km,
        format_duration_human(s.total_duration_s as f64),
        s.total_elev_gain_m,
        s.total_points,
        s.first_date.as_deref().unwrap_or("-"),
        s.last_date.as_deref().unwrap_or("-")
    );
    if let Some(explored_area_km2) = s.explored_area_km2 {
        println!(
            "Fog Explored: {} km^2 ({} Z15 tiles)",
            explored_area_km2,
            s.visited_tiles_z15.unwrap_or(0)
        );
    }
    if let Some(r) = &res.visited_region_counts {
        println!(
            "Regions     : L0={}, L1={}, L2={}, L3={} (total {})",
            r.l0, r.l1, r.l2, r.l3, r.total
        );
    }
    if !res.by_year.is_empty() {
        println!("\nBy Year:");
        for y in &res.by_year {
            println!(
                "  {}: {} tracks, {:.1} km, {}, +{} m",
                y.year,
                y.track_count,
                y.distance_km,
                format_duration_human(y.duration_s as f64),
                y.elev_gain_m
            );
        }
    }
    Ok(0)
}
