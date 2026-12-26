use clap::Subcommand;
use serde::{Deserialize, Serialize};

use crate::api::{AgentRegionItem, AgentTrackItem, TraceveilClient};
use crate::commands::GlobalOpts;
use crate::error::{CliError, Result};
use crate::output::{format_duration_human, write_json};

#[derive(Debug, Clone, Subcommand)]
pub enum RegionsSubcmd {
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RegionsListResponse {
    pub total: i64,
    pub limit: i64,
    pub offset: i64,
    pub truncated: bool,
    pub regions: Vec<AgentRegionItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RegionTrackItem {
    #[serde(flatten)]
    pub track: AgentTrackItem,
    #[serde(rename = "regionCellCount")]
    pub region_cell_count: i64,
    #[serde(rename = "regionFirstTs")]
    pub region_first_ts: i64,
    #[serde(rename = "regionLastTs")]
    pub region_last_ts: i64,
    #[serde(rename = "regionFirstIso")]
    pub region_first_iso: Option<String>,
    #[serde(rename = "regionLastIso")]
    pub region_last_iso: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RegionDetailResponse {
    pub region: AgentRegionItem,
    pub ancestors: Vec<AgentRegionItem>,
    pub children: Vec<AgentRegionItem>,
    #[serde(rename = "tracksTotal")]
    pub tracks_total: i64,
    #[serde(rename = "tracksTruncated")]
    pub tracks_truncated: bool,
    pub tracks: Vec<RegionTrackItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AmbiguousCandidate {
    pub rid: i64,
    pub level: i64,
    pub country: String,
    #[serde(rename = "nameZh")]
    pub name_zh: String,
    #[serde(rename = "nameEn")]
    pub name_en: String,
}

#[derive(Serialize)]
struct RegionDetailWithAmbiguity<'a> {
    #[serde(flatten)]
    detail: &'a RegionDetailResponse,
    #[serde(skip_serializing_if = "Option::is_none")]
    ambiguous_candidates: Option<&'a [AmbiguousCandidate]>,
}

fn sort_alias(sort: &str) -> &str {
    match sort {
        "heat" => "heat",
        "days" | "visit_days" => "visit_days",
        "area" | "explored_area" => "explored_area",
        "recent" | "last_ts" => "last_ts",
        "tracks" | "track_count" => "track_count",
        other => other,
    }
}

fn region_short_name(region: &AgentRegionItem) -> &str {
    if !region.name_zh.is_empty() {
        &region.name_zh
    } else {
        &region.name_en
    }
}

fn region_display_name(region: &AgentRegionItem) -> String {
    if !region.name_zh.is_empty() && region.name_zh != region.name_en {
        format!("{} ({})", region.name_zh, region.name_en)
    } else if !region.name_en.is_empty() {
        region.name_en.clone()
    } else {
        region.name_zh.clone()
    }
}

fn candidate_display_name(candidate: &AmbiguousCandidate) -> String {
    if !candidate.name_zh.is_empty() && candidate.name_zh != candidate.name_en {
        format!("{} ({})", candidate.name_zh, candidate.name_en)
    } else if !candidate.name_en.is_empty() {
        candidate.name_en.clone()
    } else {
        candidate.name_zh.clone()
    }
}

/// Select a region by rid/name from search candidates and collect ambiguous alternatives.
pub fn select_region_candidate(
    regions: &[AgentRegionItem],
    target: &str,
) -> Option<(AgentRegionItem, Vec<AmbiguousCandidate>)> {
    if regions.is_empty() {
        return None;
    }
    let lower = target.trim().to_lowercase();
    let exact = regions
        .iter()
        .find(|r| r.name_zh.to_lowercase() == lower || r.name_en.to_lowercase() == lower);
    let chosen = exact.unwrap_or(&regions[0]);
    let ambiguous = if regions.len() > 1 {
        regions
            .iter()
            .filter(|r| r.rid != chosen.rid)
            .map(|r| AmbiguousCandidate {
                rid: r.rid,
                level: r.level,
                country: r.country.clone(),
                name_zh: r.name_zh.clone(),
                name_en: r.name_en.clone(),
            })
            .collect()
    } else {
        Vec::new()
    };
    Some((chosen.clone(), ambiguous))
}

pub fn run(client: &TraceveilClient, cmd: &RegionsSubcmd, global: &GlobalOpts) -> Result<i32> {
    let json_mode = global.json_mode();
    let pretty = global.pretty;

    match cmd {
        RegionsSubcmd::List {
            level,
            country,
            parent,
            search,
            sort,
            limit,
            offset,
        } => {
            let mut params = url::form_urlencoded::Serializer::new(String::new());
            if let Some(level) = level {
                params.append_pair("level", &level.to_string());
            }
            if let Some(country) = country.as_deref().filter(|s| !s.is_empty()) {
                params.append_pair("country", country);
            }
            if let Some(parent) = parent {
                params.append_pair("parent_id", &parent.to_string());
            }
            if let Some(search) = search.as_deref().filter(|s| !s.is_empty()) {
                params.append_pair("q", search);
            }
            if let Some(sort) = sort.as_deref().filter(|s| !s.is_empty()) {
                params.append_pair("sort", sort_alias(sort));
            }
            if let Some(limit) = limit {
                params.append_pair("limit", &limit.to_string());
            }
            if let Some(offset) = offset {
                params.append_pair("offset", &offset.to_string());
            }
            let qs = params.finish();
            let res =
                client.get_json::<RegionsListResponse>(&format!("/api/agent/regions?{qs}"))?;

            if json_mode {
                write_json(&res, pretty)?;
                return Ok(0);
            }

            println!("Visited Regions ({} of {}):", res.regions.len(), res.total);
            for r in &res.regions {
                println!(
                    "  [L{} rid={:<8}] {} [{}]  days={}  tracks={}  area={:.3}/{:.1} km2  heat={:.3}",
                    r.level,
                    r.rid,
                    region_display_name(r),
                    r.country,
                    r.visit_days,
                    r.track_count,
                    r.explored_area_km2,
                    r.area_km2,
                    r.heat
                );
            }
            Ok(0)
        }
        RegionsSubcmd::Show {
            target,
            level,
            country,
            limit,
            offset,
        } => {
            let rid: i64;
            let mut ambiguous_candidates: Vec<AmbiguousCandidate> = Vec::new();
            let trimmed = target.trim();
            let numeric = !trimmed.is_empty() && trimmed.chars().all(|c| c.is_ascii_digit());
            if numeric {
                rid = trimmed.parse::<i64>().map_err(|e| {
                    CliError::Message(format!("Invalid region rid \"{trimmed}\": {e}"))
                })?;
            } else {
                let mut search_params = url::form_urlencoded::Serializer::new(String::new());
                search_params.append_pair("q", trimmed);
                search_params.append_pair("limit", "10");
                if let Some(level) = level {
                    search_params.append_pair("level", &level.to_string());
                }
                if let Some(country) = country.as_deref().filter(|s| !s.is_empty()) {
                    search_params.append_pair("country", country);
                }
                let search_qs = search_params.finish();
                let candidates = client
                    .get_json::<RegionsListResponse>(&format!("/api/agent/regions?{search_qs}"))?;
                let Some((chosen, ambiguous)) =
                    select_region_candidate(&candidates.regions, target)
                else {
                    return Err(CliError::Message(format!(
                        "No visited region matching \"{target}\""
                    )));
                };
                rid = chosen.rid;
                ambiguous_candidates = ambiguous;
            }

            let mut params = url::form_urlencoded::Serializer::new(String::new());
            if let Some(limit) = limit {
                params.append_pair("limit", &limit.to_string());
            }
            if let Some(offset) = offset {
                params.append_pair("offset", &offset.to_string());
            }
            let qs = params.finish();
            let path = if qs.is_empty() {
                format!("/api/agent/regions/{rid}")
            } else {
                format!("/api/agent/regions/{rid}?{qs}")
            };
            let res = client.get_json::<RegionDetailResponse>(&path)?;

            if json_mode {
                if ambiguous_candidates.is_empty() {
                    write_json(&res, pretty)?;
                } else {
                    write_json(
                        &RegionDetailWithAmbiguity {
                            detail: &res,
                            ambiguous_candidates: Some(&ambiguous_candidates),
                        },
                        pretty,
                    )?;
                }
                return Ok(0);
            }

            let r = &res.region;
            let chain = res
                .ancestors
                .iter()
                .chain(std::iter::once(r))
                .map(region_short_name)
                .collect::<Vec<_>>()
                .join(" > ");
            println!(
                "Region     : {} (L{}, rid={}, {})\nVisit Days : {} ({} .. {})\nTracks     : {}\nExplored   : {:.3} / {:.1} km2 ({:.2}%)\nHeat       : {:.3}",
                chain,
                r.level,
                r.rid,
                r.country,
                r.visit_days,
                r.first_iso.as_deref().unwrap_or("-"),
                r.last_iso.as_deref().unwrap_or("-"),
                r.track_count,
                r.explored_area_km2,
                r.area_km2,
                r.coverage_ratio * 100.0,
                r.heat
            );
            if !ambiguous_candidates.is_empty() {
                println!(
                    "Note: \"{}\" also matched {} other region(s) (disambiguate with --level, --country, or rid):",
                    target,
                    ambiguous_candidates.len()
                );
                for alt in &ambiguous_candidates {
                    println!(
                        "  [L{} rid={}] {} [{}]",
                        alt.level,
                        alt.rid,
                        candidate_display_name(alt),
                        alt.country
                    );
                }
            }
            if !res.children.is_empty() {
                println!("Visited Children ({}):", res.children.len());
                for c in &res.children {
                    println!(
                        "  [L{} rid={}] {} ({}d, {} tracks)",
                        c.level,
                        c.rid,
                        region_short_name(c),
                        c.visit_days,
                        c.track_count
                    );
                }
            }
            if !res.tracks.is_empty() {
                println!("Tracks ({} of {}):", res.tracks.len(), res.tracks_total);
                for t in &res.tracks {
                    let track = &t.track;
                    println!(
                        "  {}  {}  {:.2} km  {}  {}",
                        track.date,
                        track.id,
                        track.distance_km,
                        format_duration_human(track.duration_s),
                        track.title
                    );
                }
            }
            Ok(0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_region(
        rid: i64,
        level: i64,
        country: &str,
        name_zh: &str,
        name_en: &str,
    ) -> AgentRegionItem {
        AgentRegionItem {
            rid,
            level,
            parent_rid: None,
            country: country.to_string(),
            name_zh: name_zh.to_string(),
            name_en: name_en.to_string(),
            direct_child_count: 0,
            leaf_child_count: 0,
            lit_direct_children: 0,
            lit_leaf_children: 0,
            area_km2: 100.0,
            explored_cells: 10,
            explored_area_km2: 1.0,
            visit_days: 2,
            track_count: 3,
            heat: 0.5,
            first_ts: 1_760_000_000,
            last_ts: 1_760_001_000,
            bbox: [116.0, 39.0, 117.0, 40.0],
            coverage_ratio: 0.01,
            first_iso: Some("2025-10-09T00:00:00.000Z".to_string()),
            last_iso: Some("2025-10-09T00:16:40.000Z".to_string()),
        }
    }

    #[test]
    fn region_selection_reports_ambiguous_candidates_in_order() {
        let c1 = make_region(2001, 2, "CN", "朝阳区", "Chaoyang");
        let c2 = make_region(2002, 2, "CN", "朝阳市", "Chaoyang");
        let c3 = make_region(2003, 3, "CN", "朝阳街道", "Chaoyang");

        let (chosen, ambiguous) =
            select_region_candidate(&[c1.clone(), c2.clone(), c3.clone()], "Chaoyang")
                .expect("candidate");
        assert_eq!(chosen.rid, 2001);
        assert_eq!(
            ambiguous.iter().map(|c| c.rid).collect::<Vec<_>>(),
            vec![2002, 2003]
        );
        assert_eq!(ambiguous[0].name_zh, "朝阳市");
        assert_eq!(ambiguous[0].name_en, "Chaoyang");

        // Chinese exact name match selects the matching candidate and excludes it.
        let (chosen, ambiguous) =
            select_region_candidate(&[c1.clone(), c2.clone()], "朝阳市").expect("candidate");
        assert_eq!(chosen.rid, 2002);
        assert_eq!(ambiguous.len(), 1);
        assert_eq!(ambiguous[0].rid, 2001);

        let single = select_region_candidate(std::slice::from_ref(&c1), "anything").unwrap();
        assert_eq!(single.0.rid, 2001);
        assert!(single.1.is_empty());
        assert!(select_region_candidate(&[], "none").is_none());
    }

    #[test]
    fn region_sort_aliases_match_api_sort_keys() {
        assert_eq!(sort_alias("heat"), "heat");
        assert_eq!(sort_alias("days"), "visit_days");
        assert_eq!(sort_alias("visit_days"), "visit_days");
        assert_eq!(sort_alias("area"), "explored_area");
        assert_eq!(sort_alias("explored_area"), "explored_area");
        assert_eq!(sort_alias("recent"), "last_ts");
        assert_eq!(sort_alias("last_ts"), "last_ts");
        assert_eq!(sort_alias("tracks"), "track_count");
        assert_eq!(sort_alias("track_count"), "track_count");
        assert_eq!(sort_alias("custom"), "custom");
    }

    #[test]
    fn region_detail_json_embeds_ambiguous_candidates_and_flat_tracks() {
        let region = make_region(2001, 2, "CN", "朝阳区", "Chaoyang");
        let detail = RegionDetailResponse {
            region: region.clone(),
            ancestors: Vec::new(),
            children: Vec::new(),
            tracks_total: 1,
            tracks_truncated: false,
            tracks: vec![RegionTrackItem {
                track: AgentTrackItem {
                    id: "t-1".to_string(),
                    date: "2025-10-09".to_string(),
                    title: "Walk".to_string(),
                    source_file: "t1.gpz".to_string(),
                    point_count: 3,
                    distance_m: 1000.0,
                    distance_km: 1.0,
                    duration_s: 120.0,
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
                    r2_key: "d1://track_blobs/t-1".to_string(),
                    created_at: 1_760_000_000,
                },
                region_cell_count: 4,
                region_first_ts: 1_760_000_000,
                region_last_ts: 1_760_000_120,
                region_first_iso: Some("2025-10-09T00:00:00.000Z".to_string()),
                region_last_iso: Some("2025-10-09T00:02:00.000Z".to_string()),
            }],
        };
        let ambiguous = vec![AmbiguousCandidate {
            rid: 2002,
            level: 2,
            country: "CN".to_string(),
            name_zh: "朝阳市".to_string(),
            name_en: "Chaoyang".to_string(),
        }];
        let value = serde_json::to_value(RegionDetailWithAmbiguity {
            detail: &detail,
            ambiguous_candidates: Some(&ambiguous),
        })
        .unwrap();
        assert_eq!(value["region"]["rid"], 2001);
        assert_eq!(value["tracksTotal"], 1);
        assert_eq!(value["ambiguous_candidates"][0]["rid"], 2002);
        assert_eq!(value["ambiguous_candidates"][0]["nameZh"], "朝阳市");
        assert_eq!(value["tracks"][0]["id"], "t-1");
        assert_eq!(value["tracks"][0]["regionCellCount"], 4);
        assert_eq!(value["tracks"][0]["title"], "Walk");

        let plain = serde_json::to_value(RegionDetailWithAmbiguity {
            detail: &detail,
            ambiguous_candidates: None,
        })
        .unwrap();
        assert!(plain.get("ambiguous_candidates").is_none());
    }
}
