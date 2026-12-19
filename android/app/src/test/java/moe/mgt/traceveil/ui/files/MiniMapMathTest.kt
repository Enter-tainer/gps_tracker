package moe.mgt.traceveil.ui.files

import java.io.File
import kotlin.math.abs
import moe.mgt.traceveil.core.CoordTransform
import moe.mgt.traceveil.core.GcjCorrectionMode
import moe.mgt.traceveil.core.track.PreviewCoord
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder

/**
 * Pure JVM tests for the real map thumbnail pipeline: region padding, GCJ display coordinates,
 * zoom / tile selection, Web-Mercator projection, antimeridian wrapping, cache keys, and the
 * bounded disk tile cache. Android bitmap fetching/composition is verified on the emulator.
 */
class MiniMapMathTest {

    @get:Rule
    val temp = TemporaryFolder()

    // ---- region / display coords -----------------------------------------------------------

    @Test
    fun region_usesPaddingFactorAndMinimumSpanLikeIos() {
        val coords = listOf(PreviewCoord(31.0, 121.0), PreviewCoord(31.01, 121.02))
        val region = miniMapRegion(coords, GcjCorrectionMode.OFF)!!
        assertEquals(31.005, region.centerLat, 1e-9)
        assertEquals(121.01, region.centerLon, 1e-9)
        assertEquals(0.01 * 1.48, region.latSpan, 1e-9)
        assertEquals(0.02 * 1.48, region.lonSpan, 1e-9)

        val tiny = miniMapRegion(
            listOf(PreviewCoord(30.0, 120.0), PreviewCoord(30.0001, 120.0001)),
            GcjCorrectionMode.OFF,
        )!!
        assertEquals(0.004, tiny.latSpan, 1e-12)
        assertEquals(0.004, tiny.lonSpan, 1e-12)

        assertNull(miniMapRegion(emptyList(), GcjCorrectionMode.OFF))
    }

    @Test
    fun displayCoords_applyGcjOnlyWhenModeAsks() {
        val raw = PreviewCoord(31.2304, 121.4737) // Shanghai
        val off = miniMapDisplayCoords(listOf(raw), GcjCorrectionMode.OFF)
        assertEquals(raw.lat, off[0].lat, 0.0)
        assertEquals(raw.lon, off[0].lon, 0.0)

        val on = miniMapDisplayCoords(listOf(raw), GcjCorrectionMode.ON)
        val expected = CoordTransform.displayCoordinate(raw.lat, raw.lon, GcjCorrectionMode.ON)
        assertEquals(expected.lat, on[0].lat, 1e-12)
        assertEquals(expected.lon, on[0].lon, 1e-12)
        assertTrue(abs(on[0].lat - raw.lat) + abs(on[0].lon - raw.lon) > 1e-4)

        // AUTO shifts inside China, leaves a European coordinate untouched.
        val autoInside = miniMapDisplayCoords(listOf(raw), GcjCorrectionMode.AUTO)
        assertTrue(abs(autoInside[0].lat - raw.lat) > 1e-4)
        val zurich = PreviewCoord(47.3769, 8.5417)
        val autoOutside = miniMapDisplayCoords(listOf(zurich), GcjCorrectionMode.AUTO)
        assertEquals(zurich.lat, autoOutside[0].lat, 0.0)
        assertEquals(zurich.lon, autoOutside[0].lon, 0.0)

        // The measured region follows the shifted coordinates.
        val shanghai = listOf(PreviewCoord(31.2304, 121.4737), PreviewCoord(31.24, 121.49))
        val rOff = miniMapRegion(shanghai, GcjCorrectionMode.OFF)!!
        val rOn = miniMapRegion(shanghai, GcjCorrectionMode.ON)!!
        assertNotEquals(rOff.centerLat, rOn.centerLat, 1e-7)
        assertNotEquals(rOff.centerLon, rOn.centerLon, 1e-7)
    }

    // ---- zoom selection --------------------------------------------------------------------

    @Test
    fun zoom_picksPowerOfTwoNearestToFit() {
        // .004° box at the equator on a 320x120 view: the 120px height limits the fit.
        val region = MiniMapRegion(centerLat = 0.0, centerLon = 0.0, latSpan = 0.004, lonSpan = 0.004)
        assertEquals(15, miniMapZoomFor(region, 320, 120))
        val viewport = miniMapViewport(region, 320, 120)!!
        assertEquals(15, viewport.zoom)
        assertEquals(1.2875, viewport.scale, 0.01)
        assertTrue(viewport.scale in 0.707..1.414)
    }

    @Test
    fun zoom_clampsExtremeRequestsAndInvalidSizes() {
        val tiny = MiniMapRegion(0.0, 0.0, 0.004, 0.004)
        assertEquals(MINI_MAP_MAX_ZOOM, miniMapZoomFor(tiny, 20_000, 20_000))
        val world = MiniMapRegion(0.0, 0.0, 140.0, 300.0)
        assertEquals(MINI_MAP_MIN_ZOOM, miniMapZoomFor(world, 320, 120))
        assertEquals(MINI_MAP_MIN_ZOOM, miniMapZoomFor(tiny, 0, 120))
        assertEquals(MINI_MAP_MIN_ZOOM, miniMapZoomFor(tiny, 320, -3))
        assertNull(miniMapViewport(tiny, 0, 120))
        assertNull(miniMapViewport(tiny, 320, 0))
    }

    // ---- viewport / tile grid --------------------------------------------------------------

    @Test
    fun viewport_coversCanvasWithValidUniqueTiles() {
        val region = MiniMapRegion(30.2465, 120.1445, 0.044, 0.041)
        val viewport = miniMapViewport(region, 782, 320)!!
        assertTrue(viewport.zoom in MINI_MAP_MIN_ZOOM..MINI_MAP_MAX_ZOOM)
        assertEquals(782, viewport.width)
        assertEquals(320, viewport.height)
        assertTrue(viewport.tiles.isNotEmpty())

        val n = 1 shl viewport.zoom
        for (tile in viewport.tiles) {
            assertEquals(viewport.zoom, tile.zoom)
            assertTrue("x=${tile.x}", tile.x in 0 until n)
            assertTrue("y=${tile.y}", tile.y in 0 until n)
            assertTrue(tile.dest.width > 0f && tile.dest.height > 0f)
            // Non-wrapped viewport: tile column equals wrapped x.
            assertEquals(tile.column, tile.x)
            assertEquals(tile.row, tile.y)
        }
        assertEquals(
            viewport.tiles.size,
            viewport.tiles.map { it.column to it.row }.toSet().size,
        )
        // Tiles cover the whole canvas; the outer tiles may start/end up to one tile outside it.
        val minLeft = viewport.tiles.minOf { it.dest.left }
        val maxRight = viewport.tiles.maxOf { it.dest.right }
        val minTop = viewport.tiles.minOf { it.dest.top }
        val maxBottom = viewport.tiles.maxOf { it.dest.bottom }
        val tileView = 256f * viewport.scale.toFloat()
        assertTrue("minLeft=$minLeft", minLeft <= 0.01f && minLeft >= -tileView - 0.5f)
        assertTrue("minTop=$minTop", minTop <= 0.01f && minTop >= -tileView - 0.5f)
        assertTrue("maxRight=$maxRight", maxRight >= 782f - 0.01f && maxRight <= 782f + tileView + 0.5f)
        assertTrue("maxBottom=$maxBottom", maxBottom >= 320f - 0.01f && maxBottom <= 320f + tileView + 0.5f)
        // Every tile is exactly one tile-size times the view scale, placed on a contiguous grid.
        val expectedSize = tileView
        for (tile in viewport.tiles) {
            assertEquals(expectedSize, tile.dest.width, 0.01f)
            assertEquals(expectedSize, tile.dest.height, 0.01f)
            val rightNeighbour = viewport.tiles.firstOrNull { it.column == tile.column + 1 && it.row == tile.row }
            if (rightNeighbour != null) {
                assertEquals(tile.dest.right, rightNeighbour.dest.left, 0.01f)
            }
            val belowNeighbour = viewport.tiles.firstOrNull { it.column == tile.column && it.row == tile.row + 1 }
            if (belowNeighbour != null) {
                assertEquals(tile.dest.bottom, belowNeighbour.dest.top, 0.01f)
            }
        }
        // Tile positions follow the world-pixel origin.
        for (tile in viewport.tiles) {
            val expectedLeft = ((tile.column * 256.0 - viewport.leftWorldPx) * viewport.scale).toFloat()
            val expectedTop = ((tile.row * 256.0 - viewport.topWorldPx) * viewport.scale).toFloat()
            assertEquals(expectedLeft, tile.dest.left, 0.01f)
            assertEquals(expectedTop, tile.dest.top, 0.01f)
        }
    }

    @Test
    fun viewport_tilesWrapXAcrossAntimeridian() {
        val region = MiniMapRegion(centerLat = 0.0, centerLon = 179.995, latSpan = 0.02, lonSpan = 0.03)
        val viewport = miniMapViewport(region, 782, 320)!!
        val n = 1 shl viewport.zoom
        // Centre sits on the east edge of the world, so the grid wraps from column n-1 to n (x=0).
        assertTrue(viewport.tiles.any { it.column >= n })
        assertTrue(viewport.tiles.any { it.x == 0 })
        assertTrue(viewport.tiles.all { it.x in 0 until n && it.y in 0 until n })
        for (tile in viewport.tiles) {
            assertEquals(Math.floorMod(tile.column, n), tile.x)
            val expectedLeft = ((tile.column * 256.0 - viewport.leftWorldPx) * viewport.scale).toFloat()
            assertEquals(expectedLeft, tile.dest.left, 0.01f)
        }
    }

    // ---- projection ------------------------------------------------------------------------

    @Test
    fun projection_centresRegionAndPlacesPaddedBboxInsideCanvas() {
        val coords = listOf(
            PreviewCoord(30.2300, 120.1350),
            PreviewCoord(30.2600, 120.1550),
            PreviewCoord(30.2450, 120.1300),
        )
        val region = miniMapRegion(coords, GcjCorrectionMode.OFF)!!
        val viewport = miniMapViewport(region, 782, 320)!!
        val center = viewport.project(region.centerLat, region.centerLon)
        assertEquals(391f, center.x, 0.05f)
        assertEquals(160f, center.y, 0.05f)

        // North is up, east is right in Web-Mercator screen space.
        val north = viewport.project(30.26, 120.14)
        val south = viewport.project(30.23, 120.14)
        assertTrue(north.y < south.y)
        val east = viewport.project(30.245, 120.16)
        val west = viewport.project(30.245, 120.12)
        assertTrue(east.x > west.x)

        // The padded region (bbox centre +- 1.48/2 spans) fits inside the thumbnail.
        val halfLat = 0.03 * 1.48 / 2.0
        val halfLon = 0.025 * 1.48 / 2.0
        val corners = listOf(
            viewport.project(region.centerLat + halfLat, region.centerLon - halfLon),
            viewport.project(region.centerLat + halfLat, region.centerLon + halfLon),
            viewport.project(region.centerLat - halfLat, region.centerLon - halfLon),
            viewport.project(region.centerLat - halfLat, region.centerLon + halfLon),
        )
        for (p in corners) {
            assertTrue("x=${p.x}", p.x >= -0.75f && p.x <= 782.75f)
            assertTrue("y=${p.y}", p.y >= -0.75f && p.y <= 320.75f)
        }
        // Track bbox is smaller than the padded box, so it sits inside with visible margin.
        val halfTrackLat = 0.03 / 2.0
        val trackNorth = viewport.project(region.centerLat + halfTrackLat, region.centerLon)
        val trackSouth = viewport.project(region.centerLat - halfTrackLat, region.centerLon)
        assertTrue(trackNorth.y > 0f && trackSouth.y < 320f)
        assertTrue(trackNorth.y < center.y && trackSouth.y > center.y)
    }

    @Test
    fun projection_takesShortestLongitudeArcAtAntimeridian() {
        val region = MiniMapRegion(centerLat = 0.0, centerLon = 179.995, latSpan = 0.02, lonSpan = 0.03)
        val viewport = miniMapViewport(region, 782, 320)!!
        val center = viewport.project(0.0, 179.995)
        assertEquals(391f, center.x, 0.05f)
        val slightlyEast = viewport.project(0.0, 179.998)
        val justAcross = viewport.project(0.0, -179.99)
        val furtherWest = viewport.project(0.0, 179.98)
        assertTrue(slightlyEast.x > center.x)
        assertTrue(justAcross.x > center.x) // -179.99° is 0.015° east of the centre
        assertTrue(justAcross.x < 782f)
        assertTrue(furtherWest.x < center.x)
        assertEquals(center.y, justAcross.y, 0.05f)
    }

    @Test
    fun projection_clampsPolarLatitudeInsteadOfProducingInfinity() {
        val region = MiniMapRegion(centerLat = 0.0, centerLon = 0.0, latSpan = 0.02, lonSpan = 0.02)
        val viewport = miniMapViewport(region, 400, 200)!!
        val nearPole = viewport.project(89.9, 0.0)
        assertTrue(nearPole.x.isFinite() && nearPole.y.isFinite())
    }

    // ---- cache keys ------------------------------------------------------------------------

    @Test
    fun thumbnailKey_changesWithEveryRelevantInput() {
        val coords = listOf(PreviewCoord(30.0, 120.0), PreviewCoord(30.01, 120.01))
        val base = miniMapThumbnailKey("id-1", coords, GcjCorrectionMode.OFF, dark = false, width = 782, height = 320)
        assertEquals(
            base,
            miniMapThumbnailKey("id-1", coords.toList(), GcjCorrectionMode.OFF, dark = false, width = 782, height = 320),
        )
        assertNotEquals(base, miniMapThumbnailKey("id-2", coords, GcjCorrectionMode.OFF, false, 782, 320))
        assertNotEquals(
            base,
            miniMapThumbnailKey(
                "id-1",
                listOf(PreviewCoord(30.0, 120.0), PreviewCoord(30.02, 120.02)),
                GcjCorrectionMode.OFF,
                false,
                782,
                320,
            ),
        )
        assertNotEquals(base, miniMapThumbnailKey("id-1", coords, GcjCorrectionMode.ON, false, 782, 320))
        assertNotEquals(base, miniMapThumbnailKey("id-1", coords, GcjCorrectionMode.AUTO, false, 782, 320))
        assertNotEquals(base, miniMapThumbnailKey("id-1", coords, GcjCorrectionMode.OFF, true, 782, 320))
        assertNotEquals(base, miniMapThumbnailKey("id-1", coords, GcjCorrectionMode.OFF, false, 783, 320))
        assertNotEquals(base, miniMapThumbnailKey("id-1", coords, GcjCorrectionMode.OFF, false, 782, 321))
        assertEquals("v1/15/26980/13363", miniMapTileKey(15, 26980, 13363))
        assertNotEquals(miniMapTileKey(15, 26980, 13363), miniMapTileKey(15, 26980, 13364))
        assertNotEquals(miniMapTileKey(15, 26980, 13363), miniMapTileKey(16, 26980, 13363))
        assertNotEquals(miniMapTileKey(15, 26980, 13363), miniMapTileKey(15, 26979, 13363))
    }

    // ---- disk cache ------------------------------------------------------------------------

    @Test
    fun diskCache_writesTilesAtomicallyAndLeavesNoTempFile() {
        val root = temp.newFolder("tiles")
        val target = MiniMapDiskCache.tileFile(root, 15, 26980, 13363)
        assertEquals(
            File(File(File(root, "15"), "26980"), "13363.png").canonicalPath,
            target.canonicalPath,
        )
        val bytes = ByteArray(321) { (it % 251).toByte() }
        assertTrue(MiniMapDiskCache.writeAtomically(target, bytes))
        assertTrue(target.isFile)
        assertArrayEquals(bytes, target.readBytes())
        assertEquals(listOf("13363.png"), File(File(root, "15"), "26980").list()!!.toList())
    }

    @Test
    fun diskCache_trimsOldestFilesToByteBudgetAndPrunesEmptyDirs() {
        val root = temp.newFolder("tiles-budget")
        val base = 1_700_000_000_000L
        val oldest = MiniMapDiskCache.tileFile(root, 15, 1, 2).also { file ->
            assertTrue(MiniMapDiskCache.writeAtomically(file, ByteArray(100) { 7 }))
            file.setLastModified(base - 5000L)
        }
        val files = (0 until 4).map { index ->
            MiniMapDiskCache.tileFile(root, 15, 1, 10 + index).also { file ->
                assertTrue(MiniMapDiskCache.writeAtomically(file, ByteArray(100) { index.toByte() }))
                file.setLastModified(base + index * 1000L)
            }
        }
        // 5 files * 100 bytes = 500; budget 250 removes the 3 oldest (oldest, files[0], files[1]).
        val removed = MiniMapDiskCache.trim(
            root,
            maxBytes = 250,
            maxAgeMillis = Long.MAX_VALUE,
            now = base + 100_000L,
        )
        assertEquals(3, removed)
        assertFalse(oldest.exists())
        assertFalse(files[0].exists())
        assertFalse(files[1].exists())
        assertTrue(files[2].exists())
        assertTrue(files[3].exists())
        // Nothing left to evict when already under budget.
        assertEquals(
            0,
            MiniMapDiskCache.trim(root, maxBytes = 250, maxAgeMillis = Long.MAX_VALUE, now = base + 100_000L),
        )
    }

    @Test
    fun diskCache_expiresStaleTilesAndRemovesEmptyDirectories() {
        val root = temp.newFolder("tiles-age")
        val base = 1_700_000_000_000L
        val files = (0 until 2).map { index ->
            MiniMapDiskCache.tileFile(root, 14, 3, 20 + index).also { file ->
                assertTrue(MiniMapDiskCache.writeAtomically(file, ByteArray(64)))
                file.setLastModified(base)
            }
        }
        // Fresh enough: kept.
        assertEquals(0, MiniMapDiskCache.trim(root, maxBytes = 1024, maxAgeMillis = 10_000, now = base + 5_000))
        assertTrue(files.all { it.isFile })
        // Older than 10s: both expire and empty zoom/x folders disappear.
        assertEquals(2, MiniMapDiskCache.trim(root, maxBytes = 1024, maxAgeMillis = 10_000, now = base + 20_000))
        assertTrue(files.none { it.exists() })
        assertFalse(File(root, "14").exists())
        assertEquals(0, MiniMapDiskCache.trim(File(root, "missing"), now = base))
    }
}
