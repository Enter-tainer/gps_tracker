package moe.mgt.traceveil.ui.files

import moe.mgt.traceveil.core.cloud.CloudTrackMetadata
import moe.mgt.traceveil.core.cloud.IngestAllResult
import moe.mgt.traceveil.core.track.PreviewCoord
import moe.mgt.traceveil.core.track.StoredTrackCloudRecord
import moe.mgt.traceveil.core.track.StoredTrackRecord
import moe.mgt.traceveil.core.track.TrackStats
import moe.mgt.traceveil.ui.explore.MapStyleChoice
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.UUID

/** Pure JVM tests for the Files screen logic (paths, formatting, projection, cloud keys). */
class FilesLogicTest {
    // ---- downloadedAt normalisation ---------------------------------------------------------

    @Test
    fun downloadedAt_keepsEpochMillisUnchanged() {
        val millis = 1_767_000_000_000L
        assertEquals(millis, normalizeDownloadedAtMillis(millis))
        val line = trackDownloadedLine(record(downloadedAt = millis))
        assertTrue(line.startsWith("下载于 "))
        assertTrue(line.contains(" · 1.5 KB"))
    }

    @Test
    fun downloadedAt_promotesEpochSeconds() {
        val seconds = 1_767_000_000L
        val millis = seconds * 1000L
        assertEquals(millis, normalizeDownloadedAtMillis(seconds))
        // Seconds and the equivalent millis must format to the same label.
        assertEquals(
            trackDownloadedLine(record(downloadedAt = millis)),
            trackDownloadedLine(record(downloadedAt = seconds)),
        )
    }

    @Test
    fun downloadedAt_zeroAndNegativeStayUntouched() {
        assertEquals(0L, normalizeDownloadedAtMillis(0L))
        assertEquals(-5L, normalizeDownloadedAtMillis(-5L))
    }

    // ---- parent directory -------------------------------------------------------------------

    @Test
    fun parentPath_matchesIosDeletingLastPathComponent() {
        assertEquals("/", filesParentPath("/"))
        assertEquals("/", filesParentPath(""))
        assertEquals("/", filesParentPath("///"))
        assertEquals("/", filesParentPath("/logs"))
        assertEquals("/", filesParentPath("/logs/"))
        assertEquals("/", filesParentPath("logs"))
        assertEquals("/logs", filesParentPath("/logs/2026"))
        assertEquals("/logs", filesParentPath("/logs/2026/"))
        assertEquals("/a/b", filesParentPath("/a/b/c"))
        assertEquals("/a", filesParentPath("/a//b"))
        assertEquals("a/b", filesParentPath("a/b/c"))
    }

    // ---- device file classification ---------------------------------------------------------

    @Test
    fun trackFileNames_recogniseGpzAndGpsl0Only() {
        assertTrue(isTrackFileName("TRACK.GPZ"))
        assertTrue(isTrackFileName("track_001.gpz"))
        assertTrue(isTrackFileName("TRACK.GPSL0"))
        assertTrue(isTrackFileName("track_001.gpsl0"))
        assertFalse(isTrackFileName("track.gpx"))
        assertFalse(isTrackFileName("track.gpz.bak"))
        assertFalse(isTrackFileName("gpz"))
        assertFalse(isTrackFileName("LOGS"))
        assertFalse(isTrackFileName(""))
    }

    // ---- message formatting ----------------------------------------------------------------

    @Test
    fun failureMessages_useIosPrefixes() {
        assertEquals("下载失败: 传输已中止", downloadFailureMessage("传输已中止"))
        assertEquals("入库失败: HTTP 500", ingestFailureMessage("HTTP 500"))
        assertEquals("导出失败: 无 Activity", exportFailureMessage("无 Activity"))
        assertEquals("删除失败: boom", deleteFailureMessage("boom"))
    }

    @Test
    fun downloadedMessage_containsTitlePointsAndDistance() {
        val saved = record(name = "TRACK_A.GPZ", stats = stats(pointCount = 42, distanceMeters = 1234.5))
        assertEquals("已保存 TRACK_A（42 点 · 1.23 km）", trackDownloadedMessage(saved))
    }

    @Test
    fun ingestedMessage_usesCloudMetadata() {
        assertEquals("已入库 ride_2026（7 点 · 88 m）", trackIngestedMessage(metadata("ride_2026", 7, 88.0)))
        assertEquals(
            "已入库 big（1200 点 · 12.35 km）",
            trackIngestedMessage(metadata("big", 1200, 12345.0)),
        )
    }

    @Test
    fun batchFeedback_successAndPartialFailureWording() {
        val ok = batchIngestFeedback(IngestAllResult(succeeded = 3, failed = 0, lastError = null))
        assertFalse(ok.isError)
        assertEquals("全部入库完成：成功 3 条轨迹", ok.message)

        val partial = batchIngestFeedback(IngestAllResult(succeeded = 1, failed = 2, lastError = "HTTP 500"))
        assertTrue(partial.isError)
        assertEquals("入库完成：成功 1 条，失败 2 条（HTTP 500）", partial.message)

        val missingDetail = batchIngestFeedback(IngestAllResult(succeeded = 0, failed = 1, lastError = null))
        assertTrue(missingDetail.isError)
        assertEquals("入库完成：成功 0 条，失败 1 条（）", missingDetail.message)
    }

    // ---- cloud bookkeeping -----------------------------------------------------------------

    @Test
    fun pendingCount_countsOnlyRecordsWithoutUploadedTrackId() {
        val tracks =
            listOf(
                record(uploadedTrackId = "cloud-1"),
                record(),
                record(uploadedTrackId = "cloud-2"),
                record(),
            )
        assertEquals(2, pendingLocalCount(tracks))
        assertEquals(0, pendingLocalCount(tracks.filter { it.isUploaded }))
        assertEquals(0, pendingLocalCount(emptyList()))
    }

    @Test
    fun cloudRecordId_isUppercaseUuidMatchingCloudAdapter() {
        val raw = "0f8fad5b-d9cb-469f-a165-70867728950e"
        val rec = record().copy(id = UUID.fromString(raw))
        val key = trackCloudRecordId(rec)
        assertEquals(raw.uppercase(), key)
        assertEquals(key, StoredTrackCloudRecord(rec).id)
        assertNotEquals(raw, key)
    }

    @Test
    fun previewRequiresAtLeastTwoCoordinates() {
        assertFalse(hasPreview(record(previewCoords = emptyList())))
        assertFalse(hasPreview(record(previewCoords = listOf(PreviewCoord(30.0, 120.0)))))
        assertTrue(hasPreview(record(previewCoords = listOf(PreviewCoord(30.0, 120.0), PreviewCoord(30.1, 120.1)))))
    }

    // ---- thumbnail attributions (OpenFreeMap vector styles / Esri satellite) ----------------

    @Test
    fun thumbnailAttributionLines_matchDashboardAndExploreCredits() {
        val normal = listOf("© OpenFreeMap · OpenMapTiles", "© OpenStreetMap contributors")
        for (style in MapStyleChoice.entries.filter { it != MapStyleChoice.SATELLITE }) {
            assertEquals("credits for $style", normal, previewAttributionLines(style))
        }
        assertEquals(
            listOf("© Esri World Imagery · OpenFreeMap", "© OpenStreetMap contributors"),
            previewAttributionLines(MapStyleChoice.SATELLITE),
        )
        // No stale raster-provider credit remains in any variant.
        for (style in MapStyleChoice.entries) {
            val lines = previewAttributionLines(style)
            assertEquals(2, lines.size)
            assertTrue(lines.all { it.isNotBlank() })
            assertTrue(lines.last() == "© OpenStreetMap contributors")
        }
    }

    // ---- mini map projection ---------------------------------------------------------------

    @Test
    fun projection_emptyOrDegenerateInput() {
        assertTrue(projectPreviewCoords(emptyList(), 300f, 122f, 14f).isEmpty())
        assertTrue(projectPreviewCoords(listOf(PreviewCoord(30.0, 120.0)), 300f, 122f, 14f).isEmpty())
        assertTrue(projectPreviewCoords(listOf(PreviewCoord(30.0, 120.0), PreviewCoord(30.1, 120.1)), 0f, 122f, 14f).isEmpty())
        assertTrue(projectPreviewCoords(listOf(PreviewCoord(30.0, 120.0), PreviewCoord(30.1, 120.1)), 300f, 0f, 14f).isEmpty())
    }

    @Test
    fun projection_staysInsidePaddedCanvasAndOrientsNorthUp() {
        val coords =
            listOf(
                PreviewCoord(30.10, 120.10), // north-east
                PreviewCoord(30.00, 120.00), // south-west
                PreviewCoord(30.05, 120.20),
            )
        val width = 300f
        val height = 122f
        val pad = 14f
        val pts = projectPreviewCoords(coords, width, height, pad)
        assertEquals(3, pts.size)
        for (p in pts) {
            assertTrue("x=${p.x} out of bounds", p.x >= pad - 0.01f && p.x <= width - pad + 0.01f)
            assertTrue("y=${p.y} out of bounds", p.y >= pad - 0.01f && p.y <= height - pad + 0.01f)
            assertTrue(p.x.isFinite() && p.y.isFinite())
        }
        // Same longitude, further north => higher on screen (smaller y).
        val north = projectPreviewCoords(listOf(PreviewCoord(30.00, 120.0), PreviewCoord(30.10, 120.0)), width, height, pad)
        assertTrue(north[1].y < north[0].y)
        assertEquals(north[0].x, north[1].x, 0.01f)
        // Same latitude, further east => further right.
        val east = projectPreviewCoords(listOf(PreviewCoord(30.00, 120.0), PreviewCoord(30.00, 120.10)), width, height, pad)
        assertTrue(east[1].x > east[0].x)
        assertEquals(east[0].y, east[1].y, 0.01f)
    }

    @Test
    fun projection_letterboxesAndCentresTheTrack() {
        // Tall narrow extent on a wide canvas: height drives the scale, width is centred.
        val coords = listOf(PreviewCoord(0.0, 0.0), PreviewCoord(0.01, 0.001))
        val pts = projectPreviewCoords(coords, 400f, 100f, 0f)
        assertEquals(2, pts.size)
        val midX = (pts[0].x + pts[1].x) / 2f
        assertEquals(200f, midX, 0.05f)
        // Scale is 100px / 0.01deg => 10px per 0.001deg of longitude at the equator.
        assertEquals(10f, pts[1].x - pts[0].x, 0.05f)
        assertEquals(100f, pts[0].y - pts[1].y, 0.05f)
        assertEquals(100f, pts[0].y, 0.05f)
        assertEquals(0f, pts[1].y, 0.05f)
    }

    @Test
    fun projection_appliesCosineLatitudeAspectCorrection() {
        // At 60°N a degree of longitude spans about half a degree of latitude on the ground.
        val coords = listOf(PreviewCoord(60.0, 10.0), PreviewCoord(60.01, 10.01))
        val pts = projectPreviewCoords(coords, 400f, 400f, 0f)
        val dx = kotlin.math.abs(pts[1].x - pts[0].x)
        val dy = kotlin.math.abs(pts[1].y - pts[0].y)
        assertEquals(0.5f, dx / dy, 0.02f)
    }

    @Test
    fun projection_handlesIdenticalCoordinatesWithoutNaN() {
        val same = listOf(PreviewCoord(31.2, 121.5), PreviewCoord(31.2, 121.5), PreviewCoord(31.2, 121.5))
        val pts = projectPreviewCoords(same, 320f, 122f, 14f)
        assertEquals(3, pts.size)
        for (p in pts) {
            assertTrue(p.x.isFinite() && p.y.isFinite())
            assertEquals(160f, p.x, 0.01f)
            assertEquals(61f, p.y, 0.01f)
        }
    }

    @Test
    fun projection_zeroPaddingIsSupportedAndNonFiniteInputIsRejected() {
        val pts = projectPreviewCoords(listOf(PreviewCoord(1.0, 1.0), PreviewCoord(2.0, 2.0)), 100f, 100f, 0f)
        assertEquals(2, pts.size)
        assertTrue(pts.all { it.x.isFinite() && it.y.isFinite() })
        val bad = projectPreviewCoords(listOf(PreviewCoord(Double.NaN, 1.0), PreviewCoord(2.0, 2.0)), 100f, 100f, 0f)
        assertTrue(bad.isEmpty())
    }

    // ---- fixtures --------------------------------------------------------------------------

    private fun stats(
        pointCount: Int = 42,
        distanceMeters: Double = 1234.5,
        durationSeconds: Long = 3661,
    ) = TrackStats(
        pointCount = pointCount,
        distanceMeters = distanceMeters,
        durationSeconds = durationSeconds,
        elevationGainMeters = 12.0,
        startTimestamp = null,
        endTimestamp = null,
    )

    private fun record(
        name: String = "TRACK_001.GPZ",
        downloadedAt: Long = 1_767_000_000_000L,
        uploadedTrackId: String? = null,
        rawByteCount: Int = 1536,
        previewCoords: List<PreviewCoord> = emptyList(),
        stats: TrackStats = stats(),
        isCompressedSource: Boolean = false,
    ): StoredTrackRecord =
        StoredTrackRecord(
            id = UUID.randomUUID(),
            sourceName = name,
            rawFilename = "raw.gpz",
            gpxFilename = "track.gpx",
            downloadedAt = downloadedAt,
            rawByteCount = rawByteCount,
            isCompressedSource = isCompressedSource,
            stats = stats,
            previewCoords = previewCoords,
            uploadedTrackId = uploadedTrackId,
            uploadedAt = null,
        )

    private fun metadata(
        title: String,
        pointCount: Int,
        distanceM: Double,
    ) = CloudTrackMetadata(
        id = "cloud-$title",
        date = "2026-12-19",
        title = title,
        sourceFile = "$title.gpz",
        pointCount = pointCount,
        distanceM = distanceM,
        durationS = 60,
        elevGainM = 0.0,
        minEle = 0.0,
        maxEle = 0.0,
        startTime = 0L,
        endTime = 60L,
        minLat = 0.0,
        maxLat = 0.0,
        minLon = 0.0,
        maxLon = 0.0,
        r2Key = "d1://track_blobs/$title",
        overviewCoords = emptyList(),
        createdAt = 0L,
    )
}
