//! Shared Traceveil ETL core (single source of truth for Web WASM and iOS XCFramework).
//!
//! Covers:
//! - Coordinate math & GCJ-02 transforms (`coord`)
//! - GPZ V1/V2 & GPSL0 codec helpers, track stats, RDP overview simplification (`track`)
//! - Z15/Z21 fog rasterization, FGP1 binary pack codec, and 256x256 RGBA tile rendering (`fog`)
//! - Zero-dependency MVT v2 polygon decoder & Point-in-Polygon region classifier (`mvt`)
//! - Hierarchical visited region heat & rollup engine (`region`)

pub mod bridge;
pub mod coord;
pub mod fog;
pub mod mvt;
pub mod region;
pub mod track;

#[cfg(test)]
mod tests {
    use crate::coord::*;
    use crate::fog::*;
    use crate::track::*;

    #[test]
    fn test_gpz_roundtrip_and_summary() {
        let pts = vec![
            GpsPoint {
                timestamp: 1_700_000_000,
                lat_1e7: 312_304_100,
                lon_1e7: 1_214_737_000,
                alt_1e1: 100,
            },
            GpsPoint {
                timestamp: 1_700_000_005,
                lat_1e7: 312_314_100,
                lon_1e7: 1_214_747_000,
                alt_1e1: 145,
            },
            GpsPoint {
                timestamp: 1_700_000_010,
                lat_1e7: 312_324_100,
                lon_1e7: 1_214_757_000,
                alt_1e1: 185,
            },
        ];
        let encoded = encode_gpz_v2(&pts);
        let decoded = decode_gpz(&encoded);
        assert_eq!(decoded, pts);

        let summary = compute_track_summary(&pts);
        assert_eq!(summary.point_count, 3);
        assert_eq!(summary.duration_s, 10);
        assert!(summary.distance_m > 200.0 && summary.distance_m < 400.0);
        assert!((summary.elev_gain_m - 8.5).abs() < 0.01);
        assert_eq!(summary.overview_coords.len(), 1);
    }

    #[test]
    fn test_fog_rasterize_merge_and_render() {
        let pts = vec![
            GpsPoint {
                timestamp: 1_700_000_000,
                lat_1e7: 399_087_220,
                lon_1e7: 1_163_974_990,
                alt_1e1: 500,
            },
            GpsPoint {
                timestamp: 1_700_000_010,
                lat_1e7: 399_097_220,
                lon_1e7: 1_163_994_990,
                alt_1e1: 500,
            },
        ];
        let track_tiles = rasterize_track_to_fog_tiles(&pts);
        assert!(!track_tiles.is_empty());

        let bin = encode_track_tiles_bin(&track_tiles);
        let roundtrip = decode_track_tiles_bin(&bin).unwrap();
        assert_eq!(roundtrip.len(), track_tiles.len());

        let mut pack = FogPack::empty();
        merge_track_tiles_into_fog_pack(&mut pack, &track_tiles, true);
        assert!(pack.total_cells > 5);
        assert!(pack.explored_area_km2 > 0.0);

        let fgp1 = encode_fog_pack(&mut pack);
        let decoded = decode_fog_pack(&fgp1).unwrap();
        assert_eq!(decoded.tile_count, pack.tile_count);
        assert_eq!(decoded.total_cells, pack.total_cells);

        // Render tile covering Beijing at Z15 with GCJ-02 and verify cleared pixels exist
        let (g_lat, g_lon) = wgs84_to_gcj02(39.908722, 116.397499);
        let (fx, fy) = lat_lon_to_tile_fractional(g_lat, g_lon, 15);
        let rgba = render_fog_tile_rgba(&decoded, 15, fx as u32, fy as u32, true, 0, 180);
        assert_eq!(rgba.len(), 256 * 256 * 4);
        let cleared_pixels = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| px[3] == 0)
            .count();
        assert!(
            cleared_pixels > 0,
            "expected cleared fog pixels on Beijing tile"
        );
    }

    #[test]
    fn test_gcj02_shift_and_outside_china() {
        let (glat, glon) = wgs84_to_gcj02(39.908722, 116.397499);
        let d = haversine_meters(39.908722, 116.397499, glat, glon);
        assert!(d > 200.0 && d < 800.0);
        let (wlat, wlon) = gcj02_to_wgs84(glat, glon);
        assert!((wlat - 39.908722).abs() < 1e-4);
        assert!((wlon - 116.397499).abs() < 1e-4);

        let (tlat, tlon) = wgs84_to_gcj02(35.681236, 139.767125);
        assert_eq!(tlat, 35.681236);
        assert_eq!(tlon, 139.767125);
    }

    #[test]
    fn test_mvt_render_offtile_negative_coords_no_panic() {
        use crate::mvt::render_region_mvt_tile_rgba;
        use std::collections::HashMap;

        // Build minimal MVT v2 `l3` layer with a polygon extending off the left edge (x=-800..-100)
        // and another spanning -500..4800 to guard against i32->usize underflow in scanline fill.
        fn enc_varint(mut v: u64, out: &mut Vec<u8>) {
            while v >= 0x80 {
                out.push(((v & 0x7f) | 0x80) as u8);
                v >>= 7;
            }
            out.push(v as u8);
        }
        fn zz(v: i32) -> u64 {
            ((v << 1) ^ (v >> 31)) as u32 as u64
        }
        fn pb_bytes(field: u64, data: &[u8], out: &mut Vec<u8>) {
            enc_varint((field << 3) | 2, out);
            enc_varint(data.len() as u64, out);
            out.extend_from_slice(data);
        }
        fn pb_varint(field: u64, val: u64, out: &mut Vec<u8>) {
            enc_varint(field << 3, out);
            enc_varint(val, out);
        }

        let pts = [(-800, 100), (-100, 100), (-100, 3900), (-800, 3900)];
        let mut geom = Vec::new();
        enc_varint(1 | (1 << 3), &mut geom); // MoveTo(1)
        enc_varint(zz(pts[0].0), &mut geom);
        enc_varint(zz(pts[0].1), &mut geom);
        enc_varint(2 | (3 << 3), &mut geom); // LineTo(3)
        for i in 1..4 {
            enc_varint(zz(pts[i].0 - pts[i - 1].0), &mut geom);
            enc_varint(zz(pts[i].1 - pts[i - 1].1), &mut geom);
        }
        enc_varint(7 | (1 << 3), &mut geom); // ClosePath(1)

        let mut feat = Vec::new();
        pb_varint(1, 99, &mut feat);
        pb_varint(3, 3, &mut feat); // POLYGON
        pb_bytes(4, &geom, &mut feat);

        let mut layer = Vec::new();
        pb_varint(15, 2, &mut layer);
        pb_bytes(1, b"l3", &mut layer);
        pb_bytes(2, &feat, &mut layer);
        pb_varint(5, 4096, &mut layer);

        let mut tile = Vec::new();
        pb_bytes(3, &layer, &mut tile);

        let mut heats = HashMap::new();
        heats.insert(99u32, 0.75f32);

        // Must never panic when polygon x is completely negative or cropped at higher zoom
        let rgba = render_region_mvt_tile_rgba(
            &heats, &tile, "l3", 12, 3430, 1672, 10, 857, 418, true, 180, 99, 256,
        );
        assert_eq!(rgba.len(), 256 * 256 * 4);
    }
}
