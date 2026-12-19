package moe.mgt.traceveil.ui.explore

import moe.mgt.traceveil.core.CoordTransform
import moe.mgt.traceveil.core.GcjCorrectionMode
import moe.mgt.traceveil.core.cloud.CloudRegionHandle
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class GcjDisplayModeTest {
    private val shanghaiLat = 31.2304
    private val shanghaiLon = 121.4737
    private val tokyoLat = 35.681236
    private val tokyoLon = 139.767125

    @Test
    fun autoShiftsInsideChinaButLeavesOutsideRaw() {
        val inside = CoordTransform.displayCoordinate(shanghaiLat, shanghaiLon, GcjCorrectionMode.AUTO)
        assertTrue("AUTO must shift Shanghai", inside.lat != shanghaiLat && inside.lon != shanghaiLon)
        assertEquals(inside, CoordTransform.displayCoordinate(shanghaiLat, shanghaiLon, GcjCorrectionMode.ON))

        val outside = CoordTransform.displayCoordinate(tokyoLat, tokyoLon, GcjCorrectionMode.AUTO)
        assertEquals(tokyoLat, outside.lat, 0.0)
        assertEquals(tokyoLon, outside.lon, 0.0)
        assertFalse(CoordTransform.shouldApplyGcj(tokyoLat, tokyoLon, GcjCorrectionMode.AUTO))
        assertTrue(CoordTransform.shouldApplyGcj(shanghaiLat, shanghaiLon, GcjCorrectionMode.AUTO))
    }

    @Test
    fun forcedOnShiftsOutsideAndOffIsAlwaysIdentity() {
        val forced = CoordTransform.displayCoordinate(tokyoLat, tokyoLon, GcjCorrectionMode.ON)
        assertNotEquals(tokyoLat, forced.lat)
        assertNotEquals(tokyoLon, forced.lon)
        assertEquals(CoordTransform.wgs84ToGcj02(tokyoLat, tokyoLon, ignoreBounds = true), forced)

        val raw = CoordTransform.displayCoordinate(tokyoLat, tokyoLon, GcjCorrectionMode.OFF)
        assertEquals(tokyoLat, raw.lat, 0.0)
        assertEquals(tokyoLon, raw.lon, 0.0)
    }

    @Test
    fun inverseOnlyUnshiftsInsideForAutoAndInvertsForcedOnEverywhere() {
        val shownInside = CoordTransform.displayCoordinate(shanghaiLat, shanghaiLon, GcjCorrectionMode.AUTO)
        val backInside = CoordTransform.wgs84FromDisplayCoordinate(shownInside.lat, shownInside.lon, GcjCorrectionMode.AUTO)
        // Same single-step approximation as iOS/Rust (below ~11 m round-trip error), not iterative.
        assertEquals(CoordTransform.gcj02ToWgs84(shownInside.lat, shownInside.lon), backInside)
        assertTrue(CoordTransform.haversineMeters(shanghaiLat, shanghaiLon, backInside.lat, backInside.lon) < 11.0)

        // Outside China: AUTO taps are raw, ON taps undo the forced offset, OFF taps are raw.
        val rawTokyo = CoordTransform.wgs84FromDisplayCoordinate(tokyoLat, tokyoLon, GcjCorrectionMode.AUTO)
        assertEquals(tokyoLat, rawTokyo.lat, 0.0)
        assertEquals(tokyoLon, rawTokyo.lon, 0.0)
        val offTokyo = CoordTransform.wgs84FromDisplayCoordinate(tokyoLat, tokyoLon, GcjCorrectionMode.OFF)
        assertEquals(tokyoLat, offTokyo.lat, 0.0)
        assertEquals(tokyoLon, offTokyo.lon, 0.0)

        val shownTokyo = CoordTransform.displayCoordinate(tokyoLat, tokyoLon, GcjCorrectionMode.ON)
        val backTokyo = CoordTransform.wgs84FromDisplayCoordinate(shownTokyo.lat, shownTokyo.lon, GcjCorrectionMode.ON)
        // Force-mode inverse is the same single-step approximation, not an iterative solver.
        assertEquals(tokyoLat, backTokyo.lat, 1e-5)
        assertEquals(tokyoLon, backTokyo.lon, 1e-5)
        assertTrue(CoordTransform.haversineMeters(tokyoLat, tokyoLon, backTokyo.lat, backTokyo.lon) < 2.0)
    }

    @Test
    fun nativeVectorRegionsOnlyForOffWhileRasterFlagFollowsNonOff() {
        val handle = object : CloudRegionHandle {
            override fun renderRegionTileRgba(
                mvtData: ByteArray, layerId: Int, tileZ: Int, tileX: Int, tileY: Int,
                mvtZ: Int, mvtX: Int, mvtY: Int, useGcj02: Boolean, shroudAlpha: Int,
                selectedRid: Int, outSize: Int,
            ): ByteArray? = null

            override fun close() = Unit
        }
        for (strategy in listOf(MapOverlayStrategy.REGIONS_ONLY, MapOverlayStrategy.HYBRID)) {
            val off = MapDataSnapshot(strategy = strategy, regionHandle = handle, gcjMode = GcjCorrectionMode.OFF)
            val auto = MapDataSnapshot(strategy = strategy, regionHandle = handle, gcjMode = GcjCorrectionMode.AUTO)
            val on = MapDataSnapshot(strategy = strategy, regionHandle = handle, gcjMode = GcjCorrectionMode.ON)
            assertTrue(off.usesNativeRegionVectors)
            assertFalse("AUTO inside China needs the raster fallback", auto.usesNativeRegionVectors)
            assertFalse("forced ON needs the raster fallback", on.usesNativeRegionVectors)
            assertFalse(off.rasterGcjEnabled)
            assertTrue(auto.rasterGcjEnabled)
            assertTrue(on.rasterGcjEnabled)
        }
        val tracksMode = MapDataSnapshot(
            strategy = MapOverlayStrategy.NONE, regionHandle = handle, gcjMode = GcjCorrectionMode.OFF,
        )
        assertFalse(tracksMode.usesNativeRegionVectors)
    }
}
