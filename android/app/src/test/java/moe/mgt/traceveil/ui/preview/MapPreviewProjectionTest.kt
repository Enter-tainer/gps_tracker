package moe.mgt.traceveil.ui.preview

import moe.mgt.traceveil.core.track.PreviewCoord
import moe.mgt.traceveil.ui.explore.MapStyleChoice
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test
import kotlin.math.abs

class MapPreviewProjectionTest {
    private val shanghai = MapPreviewCamera(31.2304, 121.4737, 15.6)

    @Test
    fun projectionMatchesMapLibreSnapshotProbeAtPixelRatioOne() {
        // Probe on the actual MapLibre 13.8 snapshotter: 600x300 @ pixelRatio 1, zoom 15.6.
        val projection = MapPreviewProjection(shanghai, widthPx = 600, heightPx = 300, density = 1f)
        val center = projection.project(31.2304, 121.4737)
        assertEquals(300f, center.x, 0.02f)
        assertEquals(150f, center.y, 0.02f)
        val north = projection.project(31.2314, 121.4737)
        assertEquals(300f, north.x, 0.02f)
        assertEquals(67.39121f, north.y, 0.05f)
        val east = projection.project(31.2304, 121.4747)
        assertEquals(370.6375f, east.x, 0.05f)
        assertEquals(150f, east.y, 0.02f)
    }

    @Test
    fun projectionMatchesMapLibreSnapshotProbeAtDensityThree() {
        // Probe: Options(328,172).withPixelRatio(3f) -> 984x516 bitmap.
        val projection = MapPreviewProjection(shanghai, widthPx = 984, heightPx = 516, density = 3f)
        val center = projection.project(31.2304, 121.4737)
        assertEquals(492f, center.x, 0.05f)
        assertEquals(258f, center.y, 0.05f)
        val north = projection.project(31.2314, 121.4737)
        assertEquals(10.173647f, north.y, 0.15f)
        val east = projection.project(31.2304, 121.4747)
        assertEquals(703.91254f, east.x, 0.15f)
    }

    @Test
    fun projectionWrapsAcrossAntimeridianAndClampsPoles() {
        val camera = MapPreviewCamera(0.0, 179.999, 12.0)
        val projection = MapPreviewProjection(camera, widthPx = 600, heightPx = 300, density = 1f)
        val east = projection.project(0.0, -179.999)
        assertTrue("expected wrapped point just right of centre, x=${east.x}", east.x > 300f && east.x < 320f)
        val pole = projection.project(90.0, 179.999)
        assertTrue(pole.x.isFinite() && pole.y.isFinite())
    }

    @Test
    fun fitCameraKeepsRealTrackInsidePaddedViewport() {
        val coords =
            listOf(
                PreviewCoord(31.2304, 121.4737),
                PreviewCoord(31.2320, 121.4755),
                PreviewCoord(31.2285, 121.4770),
                PreviewCoord(31.2310, 121.4800),
            )
        val camera = requireNotNull(fitPreviewCamera(coords, widthPx = 984, heightPx = 366, density = 3f))
        val projection = MapPreviewProjection(camera, widthPx = 984, heightPx = 366, density = 3f)
        for (c in coords) {
            val p = projection.project(c.lat, c.lon)
            assertTrue("x out of bounds: ${p.x}", p.x >= 0f && p.x <= 984f)
            assertTrue("y out of bounds: ${p.y}", p.y >= 0f && p.y <= 366f)
            // 1.48x padding leaves a visible margin; the track must not touch the edges.
            assertTrue(p.x > 20f && p.x < 964f)
            assertTrue(p.y > 8f && p.y < 358f)
        }
        // Deterministic + quantised so equal inputs share disk cache entries.
        assertEquals(camera, fitPreviewCamera(coords, 984, 366, 3f))
        assertEquals(camera.latitude, (camera.latitude * 10_000.0).toLong() / 10_000.0, 1e-9)
        assertEquals(camera.longitude, (camera.longitude * 10_000.0).toLong() / 10_000.0, 1e-9)
    }

    @Test
    fun fitCameraHandlesSinglePointInvalidAndDegenerateInput() {
        assertNull(fitPreviewCamera(emptyList(), 600, 300, 3f))
        assertNull(fitPreviewCamera(listOf(PreviewCoord(31.0, 121.0)), 0, 300, 3f))
        assertNull(fitPreviewCamera(listOf(PreviewCoord(Double.NaN, 121.0), PreviewCoord(91.0, 121.0)), 600, 300, 3f))
        val single = requireNotNull(fitPreviewCamera(listOf(PreviewCoord(31.2304, 121.4737)), 600, 300, 3f))
        val projection = MapPreviewProjection(single, 600, 300, 3f)
        val p = projection.project(31.2304, 121.4737)
        assertEquals(300f, p.x, 1.5f)
        assertEquals(150f, p.y, 1.5f)
    }

    @Test
    fun cacheKeyDependsOnEveryVisualDimension() {
        val request = MapPreviewRequest(MapStyleChoice.BRIGHT, shanghai, 984, 516, 3f)
        assertEquals("v1|bright|31.2304|121.4737|15.6000|984x516|3.000", mapPreviewCacheKey(request))
        assertTrue(previewRequestIsValid(request))
        assertNotEquals(mapPreviewCacheKey(request), mapPreviewCacheKey(request.copy(style = MapStyleChoice.DARK)))
        assertNotEquals(
            mapPreviewCacheKey(request),
            mapPreviewCacheKey(request.copy(camera = shanghai.copy(latitude = 31.2310))),
        )
        assertNotEquals(mapPreviewCacheKey(request), mapPreviewCacheKey(request.copy(widthPx = 985)))
        assertNotEquals(mapPreviewCacheKey(request), mapPreviewCacheKey(request.copy(density = 2.75f)))
        assertTrue(!previewRequestIsValid(request.copy(widthPx = 0)))
        assertTrue(!previewRequestIsValid(request.copy(density = 0f)))
    }

    @Test
    fun liveCameraStaysStableUntilFixMovesBeyondThreshold() {
        val start = requireNotNull(livePreviewCamera(31.2304, 121.4737, 15.6))
        val stable = updatedLivePreviewCamera(start, 31.23045, 121.47375, 15.6, 984, 516, 3f)
        assertSame(start, stable)
        // ~0.006° north ≈ 670 m is far beyond the 24% viewport threshold (~270 m).
        val recentered = updatedLivePreviewCamera(start, 31.2364, 121.4737, 15.6, 984, 516, 3f)
        assertNotNull(recentered)
        assertNotEquals(start, recentered)
        // Zoom change always recentres with the new zoom.
        val zoomed = updatedLivePreviewCamera(start, 31.2304, 121.4737, 14.6, 984, 516, 3f)
        assertEquals(14.6, zoomed!!.zoom, 1e-6)
        assertEquals(start, updatedLivePreviewCamera(start, Double.NaN, 121.4737, 15.6, 984, 516, 3f))
        assertNull(updatedLivePreviewCamera(null, Double.NaN, 121.4737, 15.6, 984, 516, 3f))
    }

    @Test
    fun epeRadiusUsesRealMetresAndSharedVisibilityWindow() {
        val projection = MapPreviewProjection(shanghai, 984, 516, 3f)
        assertNull(projection.epeRadiusPx(31.2304, 121.4737, 1.0))
        assertNull(projection.epeRadiusPx(31.2304, 121.4737, 1000.0))
        assertNull(projection.epeRadiusPx(31.2304, 121.4737, null))
        val r5 = requireNotNull(projection.epeRadiusPx(31.2304, 121.4737, 5.0))
        val r50 = requireNotNull(projection.epeRadiusPx(31.2304, 121.4737, 50.0))
        assertTrue(r5 > 0f && r5.isFinite())
        assertEquals(10f, r50 / r5, 0.05f)
        // At lat 31.23, zoom 15.6 @ density 3 one metre is ~2.20 px; 50 m is ~110 px.
        assertTrue(abs(r50 - 110f) < 10f)
    }

    @Test
    fun snapshotDpHintsRoundTripPhysicalViewport() {
        assertEquals(328, snapshotDpSize(984, 3f))
        assertEquals(172, snapshotDpSize(516, 3f))
        assertEquals(984 to 516, snapshotBitmapSize(MapPreviewRequest(MapStyleChoice.BRIGHT, shanghai, 984, 516, 3f)))
        assertEquals(1, snapshotDpSize(1, 3f))
    }
}
