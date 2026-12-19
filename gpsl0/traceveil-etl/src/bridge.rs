//! Shared marshaling helpers for both `gpsl0-wasm` and `gpsl0-ffi`.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::fog::{
    decode_fog_pack, decode_track_tiles_bin, encode_fog_pack, encode_track_tiles_bin,
    merge_track_tiles_into_fog_pack, rasterize_track_to_fog_tiles, FogPack,
};
use crate::mvt::classify_mvt_tile;
use crate::region::{
    classify_uploaded_track_regions, decode_compact_regions_meta, rebuild_visited_regions,
    CompactRegionsMetaFile, RebuildTrackInput, VisitedRegion,
};
use crate::track::{compute_track_summary, GpsPoint};

pub fn points_from_soa(t: &[i32], lat: &[i32], lon: &[i32], alt: &[i32]) -> Vec<GpsPoint> {
    let n = t.len().min(lat.len()).min(lon.len()).min(alt.len());
    let mut pts = Vec::with_capacity(n);
    for i in 0..n {
        pts.push(GpsPoint {
            timestamp: t[i] as u32,
            lat_1e7: lat[i],
            lon_1e7: lon[i],
            alt_1e1: alt[i],
        });
    }
    pts
}

pub fn compute_summary_json(
    t: &[i32],
    lat: &[i32],
    lon: &[i32],
    alt: &[i32],
) -> Result<Vec<u8>, String> {
    let pts = points_from_soa(t, lat, lon, alt);
    let summary = compute_track_summary(&pts);
    serde_json::to_vec(&summary).map_err(|e| e.to_string())
}

pub fn rasterize_track_fog_bin(t: &[i32], lat: &[i32], lon: &[i32], alt: &[i32]) -> Vec<u8> {
    let pts = points_from_soa(t, lat, lon, alt);
    let tiles = rasterize_track_to_fog_tiles(&pts);
    encode_track_tiles_bin(&tiles)
}

pub fn merge_fog_pack_bin(
    base_fog: &[u8],
    track_tiles_bin: &[u8],
    inc_visit: bool,
) -> Result<Vec<u8>, String> {
    let mut pack = if base_fog.is_empty() {
        FogPack::empty()
    } else {
        decode_fog_pack(base_fog)?
    };
    let track_tiles = decode_track_tiles_bin(track_tiles_bin)?;
    merge_track_tiles_into_fog_pack(&mut pack, &track_tiles, inc_visit);
    Ok(encode_fog_pack(&mut pack))
}

pub fn classify_mvt_tile_bin(mvt_bytes: &[u8], z15_keys: &[u32]) -> Vec<u8> {
    let pairs = classify_mvt_tile(mvt_bytes, z15_keys);
    let mut out = Vec::with_capacity(4 + pairs.len() * 8);
    out.extend_from_slice(&(pairs.len() as u32).to_le_bytes());
    for (k, rid) in pairs {
        out.extend_from_slice(&k.to_le_bytes());
        out.extend_from_slice(&rid.to_le_bytes());
    }
    out
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClassifyTrackRegionsReq {
    track_start_time: u32,
    track_end_time: u32,
    tile_key_to_rid: Vec<(u32, u32)>,
    meta_file: CompactRegionsMetaFile,
    existing_visited: Vec<VisitedRegion>,
}

pub fn classify_track_regions_json(
    req_json: &[u8],
    track_tiles_bin: &[u8],
) -> Result<Vec<u8>, String> {
    let req: ClassifyTrackRegionsReq =
        serde_json::from_slice(req_json).map_err(|e| format!("Invalid req JSON: {e}"))?;
    let track_tiles = decode_track_tiles_bin(track_tiles_bin)?;
    let tile_key_to_rid: HashMap<u32, u32> = req.tile_key_to_rid.into_iter().collect();
    let meta_map = decode_compact_regions_meta(req.meta_file);
    let res = classify_uploaded_track_regions(
        req.track_start_time,
        req.track_end_time,
        &track_tiles,
        &tile_key_to_rid,
        &meta_map,
        &req.existing_visited,
    );
    serde_json::to_vec(&res).map_err(|e| e.to_string())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RebuildVisitedRegionsReq {
    tracks: Vec<RebuildTrackInput>,
    tile_key_to_rid: Vec<(u32, u32)>,
    meta_file: CompactRegionsMetaFile,
}

pub fn rebuild_visited_regions_json(req_json: &[u8], fog_bytes: &[u8]) -> Result<Vec<u8>, String> {
    let req: RebuildVisitedRegionsReq =
        serde_json::from_slice(req_json).map_err(|e| format!("Invalid rebuild req JSON: {e}"))?;
    let fog_pack = decode_fog_pack(fog_bytes)?;
    let tile_key_to_rid: HashMap<u32, u32> = req.tile_key_to_rid.into_iter().collect();
    let meta_map = decode_compact_regions_meta(req.meta_file);
    let res = rebuild_visited_regions(&fog_pack, &req.tracks, &tile_key_to_rid, &meta_map);
    serde_json::to_vec(&res).map_err(|e| e.to_string())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FogStatsJson {
    pub version: u32,
    pub tile_count: u32,
    pub total_cells: u32,
    pub explored_area_km2: f64,
}

pub fn fog_stats_json(pack: &FogPack) -> Result<Vec<u8>, String> {
    let stats = FogStatsJson {
        version: pack.version,
        tile_count: pack.tile_count,
        total_cells: pack.total_cells,
        explored_area_km2: pack.explored_area_km2,
    };
    serde_json::to_vec(&stats).map_err(|e| e.to_string())
}
