//! Zero-dependency Mapbox Vector Tile (MVT v2) polygon decoder + Point-in-Polygon classifier
//! for global administrative region tiles (`l3` layer at Z10).

use std::collections::HashMap;

use crate::coord::{
    decode_tile_key, lat_lon_to_tile_fractional, tile_xy_to_lat_lon, wgs84_to_gcj02,
};

#[derive(Debug, Clone, Copy)]
struct RingPoint {
    x: f64,
    y: f64,
}

struct DecodedPolyFeature {
    rid: u32,
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
    polygons: Vec<Vec<Vec<RingPoint>>>,
}

fn read_varint_u64(buf: &[u8], off: &mut usize) -> Option<u64> {
    let mut out = 0u64;
    let mut shift = 0u32;
    while *off < buf.len() && shift < 64 {
        let b = buf[*off];
        *off += 1;
        out |= ((b & 0x7F) as u64) << shift;
        if (b & 0x80) == 0 {
            return Some(out);
        }
        shift += 7;
    }
    None
}

fn skip_field(buf: &[u8], off: &mut usize, wire_type: u64) -> Option<()> {
    match wire_type {
        0 => {
            read_varint_u64(buf, off)?;
        }
        1 => {
            if *off + 8 > buf.len() {
                return None;
            }
            *off += 8;
        }
        2 => {
            let len = read_varint_u64(buf, off)? as usize;
            if *off + len > buf.len() {
                return None;
            }
            *off += len;
        }
        5 => {
            if *off + 4 > buf.len() {
                return None;
            }
            *off += 4;
        }
        _ => return None,
    }
    Some(())
}

#[inline]
fn decode_sint32(v: u32) -> i32 {
    ((v >> 1) as i32) ^ -((v & 1) as i32)
}

fn parse_mvt_value_u32(buf: &[u8]) -> Option<u32> {
    let mut off = 0usize;
    while off < buf.len() {
        let tag = read_varint_u64(buf, &mut off)?;
        let field = tag >> 3;
        let wire = tag & 7;
        match (field, wire) {
            // int_value (4) / uint_value (5)
            (4, 0) | (5, 0) => {
                let v = read_varint_u64(buf, &mut off)?;
                return u32::try_from(v).ok();
            }
            // sint_value (6)
            (6, 0) => {
                let v = read_varint_u64(buf, &mut off)?;
                let s = ((v >> 1) as i64) ^ -((v & 1) as i64);
                return u32::try_from(s).ok();
            }
            // double_value (3)
            (3, 1) => {
                if off + 8 > buf.len() {
                    return None;
                }
                let f = f64::from_le_bytes(buf[off..off + 8].try_into().ok()?);
                off += 8;
                if f.is_finite() && f > 0.0 {
                    return Some(f as u32);
                }
            }
            // float_value (2)
            (2, 5) => {
                if off + 4 > buf.len() {
                    return None;
                }
                let f = f32::from_le_bytes(buf[off..off + 4].try_into().ok()?);
                off += 4;
                if f.is_finite() && f > 0.0 {
                    return Some(f as u32);
                }
            }
            // string_value (1)
            (1, 2) => {
                let len = read_varint_u64(buf, &mut off)? as usize;
                if off + len > buf.len() {
                    return None;
                }
                let s = core::str::from_utf8(&buf[off..off + len]).ok()?;
                off += len;
                if let Ok(v) = s.trim().parse::<u32>() {
                    return Some(v);
                }
            }
            _ => skip_field(buf, &mut off, wire)?,
        }
    }
    None
}

fn decode_polygon_rings(geom_cmds: &[u32]) -> Vec<Vec<RingPoint>> {
    let mut rings: Vec<Vec<RingPoint>> = Vec::new();
    let mut ring: Vec<RingPoint> = Vec::new();
    let mut x = 0i32;
    let mut y = 0i32;
    let mut i = 0usize;

    while i < geom_cmds.len() {
        let cmd_int = geom_cmds[i];
        i += 1;
        let cmd_id = cmd_int & 0x7;
        let count = (cmd_int >> 3) as usize;
        match cmd_id {
            1 => {
                // MoveTo
                for _ in 0..count {
                    if i + 2 > geom_cmds.len() {
                        break;
                    }
                    if !ring.is_empty() {
                        rings.push(core::mem::take(&mut ring));
                    }
                    x = x.wrapping_add(decode_sint32(geom_cmds[i]));
                    y = y.wrapping_add(decode_sint32(geom_cmds[i + 1]));
                    i += 2;
                    ring.push(RingPoint {
                        x: x as f64,
                        y: y as f64,
                    });
                }
            }
            2 => {
                // LineTo
                for _ in 0..count {
                    if i + 2 > geom_cmds.len() {
                        break;
                    }
                    x = x.wrapping_add(decode_sint32(geom_cmds[i]));
                    y = y.wrapping_add(decode_sint32(geom_cmds[i + 1]));
                    i += 2;
                    ring.push(RingPoint {
                        x: x as f64,
                        y: y as f64,
                    });
                }
            }
            7 => {
                // ClosePath
                if let Some(&first) = ring.first() {
                    ring.push(first);
                }
            }
            _ => break,
        }
    }
    if !ring.is_empty() {
        rings.push(ring);
    }
    rings
}

fn signed_area(ring: &[RingPoint]) -> f64 {
    if ring.len() < 3 {
        return 0.0;
    }
    let mut sum = 0.0f64;
    let mut j = ring.len() - 1;
    for i in 0..ring.len() {
        sum += (ring[j].x - ring[i].x) * (ring[i].y + ring[j].y);
        j = i;
    }
    sum
}

/// Group decoded MVT rings into polygons (`[outer, hole1, hole2, ...]`),
/// matching `@mapbox/vector-tile`'s `classifyRings`.
fn classify_rings(rings: Vec<Vec<RingPoint>>) -> Vec<Vec<Vec<RingPoint>>> {
    if rings.len() <= 1 {
        return if rings.is_empty() {
            Vec::new()
        } else {
            vec![rings]
        };
    }

    let mut polygons: Vec<Vec<Vec<RingPoint>>> = Vec::new();
    let mut current: Option<Vec<Vec<RingPoint>>> = None;
    let mut ccw: Option<bool> = None;

    for ring in rings {
        let area = signed_area(&ring);
        if area == 0.0 {
            continue;
        }
        let ring_ccw = area < 0.0;
        if ccw.is_none() {
            ccw = Some(ring_ccw);
        }
        if ccw == Some(ring_ccw) {
            if let Some(poly) = current.take() {
                polygons.push(poly);
            }
            current = Some(vec![ring]);
        } else if let Some(ref mut poly) = current {
            poly.push(ring);
        }
    }
    if let Some(poly) = current {
        polygons.push(poly);
    }
    polygons
}

fn parse_named_layer(buf: &[u8], target_name: &str) -> Option<(f64, Vec<DecodedPolyFeature>)> {
    let mut off = 0usize;
    let mut name: Option<&str> = None;
    let mut extent: f64 = 4096.0;
    let mut raw_features: Vec<&[u8]> = Vec::new();
    let mut keys: Vec<&str> = Vec::new();
    let mut values: Vec<Option<u32>> = Vec::new();

    while off < buf.len() {
        let tag = read_varint_u64(buf, &mut off)?;
        let field = tag >> 3;
        let wire = tag & 7;
        match (field, wire) {
            (1, 2) => {
                let len = read_varint_u64(buf, &mut off)? as usize;
                if off + len > buf.len() {
                    return None;
                }
                name = core::str::from_utf8(&buf[off..off + len]).ok();
                off += len;
            }
            (2, 2) => {
                let len = read_varint_u64(buf, &mut off)? as usize;
                if off + len > buf.len() {
                    return None;
                }
                raw_features.push(&buf[off..off + len]);
                off += len;
            }
            (3, 2) => {
                let len = read_varint_u64(buf, &mut off)? as usize;
                if off + len > buf.len() {
                    return None;
                }
                keys.push(core::str::from_utf8(&buf[off..off + len]).unwrap_or(""));
                off += len;
            }
            (4, 2) => {
                let len = read_varint_u64(buf, &mut off)? as usize;
                if off + len > buf.len() {
                    return None;
                }
                values.push(parse_mvt_value_u32(&buf[off..off + len]));
                off += len;
            }
            (5, 0) => {
                let v = read_varint_u64(buf, &mut off)?;
                if v > 0 {
                    extent = v as f64;
                }
            }
            _ => skip_field(buf, &mut off, wire)?,
        }
    }

    if name != Some(target_name) {
        return None;
    }

    let rid_key_idx = keys.iter().position(|&k| k == "rid");
    let mut decoded = Vec::with_capacity(raw_features.len());

    for fbuf in raw_features {
        let mut foff = 0usize;
        let mut feat_id: Option<u32> = None;
        let mut prop_rid: Option<u32> = None;
        let mut geom_type: u64 = 0;
        let mut geom_cmds: Vec<u32> = Vec::new();
        let mut tags: Vec<u32> = Vec::new();

        while foff < fbuf.len() {
            let Some(ftag) = read_varint_u64(fbuf, &mut foff) else {
                break;
            };
            let field = ftag >> 3;
            let wire = ftag & 7;
            match (field, wire) {
                (1, 0) => {
                    if let Some(v) = read_varint_u64(fbuf, &mut foff) {
                        if let Ok(u) = u32::try_from(v) {
                            feat_id = Some(u);
                        }
                    }
                }
                (2, 2) => {
                    let Some(len) = read_varint_u64(fbuf, &mut foff).map(|v| v as usize) else {
                        break;
                    };
                    let end = (foff + len).min(fbuf.len());
                    while foff < end {
                        let Some(v) = read_varint_u64(fbuf, &mut foff) else {
                            break;
                        };
                        tags.push(v as u32);
                    }
                }
                (3, 0) => {
                    geom_type = read_varint_u64(fbuf, &mut foff).unwrap_or(0);
                }
                (4, 2) => {
                    let Some(len) = read_varint_u64(fbuf, &mut foff).map(|v| v as usize) else {
                        break;
                    };
                    let end = (foff + len).min(fbuf.len());
                    while foff < end {
                        let Some(v) = read_varint_u64(fbuf, &mut foff) else {
                            break;
                        };
                        geom_cmds.push(v as u32);
                    }
                }
                _ => {
                    if skip_field(fbuf, &mut foff, wire).is_none() {
                        break;
                    }
                }
            }
        }

        if geom_type != 3 {
            continue;
        }
        if let Some(rk) = rid_key_idx {
            for pair in tags.as_chunks::<2>().0 {
                if pair[0] as usize == rk {
                    if let Some(&Some(v)) = values.get(pair[1] as usize) {
                        prop_rid = Some(v);
                        break;
                    }
                }
            }
        }
        let rid = feat_id.or(prop_rid).unwrap_or(0);
        if rid == 0 {
            continue;
        }

        let rings = decode_polygon_rings(&geom_cmds);
        let polygons = classify_rings(rings);
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for poly in &polygons {
            if let Some(outer) = poly.first() {
                for pt in outer {
                    if pt.x < min_x {
                        min_x = pt.x;
                    }
                    if pt.y < min_y {
                        min_y = pt.y;
                    }
                    if pt.x > max_x {
                        max_x = pt.x;
                    }
                    if pt.y > max_y {
                        max_y = pt.y;
                    }
                }
            }
        }
        if min_x <= max_x {
            decoded.push(DecodedPolyFeature {
                rid,
                min_x,
                min_y,
                max_x,
                max_y,
                polygons,
            });
        }
    }

    Some((extent, decoded))
}

fn point_in_ring(px: f64, py: f64, ring: &[RingPoint]) -> bool {
    let mut inside = false;
    if ring.is_empty() {
        return false;
    }
    let mut j = ring.len() - 1;
    for i in 0..ring.len() {
        let xi = ring[i].x;
        let yi = ring[i].y;
        let xj = ring[j].x;
        let yj = ring[j].y;
        if (yi > py) != (yj > py) && px < ((xj - xi) * (py - yi)) / (yj - yi + 1e-12) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn point_in_polygon(px: f64, py: f64, rings: &[Vec<RingPoint>]) -> bool {
    if rings.is_empty() || !point_in_ring(px, py, &rings[0]) {
        return false;
    }
    for hole in &rings[1..] {
        if point_in_ring(px, py, hole) {
            return false;
        }
    }
    true
}

fn dist_sq_to_segment(px: f64, py: f64, ax: f64, ay: f64, bx: f64, by: f64) -> f64 {
    let dx = bx - ax;
    let dy = by - ay;
    let len_sq = dx * dx + dy * dy;
    if len_sq <= 1e-9 {
        let ox = px - ax;
        let oy = py - ay;
        return ox * ox + oy * oy;
    }
    let t = (((px - ax) * dx + (py - ay) * dy) / len_sq).clamp(0.0, 1.0);
    let cx = ax + t * dx;
    let cy = ay + t * dy;
    let ox = px - cx;
    let oy = py - cy;
    ox * ox + oy * oy
}

fn find_region_in_features(px: f64, py: f64, features: &[DecodedPolyFeature]) -> Option<u32> {
    for feat in features {
        if px < feat.min_x || px > feat.max_x || py < feat.min_y || py > feat.max_y {
            continue;
        }
        for poly in &feat.polygons {
            if point_in_polygon(px, py, poly) {
                return Some(feat.rid);
            }
        }
    }

    // Coastal / estuary bridge fallback (~1.2 km in Z10 MVT coordinates)
    const PAD: f64 = 48.0;
    let mut best_rid: Option<u32> = None;
    let mut best_dist_sq = PAD * PAD;

    for feat in features {
        if px < feat.min_x - PAD
            || px > feat.max_x + PAD
            || py < feat.min_y - PAD
            || py > feat.max_y + PAD
        {
            continue;
        }
        for poly in &feat.polygons {
            let Some(outer) = poly.first() else { continue };
            if outer.len() < 2 {
                continue;
            }
            for i in 0..(outer.len() - 1) {
                let d_sq = dist_sq_to_segment(
                    px,
                    py,
                    outer[i].x,
                    outer[i].y,
                    outer[i + 1].x,
                    outer[i + 1].y,
                );
                if d_sq < best_dist_sq {
                    best_dist_sq = d_sq;
                    best_rid = Some(feat.rid);
                }
            }
        }
    }
    best_rid
}

/// Classify a batch of Z15 `tile_key`s belonging to a single Z10 MVT tile (`l3` layer).
/// Returns matched `(tile_key, rid)` pairs.
pub fn classify_mvt_tile(mvt_bytes: &[u8], z15_keys: &[u32]) -> Vec<(u32, u32)> {
    let mut off = 0usize;
    let mut l3: Option<(f64, Vec<DecodedPolyFeature>)> = None;

    while off < mvt_bytes.len() {
        let Some(tag) = read_varint_u64(mvt_bytes, &mut off) else {
            break;
        };
        let field = tag >> 3;
        let wire = tag & 7;
        if field == 3 && wire == 2 {
            let Some(len) = read_varint_u64(mvt_bytes, &mut off).map(|v| v as usize) else {
                break;
            };
            if off + len > mvt_bytes.len() {
                break;
            }
            if let Some(parsed) = parse_named_layer(&mvt_bytes[off..off + len], "l3") {
                l3 = Some(parsed);
                break;
            }
            off += len;
        } else if skip_field(mvt_bytes, &mut off, wire).is_none() {
            break;
        }
    }

    let Some((extent, features)) = l3 else {
        return Vec::new();
    };
    if features.is_empty() {
        return Vec::new();
    }

    let mut out = Vec::new();
    for &key in z15_keys {
        let (tx15, ty15) = decode_tile_key(key);
        let px = (((tx15 & 31) as f64 + 0.5) / 32.0) * extent;
        let py = (((ty15 & 31) as f64 + 0.5) / 32.0) * extent;
        if let Some(rid) = find_region_in_features(px, py, &features) {
            out.push((key, rid));
        }
    }
    out
}

// MARK: - MVT Administrative Region Tile Rasterizer (Web-Parity Choropleth for iOS MKTileOverlay)

fn parse_mvt_layer_by_name(
    mvt_bytes: &[u8],
    target_name: &str,
) -> Option<(f64, Vec<DecodedPolyFeature>)> {
    let mut off = 0usize;
    while off < mvt_bytes.len() {
        let tag = read_varint_u64(mvt_bytes, &mut off)?;
        let field = tag >> 3;
        let wire = tag & 7;
        if field == 3 && wire == 2 {
            let len = read_varint_u64(mvt_bytes, &mut off)? as usize;
            if off + len > mvt_bytes.len() {
                break;
            }
            if let Some(parsed) = parse_named_layer(&mvt_bytes[off..off + len], target_name) {
                return Some(parsed);
            }
            off += len;
        } else {
            skip_field(mvt_bytes, &mut off, wire)?;
        }
    }
    None
}

fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    ((a as f32) + ((b as f32) - (a as f32)) * t)
        .round()
        .clamp(0.0, 255.0) as u8
}

fn sample_color_ramp(heat: f32, stops: &[(f32, (u8, u8, u8))]) -> (u8, u8, u8) {
    let h = heat.clamp(0.0, 1.0);
    if h <= stops[0].0 {
        return stops[0].1;
    }
    for w in stops.windows(2) {
        let (h0, c0) = w[0];
        let (h1, c1) = w[1];
        if h <= h1 {
            let t = ((h - h0) / (h1 - h0).max(1e-6)).clamp(0.0, 1.0);
            return (
                lerp_u8(c0.0, c1.0, t),
                lerp_u8(c0.1, c1.1, t),
                lerp_u8(c0.2, c1.2, t),
            );
        }
    }
    stops[stops.len() - 1].1
}

/// Exact match to Web `REGION_HEAT_COLOR_EXPR`.
fn visited_fill_color_and_alpha(heat: f32) -> (u8, u8, u8, u8) {
    const FILL_STOPS: [(f32, (u8, u8, u8)); 6] = [
        (0.15, (0x02, 0x84, 0xc7)), // #0284c7
        (0.35, (0x06, 0xb6, 0xd4)), // #06b6d4
        (0.55, (0x10, 0xb9, 0x81)), // #10b981
        (0.72, (0xfa, 0xcc, 0x15)), // #facc15
        (0.88, (0xf9, 0x73, 0x16)), // #f97316
        (1.00, (0xf4, 0x3f, 0x5e)), // #f43f5e
    ];
    let (r, g, b) = sample_color_ramp(heat, &FILL_STOPS);
    let h = heat.clamp(0.0, 1.0);
    let alpha_f = if h <= 0.15 {
        0.24
    } else if h <= 0.55 {
        0.24 + (h - 0.15) / 0.40 * 0.10
    } else {
        0.34 + (h - 0.55) / 0.45 * 0.14
    };
    (r, g, b, (alpha_f * 255.0).round().clamp(0.0, 255.0) as u8)
}

/// Exact match to Web `REGION_LINE_COLOR_EXPR`.
fn visited_border_color(heat: f32) -> (u8, u8, u8) {
    const LINE_STOPS: [(f32, (u8, u8, u8)); 6] = [
        (0.15, (0x38, 0xbd, 0xf8)), // #38bdf8
        (0.35, (0x22, 0xd3, 0xee)), // #22d3ee
        (0.55, (0x34, 0xd3, 0x99)), // #34d399
        (0.72, (0xfd, 0xe0, 0x47)), // #fde047
        (0.88, (0xfb, 0x92, 0x3c)), // #fb923c
        (1.00, (0xfb, 0x71, 0x85)), // #fb7185
    ];
    sample_color_ramp(heat, &LINE_STOPS)
}

#[inline]
fn blend_src_over_premul(rgba: &mut [u8], off: usize, sr: u8, sg: u8, sb: u8, sa: u8) {
    if sa == 0 {
        return;
    }
    if sa == 255 {
        rgba[off] = sr;
        rgba[off + 1] = sg;
        rgba[off + 2] = sb;
        rgba[off + 3] = 255;
        return;
    }
    let inv = 255u16 - sa as u16;
    let spr = (sr as u16 * sa as u16 + 127) / 255;
    let spg = (sg as u16 * sa as u16 + 127) / 255;
    let spb = (sb as u16 * sa as u16 + 127) / 255;
    rgba[off] = (spr + (rgba[off] as u16 * inv + 127) / 255).min(255) as u8;
    rgba[off + 1] = (spg + (rgba[off + 1] as u16 * inv + 127) / 255).min(255) as u8;
    rgba[off + 2] = (spb + (rgba[off + 2] as u16 * inv + 127) / 255).min(255) as u8;
    rgba[off + 3] = (sa as u16 + (rgba[off + 3] as u16 * inv + 127) / 255).min(255) as u8;
}

/// Fill a multi-ring polygon (outer + holes) using even-odd scanline rasterization,
/// replacing the underlying shroud with premultiplied `(pr, pg, pb, a)`.
fn fill_polygon_replace(
    rgba: &mut [u8],
    dim: usize,
    rings: &[Vec<(f32, f32)>],
    pr: u8,
    pg: u8,
    pb: u8,
    a: u8,
) {
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;

    for ring in rings {
        for &(x, y) in ring {
            if x < min_x {
                min_x = x;
            }
            if x > max_x {
                max_x = x;
            }
            if y < min_y {
                min_y = y;
            }
            if y > max_y {
                max_y = y;
            }
        }
    }
    if max_x < 0.0 || min_x >= dim as f32 || max_y < 0.0 || min_y >= dim as f32 {
        return;
    }

    let dim_i = dim as i32;
    let y0_i = (min_y.floor() as i32).max(0);
    let y1_i = (max_y.ceil() as i32).min(dim_i - 1);
    if y0_i > y1_i {
        return;
    }
    let y0 = y0_i as usize;
    let y1 = y1_i as usize;
    let mut xs: Vec<f32> = Vec::with_capacity(32);

    for py in y0..=y1 {
        let sy = py as f32 + 0.5;
        xs.clear();
        for ring in rings {
            if ring.len() < 2 {
                continue;
            }
            for i in 0..(ring.len() - 1) {
                let (x1, y_a) = ring[i];
                let (x2, y_b) = ring[i + 1];
                if (y_a <= sy && y_b > sy) || (y_b <= sy && y_a > sy) {
                    let t = (sy - y_a) / (y_b - y_a);
                    let x_hit = x1 + t * (x2 - x1);
                    if x_hit.is_finite() {
                        xs.push(x_hit);
                    }
                }
            }
        }
        if xs.len() < 2 {
            continue;
        }
        xs.sort_unstable_by(|u, v| u.partial_cmp(v).unwrap_or(core::cmp::Ordering::Equal));
        let row_base = py * dim * 4;
        let mut idx = 0;
        while idx + 1 < xs.len() {
            let lx_i = (xs[idx].ceil() as i32).max(0);
            let rx_i = (xs[idx + 1].floor() as i32).min(dim_i - 1);
            if lx_i <= rx_i && lx_i < dim_i && rx_i >= 0 {
                for px in (lx_i as usize)..=(rx_i as usize) {
                    let off = row_base + px * 4;
                    rgba[off] = pr;
                    rgba[off + 1] = pg;
                    rgba[off + 2] = pb;
                    rgba[off + 3] = a;
                }
            }
            idx += 2;
        }
    }
}

/// Draw a thick anti-aliased line segment over premultiplied RGBA (clipped & O(length * width)).
// Rasterizing one segment needs its two endpoints, style and target buffer;
// bundling them into a struct would only rename the arguments.
#[allow(clippy::too_many_arguments)]
fn stroke_segment(
    rgba: &mut [u8],
    dim: usize,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    half_width: f32,
    r: u8,
    g: u8,
    b: u8,
    alpha: u8,
) {
    if !x0.is_finite() || !y0.is_finite() || !x1.is_finite() || !y1.is_finite() {
        return;
    }
    let dim_f = dim as f32;
    let dim_i = dim as i32;
    let margin = half_width + 1.5;

    // Liang-Barsky clip segment to [-margin, dim + margin] so huge off-tile edges stay O(visible_len)
    let dx = x1 - x0;
    let dy = y1 - y0;
    let mut t0 = 0.0f32;
    let mut t1 = 1.0f32;
    let clip_edge = |p: f32, q: f32, t0: &mut f32, t1: &mut f32| -> bool {
        if p.abs() < 1e-6 {
            return q >= 0.0;
        }
        let r = q / p;
        if p < 0.0 {
            if r > *t1 {
                return false;
            }
            if r > *t0 {
                *t0 = r;
            }
        } else {
            if r < *t0 {
                return false;
            }
            if r < *t1 {
                *t1 = r;
            }
        }
        true
    };
    if !clip_edge(-dx, x0 + margin, &mut t0, &mut t1)
        || !clip_edge(dx, dim_f + margin - x0, &mut t0, &mut t1)
        || !clip_edge(-dy, y0 + margin, &mut t0, &mut t1)
        || !clip_edge(dy, dim_f + margin - y0, &mut t0, &mut t1)
    {
        return;
    }

    let cx0 = x0 + t0 * dx;
    let cy0 = y0 + t0 * dy;
    let cx1 = x0 + t1 * dx;
    let cy1 = y0 + t1 * dy;

    let cdx = cx1 - cx0;
    let cdy = cy1 - cy0;
    let len_sq = cdx * cdx + cdy * cdy;
    if len_sq < 1e-4 {
        return;
    }
    let inv_len_sq = 1.0 / len_sq;
    let outer = half_width + 0.75;
    let outer_sq = outer * outer;

    // Scan by row with tight horizontal span around the line (O(length * width) instead of O(dx * dy))
    let iy0 = ((cy0.min(cy1) - outer).floor() as i32).max(0);
    let iy1 = ((cy0.max(cy1) + outer).ceil() as i32).min(dim_i - 1);
    if iy0 > iy1 {
        return;
    }

    let seg_min_x = cx0.min(cx1) - outer;
    let seg_max_x = cx0.max(cx1) + outer;
    let use_slope = cdy.abs() > 0.25;
    let inv_cdy = if use_slope { 1.0 / cdy } else { 0.0 };
    let x_half_span = if use_slope {
        outer * (1.0 + (cdx * inv_cdy).abs()) + 1.0
    } else {
        0.0
    };

    for py in (iy0 as usize)..=(iy1 as usize) {
        let cy = py as f32 + 0.5;
        let (row_x0, row_x1) = if use_slope {
            let x_mid = cx0 + (cy - cy0) * inv_cdy * cdx;
            let lo = (x_mid - x_half_span).max(seg_min_x);
            let hi = (x_mid + x_half_span).min(seg_max_x);
            (
                (lo.floor() as i32).max(0),
                (hi.ceil() as i32).min(dim_i - 1),
            )
        } else {
            (
                (seg_min_x.floor() as i32).max(0),
                (seg_max_x.ceil() as i32).min(dim_i - 1),
            )
        };
        if row_x0 > row_x1 {
            continue;
        }
        let row_base = py * dim * 4;
        for px in (row_x0 as usize)..=(row_x1 as usize) {
            let cx = px as f32 + 0.5;
            let t = ((cx - cx0) * cdx + (cy - cy0) * cdy) * inv_len_sq;
            let tc = t.clamp(0.0, 1.0);
            let qx = cx0 + tc * cdx;
            let qy = cy0 + tc * cdy;
            let dist_sq = (cx - qx) * (cx - qx) + (cy - qy) * (cy - qy);
            if dist_sq >= outer_sq {
                continue;
            }
            let dist = dist_sq.sqrt();
            let cov = ((outer - dist) / 1.15).clamp(0.0, 1.0);
            let sa = ((alpha as f32) * cov).round() as u8;
            if sa > 0 {
                blend_src_over_premul(rgba, row_base + px * 4, r, g, b, sa);
            }
        }
    }
}

/// Render an administrative region MVT tile (`l0`/`l1`/`l2`/`l3`) to premultiplied RGBA
/// matching Web's `FogMapView` choropleth palette, opacity, borders, and GCJ-02 alignment.
// The public tile renderer mirrors its inputs one-to-one (tile, layers, styles,
// output size); a params struct would be an API break for no clarity.
#[allow(clippy::too_many_arguments)]
pub fn render_region_mvt_tile_rgba(
    visited_heats: &HashMap<u32, f32>,
    mvt_bytes: &[u8],
    layer_name: &str,
    tile_z: u32,
    tile_x: u32,
    tile_y: u32,
    mvt_z: u32,
    mvt_x: u32,
    mvt_y: u32,
    use_gcj02: bool,
    shroud_alpha: u8,
    selected_rid: u32,
    out_size: usize,
) -> Vec<u8> {
    let dim = out_size.clamp(64, 512);
    let mut rgba = vec![0u8; dim * dim * 4];

    // Base dark slate shroud `#070c18` matching Web's WORLD_SHROUD_GEOJSON
    let sr: u8 = 0x07;
    let sg: u8 = 0x0c;
    let sb: u8 = 0x18;
    let spr = ((sr as u16 * shroud_alpha as u16 + 127) / 255) as u8;
    let spg = ((sg as u16 * shroud_alpha as u16 + 127) / 255) as u8;
    let spb = ((sb as u16 * shroud_alpha as u16 + 127) / 255) as u8;

    for px in rgba.as_chunks_mut::<4>().0 {
        px[0] = spr;
        px[1] = spg;
        px[2] = spb;
        px[3] = shroud_alpha;
    }

    if mvt_bytes.is_empty() {
        return rgba;
    }

    let Some((extent, features)) = parse_mvt_layer_by_name(mvt_bytes, layer_name) else {
        return rgba;
    };
    if features.is_empty() {
        return rgba;
    }

    let zoom_diff = tile_z.saturating_sub(mvt_z);
    let zoom_scale = (1u64 << zoom_diff.min(16)) as f64;
    let dim_f = dim as f64;
    let inv_extent = 1.0 / extent.max(1.0);

    // Precompute uniform GCJ-02 shift at high zooms (mvt_z >= 8); at low zooms (mvt_z <= 7)
    // shift per-vertex so China & neighboring countries align cleanly everywhere.
    let uniform_gcj_shift: Option<(f64, f64)> = if use_gcj02 && mvt_z >= 8 {
        let (lat, lon) = tile_xy_to_lat_lon(mvt_x as f64 + 0.5, mvt_y as f64 + 0.5, mvt_z);
        let (glat, glon) = wgs84_to_gcj02(lat, lon);
        if (glat - lat).abs() < 1e-9 && (glon - lon).abs() < 1e-9 {
            Some((0.0, 0.0))
        } else {
            let (wx, wy) = lat_lon_to_tile_fractional(lat, lon, mvt_z);
            let (gx, gy) = lat_lon_to_tile_fractional(glat, glon, mvt_z);
            Some((gx - wx, gy - wy))
        }
    } else {
        None
    };

    let project_pt = |pt: RingPoint| -> (f32, f32) {
        let mut mx = mvt_x as f64 + pt.x * inv_extent;
        let mut my = mvt_y as f64 + pt.y * inv_extent;
        if let Some((dx, dy)) = uniform_gcj_shift {
            mx += dx;
            my += dy;
        } else if use_gcj02 {
            let (lat, lon) = tile_xy_to_lat_lon(mx, my, mvt_z);
            let (glat, glon) = wgs84_to_gcj02(lat, lon);
            if (glat - lat).abs() > 1e-9 || (glon - lon).abs() > 1e-9 {
                let (gx, gy) = lat_lon_to_tile_fractional(glat, glon, mvt_z);
                mx = gx;
                my = gy;
            }
        }
        let px = (mx * zoom_scale - tile_x as f64) * dim_f;
        let py = (my * zoom_scale - tile_y as f64) * dim_f;
        (px as f32, py as f32)
    };

    struct ProjectedFeature {
        rid: u32,
        heat: Option<f32>,
        polygons: Vec<Vec<Vec<(f32, f32)>>>,
    }

    let mut projected: Vec<ProjectedFeature> = Vec::with_capacity(features.len());
    for feat in &features {
        let heat = visited_heats.get(&feat.rid).copied();
        let mut polys = Vec::with_capacity(feat.polygons.len());
        for poly in &feat.polygons {
            let mut rings = Vec::with_capacity(poly.len());
            for ring in poly {
                let pts: Vec<(f32, f32)> = ring.iter().map(|&p| project_pt(p)).collect();
                if pts.len() >= 3 {
                    rings.push(pts);
                }
            }
            if !rings.is_empty() {
                polys.push(rings);
            }
        }
        if !polys.is_empty() {
            projected.push(ProjectedFeature {
                rid: feat.rid,
                heat,
                polygons: polys,
            });
        }
    }

    // Pass 1: Fill visited regions (lifts dark shroud and tints with Web heat color)
    for pf in &projected {
        let Some(heat) = pf.heat else { continue };
        let (r, g, b, a) = visited_fill_color_and_alpha(heat);
        let pr = ((r as u16 * a as u16 + 127) / 255) as u8;
        let pg = ((g as u16 * a as u16 + 127) / 255) as u8;
        let pb = ((b as u16 * a as u16 + 127) / 255) as u8;
        for poly in &pf.polygons {
            fill_polygon_replace(&mut rgba, dim, poly, pr, pg, pb, a);
        }
    }

    let scale_w = (dim as f32) / 256.0;

    // Pass 2: Subtle unvisited borders (`rgba(148, 163, 184, 0.30)`)
    for pf in &projected {
        if pf.heat.is_some() || pf.rid == selected_rid {
            continue;
        }
        for poly in &pf.polygons {
            for ring in poly {
                for i in 0..(ring.len() - 1) {
                    stroke_segment(
                        &mut rgba,
                        dim,
                        ring[i].0,
                        ring[i].1,
                        ring[i + 1].0,
                        ring[i + 1].1,
                        0.45 * scale_w,
                        148,
                        163,
                        184,
                        72,
                    );
                }
            }
        }
    }

    // Pass 3: Bright visited region borders
    for pf in &projected {
        let Some(heat) = pf.heat else { continue };
        if pf.rid == selected_rid {
            continue;
        }
        let (r, g, b) = visited_border_color(heat);
        for poly in &pf.polygons {
            for ring in poly {
                for i in 0..(ring.len() - 1) {
                    stroke_segment(
                        &mut rgba,
                        dim,
                        ring[i].0,
                        ring[i].1,
                        ring[i + 1].0,
                        ring[i + 1].1,
                        0.85 * scale_w,
                        r,
                        g,
                        b,
                        216,
                    );
                }
            }
        }
    }

    // Pass 4: Selected region highlight border (#ffffff)
    if selected_rid != 0 {
        for pf in &projected {
            if pf.rid != selected_rid {
                continue;
            }
            for poly in &pf.polygons {
                for ring in poly {
                    for i in 0..(ring.len() - 1) {
                        stroke_segment(
                            &mut rgba,
                            dim,
                            ring[i].0,
                            ring[i].1,
                            ring[i + 1].0,
                            ring[i + 1].1,
                            1.5 * scale_w,
                            255,
                            255,
                            255,
                            248,
                        );
                    }
                }
            }
        }
    }

    rgba
}
