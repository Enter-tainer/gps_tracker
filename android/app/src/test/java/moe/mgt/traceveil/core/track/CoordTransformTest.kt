package moe.mgt.traceveil.core.track

import moe.mgt.traceveil.core.CoordTransform
import moe.mgt.traceveil.core.LatLon
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * WGS-84 geodesy and Web Mercator reference values produced by compiling
 * `gpsl0/traceveil-etl/src/coord.rs` directly with rustc.
 */
class CoordTransformTest {
    @Test
    fun constantsMatchSharedRustAndWebMercator() {
        assertEquals(6_371_000.0, CoordTransform.EARTH_RADIUS_M, 0.0)
        assertEquals(40075.016686, CoordTransform.EARTH_CIRCUMFERENCE_KM, 0.0)
        assertEquals(85.05112878, CoordTransform.MERCATOR_MAX_LAT, 0.0)
        assertEquals(Math.PI, CoordTransform.PI, 0.0)
    }

    @Test
    fun haversineMatchesRustAndCommonAnchors() {
        // Rust coord::haversine_meters(31.2304,121.4737, 39.908722,116.397499)
        assertEquals(
            1068141.087189,
            CoordTransform.haversineMeters(31.2304, 121.4737, 39.908722, 116.397499),
            0.001,
        )
        assertEquals(0.0, CoordTransform.haversineMeters(31.2304, 121.4737, 31.2304, 121.4737), 1e-9)
        // Symmetry
        assertEquals(
            CoordTransform.haversineMeters(39.908722, 116.397499, 31.2304, 121.4737),
            CoordTransform.haversineMeters(31.2304, 121.4737, 39.908722, 116.397499),
            1e-6,
        )
        // One degree of latitude at the equator on the 6371 km sphere: 2*pi*R/360
        val oneDegLat = CoordTransform.haversineMeters(0.0, 0.0, 1.0, 0.0)
        assertEquals(2.0 * Math.PI * 6_371_000.0 / 360.0, oneDegLat, 1e-6)
        // 1e-5 degree of latitude is about 1.11 m
        assertEquals(1.11195, CoordTransform.haversineMeters(31.2304, 121.4737, 31.23041, 121.4737), 0.001)
        // Same as TrackCodec.haversine
        assertEquals(
            CoordTransform.haversineMeters(31.2304, 121.4737, 31.2404, 121.4837),
            TrackCodec.haversine(31.2304, 121.4737, 31.2404, 121.4837),
            0.0,
        )
        assertEquals(
            CoordTransform.haversineMeters(31.2304, 121.4737, 31.2404, 121.4837),
            TrackCodec.haversineMeters(31.2304, 121.4737, 31.2404, 121.4837),
            0.0,
        )
    }

    @Test
    fun webMercatorTileMathMatchesRust() {
        val (fx, fy) = CoordTransform.latLonToTileFractional(31.2304, 121.4737, 15)
        assertEquals(27440.806115555555, fx, 1e-7)
        assertEquals(13389.126851457600, fy, 1e-7)

        val (tx, ty) = CoordTransform.latLonToTile(31.2304, 121.4737, 15)
        assertEquals(27440, tx)
        assertEquals(13389, ty)

        val ll = CoordTransform.tileXyToLatLon(13721.0, 6689.0, 14)
        assertEquals(31.334871033951, ll.lat, 1e-9)
        assertEquals(121.486816406250, ll.lon, 1e-9)

        // Fractional round trip at z15
        val inv = CoordTransform.tileXyToLatLon(fx, fy, 15)
        assertEquals(31.2304, inv.lat, 1e-9)
        assertEquals(121.4737, inv.lon, 1e-9)

        // Mercator latitude clamp
        assertEquals(85.05112878, CoordTransform.clampMercatorLat(90.0), 0.0)
        assertEquals(-85.05112878, CoordTransform.clampMercatorLat(-90.0), 0.0)
        assertEquals(31.2304, CoordTransform.clampMercatorLat(31.2304), 0.0)

        // Longitude 180 clamps to the last tile column; longitude -180 to 0.
        assertEquals(32767, CoordTransform.latLonToTile(0.0, 180.0, 15).first)
        assertEquals(0, CoordTransform.latLonToTile(0.0, -180.0, 15).first)

        // cellAreaKm2AtTileY: Rust `cell_area_km2_at_tile_y(13378, 21, 15)` = 0.000266435173
        assertEquals(0.000266435173, CoordTransform.cellAreaKm2AtTileY(13378L, 21, 15), 1e-12)
        // Equator cell is larger than a high-latitude cell
        assertTrue(CoordTransform.cellAreaKm2AtTileY(16384L, 21, 15) > CoordTransform.cellAreaKm2AtTileY(13378L, 21, 15))
    }

    @Test
    fun tileKeyEncodeDecodeRoundTripAndWrapping() {
        val key = CoordTransform.encodeTileKey(27440, 13389)
        assertEquals((27440L shl 16) or 13389L, key)
        assertEquals(27440 to 13389, CoordTransform.decodeTileKey(key))
        assertEquals(27440 to 13389, CoordTransform.decodeTileKey(key.toInt()))

        // Full 32-bit unsigned range, including keys whose Int bit pattern is negative.
        val maxKey = CoordTransform.encodeTileKey(65535, 65535)
        assertEquals(0xFFFFFFFFL, maxKey)
        assertEquals(65535 to 65535, CoordTransform.decodeTileKey(maxKey))
        assertEquals(65535 to 65535, CoordTransform.decodeTileKey(-1))

        val high = CoordTransform.encodeTileKey(32767, 32767)
        assertEquals(0x7FFF7FFFL, high)
        assertEquals(32767 to 32767, CoordTransform.decodeTileKey(high))
        assertEquals(0 to 0, CoordTransform.decodeTileKey(0L))
        assertEquals(0xABCD to 0x1234, CoordTransform.decodeTileKey(CoordTransform.encodeTileKey(0xABCD, 0x1234)))
    }

    @Test
    fun z15TileKeysAroundMatchesIosRustBridge() {
        val centerKey = CoordTransform.encodeTileKey(27440, 13389)
        assertEquals(listOf(centerKey), CoordTransform.z15TileKeysAround(31.2304, 121.4737, 0))

        val ring = CoordTransform.z15TileKeysAround(31.2304, 121.4737, 1)
        assertEquals(9, ring.size)
        assertEquals(9, ring.toSet().size)
        assertEquals(centerKey, ring[4])
        assertTrue(ring.contains(CoordTransform.encodeTileKey(27439, 13388)))
        assertTrue(ring.contains(CoordTransform.encodeTileKey(27441, 13390)))
        // RustEtlBridge forwards to the same helper
        assertEquals(ring, CoordTransform.z15TileKeysAround(31.2304, 121.4737, 1))

        // radius is clamped to 0..4: 99 -> 4 (9x9 = 81 keys), -3 -> 0 (1 key)
        assertEquals(81, CoordTransform.z15TileKeysAround(31.2304, 121.4737, 99).size)
        assertEquals(1, CoordTransform.z15TileKeysAround(31.2304, 121.4737, -3).size)
        assertEquals(
            ring,
            moe.mgt.traceveil.core.native.RustEtlBridge
                .z15TileKeysAround(31.2304, 121.4737, 1),
        )

        // X wraps around the antimeridian, Y does not wrap.
        val wrapped = CoordTransform.z15TileKeysAround(0.0, 179.999, 1)
        assertEquals(9, wrapped.size)
        assertTrue(wrapped.contains(CoordTransform.encodeTileKey(0, 16384)))
        assertTrue(wrapped.contains(CoordTransform.encodeTileKey(32767, 16384)))
        assertTrue(wrapped.contains(CoordTransform.encodeTileKey(32766, 16383)))

        // At the northern Mercator limit cy == 0, so dy = -1 rows are skipped: 3 * 2 = 6 keys.
        val (_, cy) = CoordTransform.latLonToTile(89.0, 0.0, 15)
        assertEquals(0, cy)
        val pole = CoordTransform.z15TileKeysAround(89.0, 0.0, 1)
        assertEquals(6, pole.size)
        assertTrue(pole.all { CoordTransform.decodeTileKey(it).second in 0..1 })
        // At the southern limit cy == 32767, so dy = +1 rows are skipped: 6 keys.
        val south = CoordTransform.z15TileKeysAround(-89.0, 0.0, 1)
        assertEquals(6, south.size)
        assertTrue(south.all { CoordTransform.decodeTileKey(it).second in 32766..32767 })
    }

    @Test
    fun boundingRegionMatchesIosMath() {
        assertNull(CoordTransform.boundingRegion(emptyList()))
        val single = CoordTransform.boundingRegion(listOf(LatLon(31.2304, 121.4737)))
        assertNotNull(single)
        assertEquals(31.2304, single!!.centerLat, 0.0)
        assertEquals(121.4737, single.centerLon, 0.0)
        assertEquals(0.004, single.latSpan, 0.0)
        assertEquals(0.004, single.lonSpan, 0.0)

        val region =
            CoordTransform.boundingRegion(
                listOf(LatLon(30.0, 120.0), LatLon(32.0, 122.0)),
            )!!
        assertEquals(31.0, region.centerLat, 0.0)
        assertEquals(121.0, region.centerLon, 0.0)
        assertEquals(2.7, region.latSpan, 1e-12)
        assertEquals(2.7, region.lonSpan, 1e-12)

        val padded =
            CoordTransform.boundingRegion(
                listOf(LatLon(30.0, 120.0), LatLon(31.0, 121.0)),
                paddingFactor = 1.5,
            )!!
        assertEquals(1.5, padded.latSpan, 1e-12)
        assertEquals(1.5, padded.lonSpan, 1e-12)

        // Clamps at 140 / 300 degrees
        val huge =
            CoordTransform.boundingRegion(
                listOf(LatLon(-80.0, -170.0), LatLon(80.0, 170.0)),
                paddingFactor = 2.0,
            )!!
        assertEquals(140.0, huge.latSpan, 0.0)
        assertEquals(300.0, huge.lonSpan, 0.0)
    }
}
