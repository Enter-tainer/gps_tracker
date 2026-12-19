//! Z15/Z21 fog-of-war rasterization, FGP1 binary pack codec, and 256x256 RGBA tile renderer.

use std::collections::BTreeMap;

use crate::coord::{
    cell_area_km2_at_tile_y, decode_tile_key, encode_tile_key, gcj02_to_wgs84, haversine_meters,
    lat_lon_to_tile_fractional, tile_xy_to_lat_lon, wgs84_to_gcj02,
};
use crate::track::GpsPoint;

pub const FOG_TILE_ZOOM: u32 = 15;
pub const FOG_SUBGRID_BITS: u32 = 6;
pub const FOG_SUBGRID_SIZE: u32 = 1 << FOG_SUBGRID_BITS; // 64
pub const FOG_CELL_ZOOM: u32 = FOG_TILE_ZOOM + FOG_SUBGRID_BITS; // 21
pub const FOG_BITMASK_BYTES: usize = ((FOG_SUBGRID_SIZE * FOG_SUBGRID_SIZE) / 8) as usize; // 512
pub const FOG_MAX_SEGMENT_METERS: f64 = 500.0;
const FGP1_MAGIC: [u8; 4] = [0x46, 0x47, 0x50, 0x31]; // "FGP1"

#[derive(Debug, Clone)]
pub struct RasterizedTrackTile {
    pub tx: u32,
    pub ty: u32,
    pub tile_key: u32,
    pub bitmask: [u8; FOG_BITMASK_BYTES],
    pub point_count: u32,
    pub first_ts: u32,
    pub last_ts: u32,
}

#[derive(Debug, Clone)]
pub struct FogTileEntry {
    pub tx: u32,
    pub ty: u32,
    pub tile_key: u32,
    pub visit_count: u16,
    pub cell_count: u16,
    pub bitmask: [u8; FOG_BITMASK_BYTES],
}

#[derive(Debug, Clone)]
pub struct FogPack {
    pub version: u32,
    pub tile_count: u32,
    pub total_cells: u32,
    pub explored_area_km2: f64,
    pub tiles: BTreeMap<u32, FogTileEntry>,
}

impl FogPack {
    pub fn empty() -> Self {
        Self {
            version: 1,
            tile_count: 0,
            total_cells: 0,
            explored_area_km2: 0.0,
            tiles: BTreeMap::new(),
        }
    }

    pub fn recompute_stats(&mut self) {
        let mut total_cells: u32 = 0;
        let mut area_km2: f64 = 0.0;
        for tile in self.tiles.values_mut() {
            let c = count_set_bits(&tile.bitmask) as u16;
            tile.cell_count = c;
            total_cells = total_cells.wrapping_add(c as u32);
            area_km2 += (c as f64) * cell_area_km2_at_tile_y(tile.ty, FOG_CELL_ZOOM, FOG_TILE_ZOOM);
        }
        self.tile_count = self.tiles.len() as u32;
        self.total_cells = total_cells;
        self.explored_area_km2 = (area_km2 * 1000.0).round() / 1000.0;
    }
}

#[inline]
pub fn count_set_bits(bitmask: &[u8]) -> u32 {
    bitmask.iter().map(|&b| b.count_ones()).sum()
}

fn set_global_cell(
    tiles: &mut BTreeMap<u32, RasterizedTrackTile>,
    gx: i32,
    gy: i32,
    ts: u32,
    count_hit: bool,
) {
    let max_cell = (1i32 << FOG_CELL_ZOOM) - 1;
    if gx < 0 || gx > max_cell || gy < 0 || gy > max_cell {
        return;
    }
    let gx = gx as u32;
    let gy = gy as u32;
    let tx = gx >> FOG_SUBGRID_BITS;
    let ty = gy >> FOG_SUBGRID_BITS;
    let lx = gx & (FOG_SUBGRID_SIZE - 1);
    let ly = gy & (FOG_SUBGRID_SIZE - 1);
    let key = encode_tile_key(tx, ty);

    let entry = tiles.entry(key).or_insert_with(|| RasterizedTrackTile {
        tx,
        ty,
        tile_key: key,
        bitmask: [0u8; FOG_BITMASK_BYTES],
        point_count: 0,
        first_ts: ts,
        last_ts: ts,
    });

    let bit_idx = (ly * FOG_SUBGRID_SIZE + lx) as usize;
    entry.bitmask[bit_idx >> 3] |= 1u8 << (bit_idx & 7);
    if count_hit {
        entry.point_count += 1;
        if ts < entry.first_ts {
            entry.first_ts = ts;
        }
        if ts > entry.last_ts {
            entry.last_ts = ts;
        }
    }
}

pub fn rasterize_track_to_fog_tiles(points: &[GpsPoint]) -> BTreeMap<u32, RasterizedTrackTile> {
    let mut tiles = BTreeMap::new();
    if points.is_empty() {
        return tiles;
    }

    let n_cells = (1i32 << FOG_CELL_ZOOM) - 1;
    let mut prev_lat = 0.0f64;
    let mut prev_lon = 0.0f64;
    let mut prev_gx: i32 = -1;
    let mut prev_gy: i32 = -1;

    for pt in points {
        let lat = pt.lat_1e7 as f64 / 1e7;
        let lon = pt.lon_1e7 as f64 / 1e7;
        let ts = pt.timestamp;

        if !(-85.0511..=85.0511).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
            prev_gx = -1;
            continue;
        }

        let (fx, fy) = lat_lon_to_tile_fractional(lat, lon, FOG_CELL_ZOOM);
        let gx = (fx.floor() as i32).clamp(0, n_cells);
        let gy = (fy.floor() as i32).clamp(0, n_cells);

        set_global_cell(&mut tiles, gx, gy, ts, true);

        if prev_gx >= 0 {
            let dist_m = haversine_meters(prev_lat, prev_lon, lat, lon);
            if dist_m <= FOG_MAX_SEGMENT_METERS && (gx != prev_gx || gy != prev_gy) {
                let mut x = prev_gx;
                let mut y = prev_gy;
                let dx = (gx - prev_gx).abs();
                let dy = (gy - prev_gy).abs();
                let sx = if prev_gx < gx { 1 } else { -1 };
                let sy = if prev_gy < gy { 1 } else { -1 };
                let mut err = dx - dy;

                let mut safety = 0u32;
                while (x != gx || y != gy) && safety < 256 {
                    safety += 1;
                    let e2 = 2 * err;
                    let prev_x = x;
                    let mut stepped_x = false;
                    if e2 > -dy {
                        err -= dy;
                        x += sx;
                        stepped_x = true;
                    }
                    if e2 < dx {
                        if stepped_x {
                            set_global_cell(&mut tiles, prev_x, y + sy, ts, false);
                        }
                        err += dx;
                        y += sy;
                    }
                    set_global_cell(&mut tiles, x, y, ts, false);
                }
            }
        }

        prev_lat = lat;
        prev_lon = lon;
        prev_gx = gx;
        prev_gy = gy;
    }

    tiles
}

pub fn merge_track_tiles_into_fog_pack(
    pack: &mut FogPack,
    track_tiles: &BTreeMap<u32, RasterizedTrackTile>,
    increment_visit_count: bool,
) {
    for (&key, src) in track_tiles {
        let entry = pack.tiles.entry(key).or_insert_with(|| FogTileEntry {
            tx: src.tx,
            ty: src.ty,
            tile_key: key,
            visit_count: 0,
            cell_count: 0,
            bitmask: [0u8; FOG_BITMASK_BYTES],
        });
        if increment_visit_count {
            entry.visit_count = entry.visit_count.saturating_add(1);
        }
        for i in 0..FOG_BITMASK_BYTES {
            entry.bitmask[i] |= src.bitmask[i];
        }
    }
    pack.recompute_stats();
}

pub fn encode_fog_pack(pack: &mut FogPack) -> Vec<u8> {
    pack.recompute_stats();
    let tile_count = pack.tiles.len();
    let header_bytes = 16usize;
    let dir_bytes = tile_count * 8;
    let data_bytes = tile_count * FOG_BITMASK_BYTES;
    let mut out = vec![0u8; header_bytes + dir_bytes + data_bytes];

    out[0..4].copy_from_slice(&FGP1_MAGIC);
    out[4..8].copy_from_slice(&1u32.to_le_bytes());
    out[8..12].copy_from_slice(&(tile_count as u32).to_le_bytes());
    out[12..16].copy_from_slice(&pack.total_cells.to_le_bytes());

    let mut dir_off = header_bytes;
    let mut mask_off = header_bytes + dir_bytes;
    for entry in pack.tiles.values() {
        out[dir_off..dir_off + 2].copy_from_slice(&(entry.tx as u16).to_le_bytes());
        out[dir_off + 2..dir_off + 4].copy_from_slice(&(entry.ty as u16).to_le_bytes());
        out[dir_off + 4..dir_off + 6].copy_from_slice(&entry.visit_count.to_le_bytes());
        out[dir_off + 6..dir_off + 8].copy_from_slice(&entry.cell_count.to_le_bytes());
        dir_off += 8;

        out[mask_off..mask_off + FOG_BITMASK_BYTES].copy_from_slice(&entry.bitmask);
        mask_off += FOG_BITMASK_BYTES;
    }

    out
}

pub fn decode_fog_pack(bytes: &[u8]) -> Result<FogPack, String> {
    if bytes.len() < 16 {
        return Ok(FogPack::empty());
    }
    if bytes[0..4] != FGP1_MAGIC {
        return Err("Invalid FGP1 fog pack header".into());
    }
    let version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let tile_count = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
    let total_cells = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);

    let expected = 16usize
        .checked_add(
            tile_count
                .checked_mul(8 + FOG_BITMASK_BYTES)
                .ok_or("Fog pack overflow")?,
        )
        .ok_or("Fog pack overflow")?;
    if bytes.len() < expected {
        return Err(format!(
            "Truncated fog pack: expected {} bytes, got {}",
            expected,
            bytes.len()
        ));
    }

    let mut tiles = BTreeMap::new();
    let mut dir_off = 16usize;
    let mut mask_off = 16 + tile_count * 8;
    let mut area_km2 = 0.0f64;

    for _ in 0..tile_count {
        let tx = u16::from_le_bytes([bytes[dir_off], bytes[dir_off + 1]]) as u32;
        let ty = u16::from_le_bytes([bytes[dir_off + 2], bytes[dir_off + 3]]) as u32;
        let visit_count = u16::from_le_bytes([bytes[dir_off + 4], bytes[dir_off + 5]]);
        let cell_count = u16::from_le_bytes([bytes[dir_off + 6], bytes[dir_off + 7]]);
        dir_off += 8;

        let mut bitmask = [0u8; FOG_BITMASK_BYTES];
        bitmask.copy_from_slice(&bytes[mask_off..mask_off + FOG_BITMASK_BYTES]);
        mask_off += FOG_BITMASK_BYTES;

        area_km2 += (cell_count as f64) * cell_area_km2_at_tile_y(ty, FOG_CELL_ZOOM, FOG_TILE_ZOOM);
        let tile_key = encode_tile_key(tx, ty);
        tiles.insert(
            tile_key,
            FogTileEntry {
                tx,
                ty,
                tile_key,
                visit_count,
                cell_count,
                bitmask,
            },
        );
    }

    Ok(FogPack {
        version,
        tile_count: tile_count as u32,
        total_cells,
        explored_area_km2: (area_km2 * 1000.0).round() / 1000.0,
        tiles,
    })
}

/// Binary encoding of `BTreeMap<u32, RasterizedTrackTile>` for fast zero-JSON FFI/WASM marshaling:
/// `[count: u32]` + `count` records of `[tile_key: u32][point_count: u32][first_ts: u32][last_ts: u32][bitmask: 512B]` (528 B/tile).
pub const TRACK_TILE_BIN_STRIDE: usize = 16 + FOG_BITMASK_BYTES;

pub fn encode_track_tiles_bin(tiles: &BTreeMap<u32, RasterizedTrackTile>) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + tiles.len() * TRACK_TILE_BIN_STRIDE);
    out.extend_from_slice(&(tiles.len() as u32).to_le_bytes());
    for t in tiles.values() {
        out.extend_from_slice(&t.tile_key.to_le_bytes());
        out.extend_from_slice(&t.point_count.to_le_bytes());
        out.extend_from_slice(&t.first_ts.to_le_bytes());
        out.extend_from_slice(&t.last_ts.to_le_bytes());
        out.extend_from_slice(&t.bitmask);
    }
    out
}

pub fn decode_track_tiles_bin(bytes: &[u8]) -> Result<BTreeMap<u32, RasterizedTrackTile>, String> {
    if bytes.len() < 4 {
        return Err("Truncated track_tiles binary".into());
    }
    let count = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    let expected = 4 + count * TRACK_TILE_BIN_STRIDE;
    if bytes.len() < expected {
        return Err("Truncated track_tiles payload".into());
    }
    let mut map = BTreeMap::new();
    let mut off = 4usize;
    for _ in 0..count {
        let tile_key =
            u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]]);
        let point_count = u32::from_le_bytes([
            bytes[off + 4],
            bytes[off + 5],
            bytes[off + 6],
            bytes[off + 7],
        ]);
        let first_ts = u32::from_le_bytes([
            bytes[off + 8],
            bytes[off + 9],
            bytes[off + 10],
            bytes[off + 11],
        ]);
        let last_ts = u32::from_le_bytes([
            bytes[off + 12],
            bytes[off + 13],
            bytes[off + 14],
            bytes[off + 15],
        ]);
        let mut bitmask = [0u8; FOG_BITMASK_BYTES];
        bitmask.copy_from_slice(&bytes[off + 16..off + TRACK_TILE_BIN_STRIDE]);
        off += TRACK_TILE_BIN_STRIDE;
        let (tx, ty) = decode_tile_key(tile_key);
        map.insert(
            tile_key,
            RasterizedTrackTile {
                tx,
                ty,
                tile_key,
                bitmask,
                point_count,
                first_ts,
                last_ts,
            },
        );
    }
    Ok(map)
}

/// Render a 256x256 premultiplied RGBA8 fog tile at Web Mercator `(z, x, y)`.
///
/// - `style`: 0 = classic dark slate (`#0b1120`), 1 = soft mist (`#334155`), 2 = midnight ink (`#020617`).
/// - `opacity`: fog alpha `0..=255` (typical 150–210).
/// - `use_gcj02`: when `true`, converts displayed Apple/AMap tile coordinates from GCJ-02 to WGS-84
///   so explored roads align pixel-accurately over China mainland Apple Maps.
pub fn render_fog_tile_rgba(
    pack: &FogPack,
    z: u32,
    x: u32,
    y: u32,
    use_gcj02: bool,
    style: u8,
    opacity: u8,
) -> Vec<u8> {
    const DIM: usize = 256;
    let (r, g, b): (u8, u8, u8) = match style {
        1 => (51, 65, 85), // soft slate mist
        2 => (2, 6, 23),   // deep midnight
        _ => (15, 23, 42), // classic dark fog
    };
    let a = opacity;
    // Premultiplied RGBA for CoreGraphics / CGImage / MKTileOverlay
    let pr = ((r as u16 * a as u16 + 127) / 255) as u8;
    let pg = ((g as u16 * a as u16 + 127) / 255) as u8;
    let pb = ((b as u16 * a as u16 + 127) / 255) as u8;

    let mut rgba = vec![0u8; DIM * DIM * 4];
    for px in rgba.as_chunks_mut::<4>().0 {
        px[0] = pr;
        px[1] = pg;
        px[2] = pb;
        px[3] = a;
    }

    if pack.tiles.is_empty() || a == 0 {
        return rgba;
    }

    // Tile center GCJ-02 -> WGS-84 offset in Z21 cell coordinates (accurate to <0.1px across a tile)
    let (mid_lat, mid_lon) = tile_xy_to_lat_lon(x as f64 + 0.5, y as f64 + 0.5, z);
    let (wgs_mid_lat, wgs_mid_lon) = if use_gcj02 {
        gcj02_to_wgs84(mid_lat, mid_lon)
    } else {
        (mid_lat, mid_lon)
    };
    let (disp_fx21, disp_fy21) = lat_lon_to_tile_fractional(mid_lat, mid_lon, FOG_CELL_ZOOM);
    let (wgs_fx21, wgs_fy21) = lat_lon_to_tile_fractional(wgs_mid_lat, wgs_mid_lon, FOG_CELL_ZOOM);
    let dx21 = wgs_fx21 - disp_fx21;
    let dy21 = wgs_fy21 - disp_fy21;

    // Displayed tile spans [x, x+1) in zoom `z`, which is [x * 2^(21-z), (x+1) * 2^(21-z)) in Z21 cells.
    let scale_z21 = 2.0f64.powi(FOG_CELL_ZOOM as i32 - z as i32);
    let tile_origin_x21 = (x as f64) * scale_z21;
    let tile_origin_y21 = (y as f64) * scale_z21;

    // Track continuous clear strength per pixel in [0.0, 1.0] (1.0 = fully cleared, 0.0 = opaque fog)
    let mut clear_strength = vec![0.0f32; DIM * DIM];

    if z >= 13 {
        // High-res Web-parity path:
        // 1) Extract dense Z21 occupancy over this tile + 2-cell border (seamlessly crossing Z15 tile boundaries)
        // 2) Apply 3x3 weighted neighbor feathering (cardinal=2, diagonal=1, matching Web `createBitmaskCanvas`)
        // 3) Build a soft outer glow field + bilinearly sample both per output pixel (zero circles, zero seams!)
        let wgs_origin_x21 = tile_origin_x21 + dx21;
        let wgs_origin_y21 = tile_origin_y21 + dy21;

        let max_cell = ((1i64 << FOG_CELL_ZOOM) - 1) as i32;
        let gx0 = (wgs_origin_x21.floor() as i32 - 3).max(0);
        let gy0 = (wgs_origin_y21.floor() as i32 - 3).max(0);
        let gx1 = ((wgs_origin_x21 + scale_z21).ceil() as i32 + 3).min(max_cell);
        let gy1 = ((wgs_origin_y21 + scale_z21).ceil() as i32 + 3).min(max_cell);

        if gx1 < gx0 || gy1 < gy0 {
            return rgba;
        }
        let gw = (gx1 - gx0 + 1) as usize;
        let gh = (gy1 - gy0 + 1) as usize;

        let min_tx = (gx0 >> 6) as u32;
        let max_tx = (gx1 >> 6) as u32;
        let min_ty = (gy0 >> 6) as u32;
        let max_ty = (gy1 >> 6) as u32;

        let mut hit = vec![0u8; gw * gh];
        let mut any_hit = false;

        for tx in min_tx..=max_tx {
            let start_key = encode_tile_key(tx, min_ty);
            let end_key = encode_tile_key(tx, max_ty);
            for (_, tile) in pack.tiles.range(start_key..=end_key) {
                let tile_gx = (tile.tx << 6) as i32;
                let tile_gy = (tile.ty << 6) as i32;
                let lx_start = (gx0 - tile_gx).max(0) as usize;
                let lx_end = (gx1 - tile_gx).min(63) as usize;
                let ly_start = (gy0 - tile_gy).max(0) as usize;
                let ly_end = (gy1 - tile_gy).min(63) as usize;

                for ly in ly_start..=ly_end {
                    let dst_row = ((tile_gy + ly as i32 - gy0) as usize) * gw;
                    let row_bit_base = ly << 6;
                    for lx in lx_start..=lx_end {
                        let bit_idx = row_bit_base + lx;
                        if (tile.bitmask[bit_idx >> 3] & (1u8 << (bit_idx & 7))) != 0 {
                            hit[dst_row + (tile_gx + lx as i32 - gx0) as usize] = 1;
                            any_hit = true;
                        }
                    }
                }
            }
        }

        if !any_hit {
            return rgba;
        }

        // 3x3 weighted neighbor feathering (cardinal=2, diagonal=1, max=12)
        let mut feathered = vec![0.0f32; gw * gh];
        for cy in 1..(gh.saturating_sub(1)) {
            let row = cy * gw;
            let row_u = (cy - 1) * gw;
            let row_d = (cy + 1) * gw;
            for cx in 1..(gw.saturating_sub(1)) {
                if hit[row + cx] != 0 {
                    feathered[row + cx] = 1.0;
                } else {
                    let cardinal =
                        hit[row + cx - 1] + hit[row + cx + 1] + hit[row_u + cx] + hit[row_d + cx];
                    let diag = hit[row_u + cx - 1]
                        + hit[row_u + cx + 1]
                        + hit[row_d + cx - 1]
                        + hit[row_d + cx + 1];
                    let w = (cardinal as u32) * 2 + (diag as u32);
                    if w > 0 {
                        feathered[row + cx] = ((w as f32 / 12.0) * 0.88).min(0.86);
                    }
                }
            }
        }

        // Soft outer glow pass (separable 3-tap blur on feathered grid)
        let mut glow_tmp = vec![0.0f32; gw * gh];
        for cy in 1..(gh.saturating_sub(1)) {
            let row = cy * gw;
            for cx in 1..(gw.saturating_sub(1)) {
                glow_tmp[row + cx] = 0.25 * feathered[row + cx - 1]
                    + 0.50 * feathered[row + cx]
                    + 0.25 * feathered[row + cx + 1];
            }
        }
        let mut glow = vec![0.0f32; gw * gh];
        for cy in 1..(gh.saturating_sub(1)) {
            let row = cy * gw;
            let row_u = (cy - 1) * gw;
            let row_d = (cy + 1) * gw;
            for cx in 1..(gw.saturating_sub(1)) {
                glow[row + cx] = 0.25 * glow_tmp[row_u + cx]
                    + 0.50 * glow_tmp[row + cx]
                    + 0.25 * glow_tmp[row_d + cx];
            }
        }

        let step_z21 = scale_z21 / (DIM as f64);
        let max_sx = (gw - 2) as i32;
        let max_sy = (gh - 2) as i32;

        for py in 0..DIM {
            let fy = wgs_origin_y21 + (py as f64 + 0.5) * step_z21 - (gy0 as f64) - 0.5;
            let iy = (fy.floor() as i32).clamp(0, max_sy) as usize;
            let ty = (fy - iy as f64).clamp(0.0, 1.0) as f32;
            let row0 = iy * gw;
            let row1 = (iy + 1) * gw;
            let dst_row = py * DIM;

            for px in 0..DIM {
                let fx = wgs_origin_x21 + (px as f64 + 0.5) * step_z21 - (gx0 as f64) - 0.5;
                let ix = (fx.floor() as i32).clamp(0, max_sx) as usize;
                let tx = (fx - ix as f64).clamp(0.0, 1.0) as f32;

                let c00 = feathered[row0 + ix];
                let c10 = feathered[row0 + ix + 1];
                let c01 = feathered[row1 + ix];
                let c11 = feathered[row1 + ix + 1];
                let core =
                    (c00 * (1.0 - tx) + c10 * tx) * (1.0 - ty) + (c01 * (1.0 - tx) + c11 * tx) * ty;

                let g00 = glow[row0 + ix];
                let g10 = glow[row0 + ix + 1];
                let g01 = glow[row1 + ix];
                let g11 = glow[row1 + ix + 1];
                let gl =
                    (g00 * (1.0 - tx) + g10 * tx) * (1.0 - ty) + (g01 * (1.0 - tx) + g11 * tx) * ty;

                // Boost core slightly so connected corridors erase crisply to 100% while edges feather softly
                let core_curved = (core * 1.18).clamp(0.0, 1.0);
                let erase = core_curved.max(gl * 0.55).clamp(0.0, 1.0);
                clear_strength[dst_row + px] = erase;
            }
        }
    } else {
        // Low / Medium zoom path (z <= 12, used in "Pure Fine Fog" mode):
        // Splat Z21 cells into a pixel coverage buffer, then apply a smooth separable blur so
        // macro paths form soft continuous ribbons instead of discrete dots.
        let pad_cells = (scale_z21 / 32.0).max(8.0);
        let wgs_min_x21 = tile_origin_x21 + dx21 - pad_cells;
        let wgs_max_x21 = tile_origin_x21 + scale_z21 + dx21 + pad_cells;
        let wgs_min_y21 = tile_origin_y21 + dy21 - pad_cells;
        let wgs_max_y21 = tile_origin_y21 + scale_z21 + dy21 + pad_cells;

        let max_z15 = ((1u32 << FOG_TILE_ZOOM) - 1) as i32;
        let min_tx = ((wgs_min_x21 / 64.0).floor() as i32).clamp(0, max_z15) as u32;
        let max_tx = ((wgs_max_x21 / 64.0).floor() as i32).clamp(0, max_z15) as u32;
        let min_ty = ((wgs_min_y21 / 64.0).floor() as i32).clamp(0, max_z15) as u32;
        let max_ty = ((wgs_max_y21 / 64.0).floor() as i32).clamp(0, max_z15) as u32;

        let span_tiles = (max_tx.saturating_sub(min_tx) as u64 + 1)
            .saturating_mul(max_ty.saturating_sub(min_ty) as u64 + 1);
        let px_per_z21 = (DIM as f64) / scale_z21;

        const PAD: usize = 4;
        const BW: usize = DIM + PAD * 2;
        let mut raw_buf = vec![0.0f32; BW * BW];
        let mut any_splat = false;

        let mut splat = |cx: i32, cy: i32, rad: i32| {
            let bx = cx + PAD as i32;
            let by = cy + PAD as i32;
            if bx + rad < 0 || bx - rad >= BW as i32 || by + rad < 0 || by - rad >= BW as i32 {
                return;
            }
            let y0 = (by - rad).max(0) as usize;
            let y1 = (by + rad).min(BW as i32 - 1) as usize;
            let x0 = (bx - rad).max(0) as usize;
            let x1 = (bx + rad).min(BW as i32 - 1) as usize;
            for py in y0..=y1 {
                let row = py * BW;
                for px in x0..=x1 {
                    raw_buf[row + px] = 1.0;
                }
            }
            any_splat = true;
        };

        let splat_rad: i32 = if z <= 8 { 2 } else { 1 };

        let mut process_tile = |tile: &FogTileEntry| {
            if tile.tx < min_tx || tile.tx > max_tx || tile.ty < min_ty || tile.ty > max_ty {
                return;
            }
            let (t_dx21, t_dy21) = if use_gcj02 && z <= 9 {
                let (t_lat, t_lon) =
                    tile_xy_to_lat_lon(tile.tx as f64 + 0.5, tile.ty as f64 + 0.5, FOG_TILE_ZOOM);
                let (g_lat, g_lon) = wgs84_to_gcj02(t_lat, t_lon);
                let (wf_x, wf_y) = lat_lon_to_tile_fractional(t_lat, t_lon, FOG_CELL_ZOOM);
                let (gf_x, gf_y) = lat_lon_to_tile_fractional(g_lat, g_lon, FOG_CELL_ZOOM);
                (gf_x - wf_x, gf_y - wf_y)
            } else {
                (-dx21, -dy21)
            };

            if z <= 8 {
                let gx = (tile.tx as f64) * 64.0 + 32.0 + t_dx21;
                let gy = (tile.ty as f64) * 64.0 + 32.0 + t_dy21;
                let px = ((gx - tile_origin_x21) * px_per_z21).round() as i32;
                let py = ((gy - tile_origin_y21) * px_per_z21).round() as i32;
                splat(px, py, splat_rad);
                return;
            }

            let base_gx = (tile.tx * FOG_SUBGRID_SIZE) as f64 + t_dx21;
            let base_gy = (tile.ty * FOG_SUBGRID_SIZE) as f64 + t_dy21;

            for (byte_idx, &mask) in tile.bitmask.iter().enumerate() {
                let mut b = mask;
                if b == 0 {
                    continue;
                }
                let base_bit = byte_idx << 3;
                while b != 0 {
                    let tz = b.trailing_zeros() as usize;
                    b &= b - 1;
                    let bit_idx = base_bit + tz;
                    let lx = (bit_idx & 63) as f64;
                    let ly = (bit_idx >> 6) as f64;
                    let px = ((base_gx + lx + 0.5 - tile_origin_x21) * px_per_z21).round() as i32;
                    let py = ((base_gy + ly + 0.5 - tile_origin_y21) * px_per_z21).round() as i32;
                    splat(px, py, splat_rad);
                }
            }
        };

        if span_tiles <= (pack.tiles.len() as u64).saturating_mul(2) && span_tiles <= 4096 {
            for tx in min_tx..=max_tx {
                let start_key = encode_tile_key(tx, min_ty);
                let end_key = encode_tile_key(tx, max_ty);
                for (_, tile) in pack.tiles.range(start_key..=end_key) {
                    process_tile(tile);
                }
            }
        } else {
            for tile in pack.tiles.values() {
                process_tile(tile);
            }
        }

        if !any_splat {
            return rgba;
        }

        // Separable 5-tap Gaussian blur [1, 4, 6, 4, 1] / 16 for soft organic macro corridors
        let mut h_blur = vec![0.0f32; BW * BW];
        for py in 0..BW {
            let row = py * BW;
            for px in 2..(BW - 2) {
                h_blur[row + px] = (raw_buf[row + px - 2]
                    + 4.0 * raw_buf[row + px - 1]
                    + 6.0 * raw_buf[row + px]
                    + 4.0 * raw_buf[row + px + 1]
                    + raw_buf[row + px + 2])
                    * (1.0 / 16.0);
            }
        }
        for py in 0..DIM {
            let by = py + PAD;
            let dst_row = py * DIM;
            for px in 0..DIM {
                let bx = px + PAD;
                let v = (h_blur[(by - 2) * BW + bx]
                    + 4.0 * h_blur[(by - 1) * BW + bx]
                    + 6.0 * h_blur[by * BW + bx]
                    + 4.0 * h_blur[(by + 1) * BW + bx]
                    + h_blur[(by + 2) * BW + bx])
                    * (1.0 / 16.0);
                let core = raw_buf[by * BW + bx];
                clear_strength[dst_row + px] = core.max((v * 1.45).min(1.0));
            }
        }
    }

    for (i, &erase) in clear_strength.iter().enumerate() {
        if erase <= 0.002 {
            continue;
        }
        let off = i * 4;
        if erase >= 0.996 {
            rgba[off] = 0;
            rgba[off + 1] = 0;
            rgba[off + 2] = 0;
            rgba[off + 3] = 0;
        } else {
            let eff_a = ((a as f32) * (1.0 - erase)).round().clamp(0.0, 255.0) as u8;
            rgba[off] = ((r as u16 * eff_a as u16 + 127) / 255) as u8;
            rgba[off + 1] = ((g as u16 * eff_a as u16 + 127) / 255) as u8;
            rgba[off + 2] = ((b as u16 * eff_a as u16 + 127) / 255) as u8;
            rgba[off + 3] = eff_a;
        }
    }

    rgba
}
