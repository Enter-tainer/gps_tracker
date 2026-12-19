package moe.mgt.traceveil.core.track

import moe.mgt.traceveil.core.CoordTransform
import moe.mgt.traceveil.core.GcjCorrectionMode
import moe.mgt.traceveil.core.LatLon
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Reference values for WGS-84 -> GCJ-02 and Web Mercator math were produced by compiling
 * `gpsl0/traceveil-etl/src/coord.rs` directly with rustc (same formulas as
 * `ios/Traceveil/Core/CoordTransform.swift` and `frontend/src/utils/coordTransform.ts`).
 */
class CoordTransformTest {
    private val coordEps = 1e-9

    @Test
    fun constantsMatchSharedRustFrontendAndIos() {
        assertEquals(6378245.0, CoordTransform.KRASOVSKY_A, 0.0)
        assertEquals(0.00669342162296594323, CoordTransform.KRASOVSKY_EE, 0.0)
        assertEquals(6_371_000.0, CoordTransform.EARTH_RADIUS_M, 0.0)
        assertEquals(40075.016686, CoordTransform.EARTH_CIRCUMFERENCE_KM, 0.0)
        assertEquals(72.004, CoordTransform.GCJ_MIN_LON, 0.0)
        assertEquals(137.8347, CoordTransform.GCJ_MAX_LON, 0.0)
        assertEquals(0.8293, CoordTransform.GCJ_MIN_LAT, 0.0)
        assertEquals(55.8271, CoordTransform.GCJ_MAX_LAT, 0.0)
        assertEquals(85.05112878, CoordTransform.MERCATOR_MAX_LAT, 0.0)
        assertEquals(Math.PI, CoordTransform.PI, 0.0)
        // Swift literal and Rust `0.006_693_421_622_965_943` must round to the same double.
        assertEquals("0.00669342162296594323".toDouble(), "0.006693421622965943".toDouble(), 0.0)
        assertEquals(CoordTransform.KRASOVSKY_EE, "0.006693421622965943".toDouble(), 0.0)
        assertEquals(CoordTransform.KRASOVSKY_A, "6378245".toDouble(), 0.0)
    }

    @Test
    fun gcjCorrectionModeMatchesIosContract() {
        assertEquals(listOf("auto", "on", "off"), GcjCorrectionMode.entries.map { it.rawValue })
        assertEquals("火星纠偏：自动", GcjCorrectionMode.AUTO.label)
        assertEquals("火星纠偏：开启", GcjCorrectionMode.ON.label)
        assertEquals("原始 WGS-84", GcjCorrectionMode.OFF.label)
        assertEquals("纠偏:自动", GcjCorrectionMode.AUTO.shortLabel)
        assertEquals("纠偏:开", GcjCorrectionMode.ON.shortLabel)
        assertEquals("WGS-84", GcjCorrectionMode.OFF.shortLabel)
        assertEquals(GcjCorrectionMode.ON, GcjCorrectionMode.FORCE_ON)
        assertEquals("traceveil.map.gcjMode", GcjCorrectionMode.STORAGE_KEY)
        assertEquals(GcjCorrectionMode.AUTO, GcjCorrectionMode.DEFAULT)
        assertEquals(GcjCorrectionMode.AUTO, GcjCorrectionMode.fromRawValue("auto"))
        assertEquals(GcjCorrectionMode.ON, GcjCorrectionMode.fromRawValue("on"))
        assertEquals(GcjCorrectionMode.OFF, GcjCorrectionMode.fromRawValue("off"))
        assertEquals(GcjCorrectionMode.AUTO, GcjCorrectionMode.fromRawValue("bogus"))
        assertEquals(GcjCorrectionMode.AUTO, GcjCorrectionMode.fromRawValue(null))
        assertNull(GcjCorrectionMode.fromRawValueOrNull("bogus"))
        assertEquals(GcjCorrectionMode.OFF, GcjCorrectionMode.fromRawValueOrNull("off"))
    }

    @Test
    fun outOfChinaBoundariesAreInclusiveAsInSwiftAndRust() {
        // outside
        assertTrue(CoordTransform.outOfChina(30.0, 72.003))
        assertTrue(CoordTransform.outOfChina(30.0, 137.8348))
        assertTrue(CoordTransform.outOfChina(0.8292, 100.0))
        assertTrue(CoordTransform.outOfChina(55.8272, 100.0))
        assertTrue(CoordTransform.outOfChina(35.681236, 139.767125)) // Tokyo
        assertTrue(CoordTransform.outOfChina(51.5074, -0.1278)) // London
        assertTrue(CoordTransform.outOfChina(40.7128, -74.0060)) // New York
        // boundary values are considered inside
        assertFalse(CoordTransform.outOfChina(30.0, 72.004))
        assertFalse(CoordTransform.outOfChina(30.0, 137.8347))
        assertFalse(CoordTransform.outOfChina(0.8293, 100.0))
        assertFalse(CoordTransform.outOfChina(55.8271, 100.0))
        assertFalse(CoordTransform.outOfChina(39.908722, 116.397499))
        assertFalse(CoordTransform.outOfChina(31.2304, 121.4737))
    }

    @Test
    fun beijingMatchesRustReference() {
        val lat = 39.908722
        val lon = 116.397499
        val g = CoordTransform.wgs84ToGcj02(lat, lon)
        assertEquals(39.910125500078912, g.lat, coordEps)
        assertEquals(116.403742575260495, g.lon, coordEps)

        val offsetM = CoordTransform.haversineMeters(lat, lon, g.lat, g.lon)
        assertEquals(554.930614, offsetM, 0.01)
        assertTrue("offset must be within 200..800 m", offsetM in 200.0..800.0)

        // Single-step approximate inverse (NOT iterative), identical to iOS/Rust.
        val back = CoordTransform.gcj02ToWgs84(g.lat, g.lon)
        assertEquals(39.908721412085974, back.lat, coordEps)
        assertEquals(116.397498658316806, back.lon, coordEps)
        val roundTripError = CoordTransform.haversineMeters(lat, lon, back.lat, back.lon)
        assertTrue("wgs->gcj->wgs error should stay below ~1e-4 deg, got $roundTripError m", roundTripError < 11.0)
        assertEquals(5.9e-7, Math.abs(back.lat - lat), 1.0e-8)
    }

    @Test
    fun shanghaiGuangzhouShenzhenChengduMatchRustReference() {
        val sh = CoordTransform.wgs84ToGcj02(31.2304, 121.4737)
        assertEquals(31.228457737577269, sh.lat, coordEps)
        assertEquals(121.478223059276928, sh.lon, coordEps)
        assertEquals(481.246344, CoordTransform.haversineMeters(31.2304, 121.4737, sh.lat, sh.lon), 0.05)
        val shBack = CoordTransform.gcj02ToWgs84(sh.lat, sh.lon)
        assertEquals(31.230413425892500, shBack.lat, coordEps)
        assertEquals(121.473715155049646, shBack.lon, coordEps)

        val gz = CoordTransform.wgs84ToGcj02(23.1291, 113.2644)
        assertEquals(23.126423339922844, gz.lat, coordEps)
        assertEquals(113.269729592103076, gz.lon, coordEps)
        val gzBack = CoordTransform.gcj02ToWgs84(gz.lat, gz.lon)
        assertEquals(23.129097647123370, gzBack.lat, coordEps)
        assertEquals(113.264396081215011, gzBack.lon, coordEps)

        val sz = CoordTransform.wgs84ToGcj02(22.543096, 114.057865)
        assertEquals(22.540378752292249, sz.lat, coordEps)
        assertEquals(114.062978957399210, sz.lon, coordEps)

        val cd = CoordTransform.wgs84ToGcj02(30.5728, 104.0668)
        assertEquals(30.570346141080414, cd.lat, coordEps)
        assertEquals(104.069305477249216, cd.lon, coordEps)
        assertEquals(363.301996, CoordTransform.haversineMeters(30.5728, 104.0668, cd.lat, cd.lon), 0.05)
    }

    @Test
    fun outsideChinaIsIdentityForAutoButForcedOnShiftsEvenAbroad() {
        val tokyoLat = 35.681236
        val tokyoLon = 139.767125
        // Early return: exact identity outside China.
        assertEquals(tokyoLat, CoordTransform.wgs84ToGcj02(tokyoLat, tokyoLon).lat, 0.0)
        assertEquals(tokyoLon, CoordTransform.wgs84ToGcj02(tokyoLat, tokyoLon).lon, 0.0)
        assertEquals(tokyoLat, CoordTransform.gcj02ToWgs84(tokyoLat, tokyoLon).lat, 0.0)
        assertEquals(tokyoLon, CoordTransform.gcj02ToWgs84(tokyoLat, tokyoLon).lon, 0.0)

        // ignoreBounds=true forces the offset formula everywhere.
        val forced = CoordTransform.wgs84ToGcj02(tokyoLat, tokyoLon, ignoreBounds = true)
        val forcedOffset = CoordTransform.haversineMeters(tokyoLat, tokyoLon, forced.lat, forced.lon)
        assertTrue("forced Tokyo offset should be significant, got $forcedOffset", forcedOffset > 100.0)

        val london = CoordTransform.wgs84ToGcj02(51.5074, -0.1278, ignoreBounds = true)
        assertTrue(CoordTransform.haversineMeters(51.5074, -0.1278, london.lat, london.lon) > 100.0)

        // shouldApplyGcj
        assertFalse(CoordTransform.shouldApplyGcj(tokyoLat, tokyoLon, GcjCorrectionMode.AUTO))
        assertTrue(CoordTransform.shouldApplyGcj(tokyoLat, tokyoLon, GcjCorrectionMode.ON))
        assertFalse(CoordTransform.shouldApplyGcj(tokyoLat, tokyoLon, GcjCorrectionMode.OFF))
        assertTrue(CoordTransform.shouldApplyGcj(31.2304, 121.4737, GcjCorrectionMode.AUTO))
        assertTrue(CoordTransform.shouldApplyGcj(31.2304, 121.4737, GcjCorrectionMode.ON))
        assertFalse(CoordTransform.shouldApplyGcj(31.2304, 121.4737, GcjCorrectionMode.OFF))

        // displayCoordinate
        val off = CoordTransform.displayCoordinate(31.2304, 121.4737, GcjCorrectionMode.OFF)
        assertEquals(31.2304, off.lat, 0.0)
        assertEquals(121.4737, off.lon, 0.0)
        val autoCn = CoordTransform.displayCoordinate(31.2304, 121.4737, GcjCorrectionMode.AUTO)
        assertEquals(shLat(), autoCn.lat, coordEps)
        assertEquals(shLon(), autoCn.lon, coordEps)
        val forceCn = CoordTransform.displayCoordinate(31.2304, 121.4737, GcjCorrectionMode.ON)
        assertEquals(autoCn, forceCn)
        // Tokyo: AUTO stays raw, ON shifts.
        val autoTokyo = CoordTransform.displayCoordinate(tokyoLat, tokyoLon, GcjCorrectionMode.AUTO)
        assertEquals(tokyoLat, autoTokyo.lat, 0.0)
        assertEquals(tokyoLon, autoTokyo.lon, 0.0)
        val onTokyo = CoordTransform.displayCoordinate(tokyoLat, tokyoLon, GcjCorrectionMode.ON)
        assertEquals(forced, onTokyo)
    }

    private fun shLat() = 31.228457737577269
    private fun shLon() = 121.478223059276928

    @Test
    fun boundaryInsideChinaValuesShiftAndMatchRust() {
        // Coordinates exactly on the bounding-box edge are inside -> shifted. Moving out can make
        // the approximate inverse short-circuit, exactly like Rust/Swift.
        val lowLat = CoordTransform.wgs84ToGcj02(0.8293, 100.0)
        assertEquals(0.830185532784289, lowLat.lat, coordEps)
        assertEquals(100.000655548652233, lowLat.lon, coordEps)
        val lowBack = CoordTransform.gcj02ToWgs84(lowLat.lat, lowLat.lon)
        assertEquals(0.829298259177479, lowBack.lat, coordEps)
        assertEquals(99.999998052424885, lowBack.lon, coordEps)

        val highLat = CoordTransform.wgs84ToGcj02(55.8271, 100.0)
        assertEquals(55.828330763295085, highLat.lat, coordEps)
        assertEquals(100.002480621299298, highLat.lon, coordEps)
        // After shifting, lat > 55.8271 so the single-step inverse returns the GCJ input unchanged.
        assertEquals(highLat, CoordTransform.gcj02ToWgs84(highLat.lat, highLat.lon))

        val lowLon = CoordTransform.wgs84ToGcj02(30.0, 72.004)
        assertEquals(29.996900343898336, lowLon.lat, coordEps)
        assertEquals(72.007885971416528, lowLon.lon, coordEps)

        val highLon = CoordTransform.wgs84ToGcj02(30.0, 137.8347)
        assertEquals(29.997672266773240, highLon.lat, coordEps)
        assertEquals(137.839150104431809, highLon.lon, coordEps)
        assertEquals(highLon, CoordTransform.gcj02ToWgs84(highLon.lat, highLon.lon))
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
        assertEquals(ring, moe.mgt.traceveil.core.native.RustEtlBridge.z15TileKeysAround(31.2304, 121.4737, 1))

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

        val region = CoordTransform.boundingRegion(
            listOf(LatLon(30.0, 120.0), LatLon(32.0, 122.0)),
        )!!
        assertEquals(31.0, region.centerLat, 0.0)
        assertEquals(121.0, region.centerLon, 0.0)
        assertEquals(2.7, region.latSpan, 1e-12)
        assertEquals(2.7, region.lonSpan, 1e-12)

        val padded = CoordTransform.boundingRegion(
            listOf(LatLon(30.0, 120.0), LatLon(31.0, 121.0)),
            paddingFactor = 1.5,
        )!!
        assertEquals(1.5, padded.latSpan, 1e-12)
        assertEquals(1.5, padded.lonSpan, 1e-12)

        // Clamps at 140 / 300 degrees
        val huge = CoordTransform.boundingRegion(
            listOf(LatLon(-80.0, -170.0), LatLon(80.0, 170.0)),
            paddingFactor = 2.0,
        )!!
        assertEquals(140.0, huge.latSpan, 0.0)
        assertEquals(300.0, huge.lonSpan, 0.0)
    }
}
