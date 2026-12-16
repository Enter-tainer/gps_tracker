//! Zero-dependency Mapbox Vector Tile (MVT v2) polygon decoder + Point-in-Polygon classifier
//! for global administrative region tiles (`l3` layer at Z10).

use crate::coord::decode_tile_key;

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

fn parse_l3_layer(buf: &[u8]) -> Option<(f64, Vec<DecodedPolyFeature>)> {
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

    if name != Some("l3") {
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
            for pair in tags.chunks_exact(2) {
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
            if let Some(parsed) = parse_l3_layer(&mvt_bytes[off..off + len]) {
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
