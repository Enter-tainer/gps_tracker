//! Administrative region hierarchy metadata, heat calculation, incremental upload
//! classification, and full rebuild aggregation.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::coord::{cell_area_km2_at_tile_y, decode_tile_key};
use crate::fog::{count_set_bits, FogPack, RasterizedTrackTile, FOG_CELL_ZOOM, FOG_TILE_ZOOM};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisitedRegion {
    pub rid: u32,
    pub level: u8,
    pub parent_rid: Option<u32>,
    pub country: String,
    pub name_zh: String,
    pub name_en: String,
    pub direct_child_count: u32,
    pub leaf_child_count: u32,
    pub lit_direct_children: u32,
    pub lit_leaf_children: u32,
    pub area_km2: f64,
    pub explored_cells: u32,
    pub explored_area_km2: f64,
    pub visit_days: u32,
    pub track_count: u32,
    pub heat: f64,
    pub first_ts: u32,
    pub last_ts: u32,
    pub bbox: [f64; 4],
}

#[derive(Debug, Clone)]
pub struct RegionMetaRecord {
    pub rid: u32,
    pub level: u8,
    pub parent_rid: Option<u32>,
    pub direct_child_count: u32,
    pub leaf_child_count: u32,
    pub area_km2: f64,
    pub is_leaf: bool,
    pub country: String,
    pub name_zh: String,
    pub name_en: String,
    pub bbox: [f64; 4],
}

#[derive(Debug, Deserialize)]
pub struct CompactRegionsMetaFile {
    pub rows: Vec<CompactRegionRow>,
}

#[derive(Debug, Deserialize)]
pub struct CompactRegionRow(
    pub u32,
    pub u8,
    pub Option<u32>,
    pub u32,
    pub u32,
    pub f64,
    pub u8,
    pub String,
    pub String,
    pub String,
    pub f64,
    pub f64,
    pub f64,
    pub f64,
);

pub fn decode_compact_regions_meta(file: CompactRegionsMetaFile) -> HashMap<u32, RegionMetaRecord> {
    let mut map = HashMap::with_capacity(file.rows.len());
    for row in file.rows {
        map.insert(
            row.0,
            RegionMetaRecord {
                rid: row.0,
                level: row.1,
                parent_rid: row.2,
                direct_child_count: row.3,
                leaf_child_count: row.4,
                area_km2: row.5,
                is_leaf: row.6 == 1,
                country: row.7,
                name_zh: row.8,
                name_en: row.9,
                bbox: [row.10, row.11, row.12, row.13],
            },
        );
    }
    map
}

pub fn compute_leaf_region_heat(explored_area_km2: f64, area_km2: f64, visit_days: u32) -> f64 {
    let area_ratio = explored_area_km2 / area_km2.max(0.5);
    let area_score = ((area_ratio * 100.0).ln_1p() / 8.0f64.ln_1p()).min(1.0);
    let day_score = ((visit_days as f64).ln_1p() / 15.0f64.ln_1p()).min(1.0);
    let raw = 0.22 + 0.78 * (0.75 * area_score + 0.25 * day_score);
    (raw.clamp(0.2, 1.0) * 1000.0).round() / 1000.0
}

pub fn compute_parent_region_heat(
    lit_direct_children: u32,
    direct_child_count: u32,
    lit_leaf_children: u32,
    leaf_child_count: u32,
    explored_area_km2: f64,
    area_km2: f64,
) -> f64 {
    let direct_ratio = ((lit_direct_children as f64) / (direct_child_count.max(1) as f64)).min(1.0);
    let leaf_ratio = ((lit_leaf_children as f64) / (leaf_child_count.max(1) as f64)).min(1.0);
    let coverage = 0.7 * direct_ratio + 0.3 * leaf_ratio;
    let area_damp = if direct_child_count <= 2 {
        let ratio = (explored_area_km2 / area_km2.max(0.5)) * 100.0;
        (0.4 + 0.6 * (ratio.ln_1p() / 5.0f64.ln_1p()).min(1.0)).min(1.0)
    } else {
        1.0
    };
    let raw = 0.2 + 0.8 * (coverage * area_damp).powf(0.58);
    (raw.clamp(0.2, 1.0) * 1000.0).round() / 1000.0
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IncrementalRegionResult {
    pub track_regions: Vec<(u32, u32, u32, u32)>,
    pub visited_regions: Vec<VisitedRegion>,
}

/// Incremental region classification for a newly uploaded track (exact parity with TS `classifyUploadedTrackRegions`).
pub fn classify_uploaded_track_regions(
    track_start_time: u32,
    track_end_time: u32,
    track_tiles: &BTreeMap<u32, RasterizedTrackTile>,
    tile_key_to_rid: &HashMap<u32, u32>,
    meta_map: &HashMap<u32, RegionMetaRecord>,
    existing_visited: &[VisitedRegion],
) -> IncrementalRegionResult {
    struct Agg {
        cell_count: u32,
        first_ts: u32,
        last_ts: u32,
    }
    struct LeafDelta {
        cells: u32,
        area_km2: f64,
        first_ts: u32,
        last_ts: u32,
    }

    let mut track_agg: HashMap<u32, Agg> = HashMap::new();
    let mut track_leaf_stats: HashMap<u32, LeafDelta> = HashMap::new();

    for (&tile_key, t_tile) in track_tiles {
        let Some(&rid) = tile_key_to_rid.get(&tile_key) else {
            continue;
        };
        let (_, ty) = decode_tile_key(tile_key);
        let tile_cells = count_set_bits(&t_tile.bitmask);
        let tile_area_km2 =
            (tile_cells as f64) * cell_area_km2_at_tile_y(ty, FOG_CELL_ZOOM, FOG_TILE_ZOOM);

        let leaf_entry = track_leaf_stats.entry(rid).or_insert(LeafDelta {
            cells: 0,
            area_km2: 0.0,
            first_ts: u32::MAX,
            last_ts: 0,
        });
        leaf_entry.cells += tile_cells;
        leaf_entry.area_km2 += tile_area_km2;
        if t_tile.first_ts > 0 && t_tile.first_ts < leaf_entry.first_ts {
            leaf_entry.first_ts = t_tile.first_ts;
        }
        if t_tile.last_ts > leaf_entry.last_ts {
            leaf_entry.last_ts = t_tile.last_ts;
        }

        let mut curr = Some(rid);
        let mut seen = HashSet::new();
        while let Some(c_rid) = curr {
            if !seen.insert(c_rid) {
                break;
            }
            let agg = track_agg.entry(c_rid).or_insert(Agg {
                cell_count: 0,
                first_ts: u32::MAX,
                last_ts: 0,
            });
            agg.cell_count += t_tile.point_count.max(1);
            if t_tile.first_ts > 0 && t_tile.first_ts < agg.first_ts {
                agg.first_ts = t_tile.first_ts;
            }
            if t_tile.last_ts > agg.last_ts {
                agg.last_ts = t_tile.last_ts;
            }
            curr = meta_map.get(&c_rid).and_then(|m| m.parent_rid);
        }
    }

    let mut track_regions: Vec<(u32, u32, u32, u32)> = track_agg
        .into_iter()
        .map(|(rid, s)| {
            (
                rid,
                s.cell_count,
                if s.first_ts == u32::MAX {
                    track_start_time
                } else {
                    s.first_ts
                },
                if s.last_ts == 0 {
                    track_end_time
                } else {
                    s.last_ts
                },
            )
        })
        .collect();
    track_regions.sort_by_key(|t| t.0);

    let mut leaf_state_map: HashMap<u32, VisitedRegion> = HashMap::new();
    for r in existing_visited {
        if let Some(meta) = meta_map.get(&r.rid) {
            if meta.is_leaf || meta.direct_child_count == 0 {
                leaf_state_map.insert(r.rid, r.clone());
            }
        }
    }

    for (rid, delta) in track_leaf_stats {
        let Some(meta) = meta_map.get(&rid) else {
            continue;
        };
        let first_ts = if delta.first_ts == u32::MAX {
            track_start_time
        } else {
            delta.first_ts
        };
        let last_ts = if delta.last_ts == 0 {
            track_end_time
        } else {
            delta.last_ts
        };

        if let Some(prev) = leaf_state_map.get_mut(&rid) {
            let explored_area_km2 =
                ((prev.explored_area_km2 + delta.area_km2) * 1000.0).round() / 1000.0;
            let visit_days = prev.visit_days + u32::from(last_ts > prev.last_ts);
            prev.explored_cells += delta.cells;
            prev.explored_area_km2 = explored_area_km2;
            prev.visit_days = visit_days;
            prev.track_count += 1;
            prev.first_ts = if prev.first_ts > 0 {
                prev.first_ts.min(first_ts)
            } else {
                first_ts
            };
            prev.last_ts = prev.last_ts.max(last_ts);
            prev.heat = compute_leaf_region_heat(explored_area_km2, meta.area_km2, visit_days);
        } else {
            let explored_area_km2 = (delta.area_km2 * 1000.0).round() / 1000.0;
            leaf_state_map.insert(
                rid,
                VisitedRegion {
                    rid,
                    level: meta.level,
                    parent_rid: meta.parent_rid,
                    country: meta.country.clone(),
                    name_zh: meta.name_zh.clone(),
                    name_en: meta.name_en.clone(),
                    direct_child_count: meta.direct_child_count,
                    leaf_child_count: meta.leaf_child_count,
                    lit_direct_children: 0,
                    lit_leaf_children: 0,
                    area_km2: meta.area_km2,
                    explored_cells: delta.cells,
                    explored_area_km2,
                    visit_days: 1,
                    track_count: 1,
                    heat: compute_leaf_region_heat(explored_area_km2, meta.area_km2, 1),
                    first_ts,
                    last_ts,
                    bbox: meta.bbox,
                },
            );
        }
    }

    struct RollupAcc<'a> {
        meta: &'a RegionMetaRecord,
        lit_direct: BTreeSet<u32>,
        lit_leaves: BTreeSet<u32>,
        explored_cells: u32,
        explored_area_km2: f64,
        visit_days: u32,
        track_count: u32,
        first_ts: u32,
        last_ts: u32,
    }

    let mut acc_map: HashMap<u32, RollupAcc<'_>> = HashMap::new();
    for leaf in leaf_state_map.values() {
        let Some(leaf_meta) = meta_map.get(&leaf.rid) else {
            continue;
        };
        let mut curr = Some(leaf_meta);
        let mut prev_rid: Option<u32> = None;
        let mut seen = HashSet::new();

        while let Some(c_meta) = curr {
            if !seen.insert(c_meta.rid) {
                break;
            }
            let acc = acc_map.entry(c_meta.rid).or_insert_with(|| RollupAcc {
                meta: c_meta,
                lit_direct: BTreeSet::new(),
                lit_leaves: BTreeSet::new(),
                explored_cells: 0,
                explored_area_km2: 0.0,
                visit_days: 0,
                track_count: 0,
                first_ts: u32::MAX,
                last_ts: 0,
            });
            acc.explored_cells += leaf.explored_cells;
            acc.explored_area_km2 += leaf.explored_area_km2;
            acc.visit_days = acc.visit_days.max(leaf.visit_days);
            acc.track_count += leaf.track_count;
            if leaf.first_ts > 0 && leaf.first_ts < acc.first_ts {
                acc.first_ts = leaf.first_ts;
            }
            if leaf.last_ts > acc.last_ts {
                acc.last_ts = leaf.last_ts;
            }
            if let Some(pr) = prev_rid {
                acc.lit_direct.insert(pr);
                acc.lit_leaves.insert(leaf.rid);
            }
            prev_rid = Some(c_meta.rid);
            curr = c_meta.parent_rid.and_then(|p| meta_map.get(&p));
        }
    }

    let mut visited_regions = Vec::with_capacity(acc_map.len());
    for acc in acc_map.into_values() {
        let meta = acc.meta;
        if let Some(existing_leaf) = leaf_state_map.get(&meta.rid) {
            if meta.is_leaf || meta.direct_child_count == 0 {
                visited_regions.push(existing_leaf.clone());
                continue;
            }
        }
        let explored_area_km2 = (acc.explored_area_km2 * 1000.0).round() / 1000.0;
        let lit_direct = acc.lit_direct.len() as u32;
        let lit_leaves = acc.lit_leaves.len() as u32;
        visited_regions.push(VisitedRegion {
            rid: meta.rid,
            level: meta.level,
            parent_rid: meta.parent_rid,
            country: meta.country.clone(),
            name_zh: meta.name_zh.clone(),
            name_en: meta.name_en.clone(),
            direct_child_count: meta.direct_child_count,
            leaf_child_count: meta.leaf_child_count,
            lit_direct_children: lit_direct,
            lit_leaf_children: lit_leaves,
            area_km2: meta.area_km2,
            explored_cells: acc.explored_cells,
            explored_area_km2,
            visit_days: acc.visit_days,
            track_count: acc.track_count,
            heat: compute_parent_region_heat(
                lit_direct,
                meta.direct_child_count,
                lit_leaves,
                meta.leaf_child_count,
                explored_area_km2,
                meta.area_km2,
            ),
            first_ts: if acc.first_ts == u32::MAX {
                0
            } else {
                acc.first_ts
            },
            last_ts: acc.last_ts,
            bbox: meta.bbox,
        });
    }

    visited_regions.sort_by(|a, b| {
        a.level
            .cmp(&b.level)
            .then_with(|| b.heat.total_cmp(&a.heat))
            .then_with(|| b.explored_area_km2.total_cmp(&a.explored_area_km2))
    });

    IncrementalRegionResult {
        track_regions,
        visited_regions,
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RebuildTrackTileItem {
    pub tile_key: u32,
    pub point_count: u32,
    pub first_ts: u32,
    pub last_ts: u32,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RebuildTrackInput {
    pub track_id: String,
    pub date: String,
    pub tiles: Vec<RebuildTrackTileItem>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RebuiltRegionsResult {
    pub visited_regions: Vec<VisitedRegion>,
    pub track_regions: Vec<(u32, String, u32, u32, u32)>,
}

pub fn rebuild_visited_regions(
    fog_pack: &FogPack,
    tracks: &[RebuildTrackInput],
    tile_key_to_rid: &HashMap<u32, u32>,
    meta_map: &HashMap<u32, RegionMetaRecord>,
) -> RebuiltRegionsResult {
    struct LeafHit {
        rid: u32,
        explored_cells: u32,
        explored_area_km2: f64,
        dates: HashSet<String>,
        track_ids: HashSet<String>,
        first_ts: u32,
        last_ts: u32,
    }
    struct TrackRegAgg {
        rid: u32,
        track_id: String,
        cell_count: u32,
        first_ts: u32,
        last_ts: u32,
    }

    let mut leaf_hits: HashMap<u32, LeafHit> = HashMap::new();
    let mut track_reg_agg: HashMap<(u32, String), TrackRegAgg> = HashMap::new();

    for tile in fog_pack.tiles.values() {
        let Some(&rid) = tile_key_to_rid.get(&tile.tile_key) else {
            continue;
        };
        let (_, ty) = decode_tile_key(tile.tile_key);
        let tile_area_km2 =
            (tile.cell_count as f64) * cell_area_km2_at_tile_y(ty, FOG_CELL_ZOOM, FOG_TILE_ZOOM);
        let hit = leaf_hits.entry(rid).or_insert_with(|| LeafHit {
            rid,
            explored_cells: 0,
            explored_area_km2: 0.0,
            dates: HashSet::new(),
            track_ids: HashSet::new(),
            first_ts: u32::MAX,
            last_ts: 0,
        });
        hit.explored_cells += tile.cell_count as u32;
        hit.explored_area_km2 += tile_area_km2;
    }

    for item in tracks {
        for t in &item.tiles {
            let Some(&rid) = tile_key_to_rid.get(&t.tile_key) else {
                continue;
            };
            if let Some(hit) = leaf_hits.get_mut(&rid) {
                hit.track_ids.insert(item.track_id.clone());
                if !item.date.is_empty() {
                    hit.dates.insert(item.date.clone());
                }
                if t.first_ts > 0 && t.first_ts < hit.first_ts {
                    hit.first_ts = t.first_ts;
                }
                if t.last_ts > hit.last_ts {
                    hit.last_ts = t.last_ts;
                }
            }

            let mut curr = Some(rid);
            let mut seen = HashSet::new();
            while let Some(c_rid) = curr {
                if !seen.insert(c_rid) {
                    break;
                }
                let agg = track_reg_agg
                    .entry((c_rid, item.track_id.clone()))
                    .or_insert_with(|| TrackRegAgg {
                        rid: c_rid,
                        track_id: item.track_id.clone(),
                        cell_count: 0,
                        first_ts: u32::MAX,
                        last_ts: 0,
                    });
                agg.cell_count += t.point_count.max(1);
                if t.first_ts > 0 && t.first_ts < agg.first_ts {
                    agg.first_ts = t.first_ts;
                }
                if t.last_ts > agg.last_ts {
                    agg.last_ts = t.last_ts;
                }
                curr = meta_map.get(&c_rid).and_then(|m| m.parent_rid);
            }
        }
    }

    // Hierarchical rollup matching `computeHierarchicalVisitedRegions`
    struct Acc<'a> {
        meta: &'a RegionMetaRecord,
        lit_direct: BTreeSet<u32>,
        lit_leaves: BTreeSet<u32>,
        dates: HashSet<String>,
        track_ids: HashSet<String>,
        explored_cells: u32,
        explored_area_km2: f64,
        first_ts: u32,
        last_ts: u32,
    }

    let mut acc_map: HashMap<u32, Acc<'_>> = HashMap::new();
    for hit in leaf_hits.values() {
        let Some(leaf_meta) = meta_map.get(&hit.rid) else {
            continue;
        };
        let mut curr = Some(leaf_meta);
        let mut prev_rid: Option<u32> = None;
        let mut seen = HashSet::new();

        while let Some(c_meta) = curr {
            if !seen.insert(c_meta.rid) {
                break;
            }
            let acc = acc_map.entry(c_meta.rid).or_insert_with(|| Acc {
                meta: c_meta,
                lit_direct: BTreeSet::new(),
                lit_leaves: BTreeSet::new(),
                dates: HashSet::new(),
                track_ids: HashSet::new(),
                explored_cells: 0,
                explored_area_km2: 0.0,
                first_ts: u32::MAX,
                last_ts: 0,
            });
            acc.explored_cells += hit.explored_cells;
            acc.explored_area_km2 += hit.explored_area_km2;
            for d in &hit.dates {
                acc.dates.insert(d.clone());
            }
            for tid in &hit.track_ids {
                acc.track_ids.insert(tid.clone());
            }
            if hit.first_ts > 0 && hit.first_ts < acc.first_ts {
                acc.first_ts = hit.first_ts;
            }
            if hit.last_ts > acc.last_ts {
                acc.last_ts = hit.last_ts;
            }
            if let Some(pr) = prev_rid {
                acc.lit_direct.insert(pr);
                acc.lit_leaves.insert(leaf_meta.rid);
            }
            prev_rid = Some(c_meta.rid);
            curr = c_meta.parent_rid.and_then(|p| meta_map.get(&p));
        }
    }

    let mut visited_regions = Vec::with_capacity(acc_map.len());
    for acc in acc_map.into_values() {
        let meta = acc.meta;
        let visit_days = acc.dates.len() as u32;
        let track_count = acc.track_ids.len() as u32;
        let explored_area_km2 = (acc.explored_area_km2 * 1000.0).round() / 1000.0;
        let lit_direct = acc.lit_direct.len() as u32;
        let lit_leaves = acc.lit_leaves.len() as u32;
        let heat = if meta.is_leaf || meta.direct_child_count == 0 {
            compute_leaf_region_heat(explored_area_km2, meta.area_km2, visit_days)
        } else {
            compute_parent_region_heat(
                lit_direct,
                meta.direct_child_count,
                lit_leaves,
                meta.leaf_child_count,
                explored_area_km2,
                meta.area_km2,
            )
        };
        visited_regions.push(VisitedRegion {
            rid: meta.rid,
            level: meta.level,
            parent_rid: meta.parent_rid,
            country: meta.country.clone(),
            name_zh: meta.name_zh.clone(),
            name_en: meta.name_en.clone(),
            direct_child_count: meta.direct_child_count,
            leaf_child_count: meta.leaf_child_count,
            lit_direct_children: lit_direct,
            lit_leaf_children: lit_leaves,
            area_km2: meta.area_km2,
            explored_cells: acc.explored_cells,
            explored_area_km2,
            visit_days,
            track_count,
            heat,
            first_ts: if acc.first_ts == u32::MAX {
                0
            } else {
                acc.first_ts
            },
            last_ts: acc.last_ts,
            bbox: meta.bbox,
        });
    }

    visited_regions.sort_by(|a, b| {
        a.level
            .cmp(&b.level)
            .then_with(|| b.heat.total_cmp(&a.heat))
            .then_with(|| b.explored_area_km2.total_cmp(&a.explored_area_km2))
    });

    let track_regions = track_reg_agg
        .into_values()
        .map(|r| {
            (
                r.rid,
                r.track_id,
                r.cell_count,
                if r.first_ts == u32::MAX {
                    0
                } else {
                    r.first_ts
                },
                r.last_ts,
            )
        })
        .collect();

    RebuiltRegionsResult {
        visited_regions,
        track_regions,
    }
}
