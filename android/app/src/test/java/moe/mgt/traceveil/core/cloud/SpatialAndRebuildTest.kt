package moe.mgt.traceveil.core.cloud

import moe.mgt.traceveil.core.CoordTransform
import moe.mgt.traceveil.core.track.GpsPoint
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.ByteArrayOutputStream

class SpatialAndRebuildTest {
    private fun pt(
        ts: Long,
        lat: Double,
        lon: Double,
    ): GpsPoint =
        GpsPoint(
            timestamp = ts,
            lat1e7 = Math.round(lat * 1e7).toInt(),
            lon1e7 = Math.round(lon * 1e7).toInt(),
            alt1e1 = 100,
        )

    @Test
    fun pointToSegmentDistanceMatchesPerpendicularProjection() {
        val d =
            CoordTransform.pointToSegmentDistanceMeters(
                lat = 31.2305,
                lon = 121.4705,
                lat1 = 31.2300,
                lon1 = 121.4700,
                lat2 = 31.2300,
                lon2 = 121.4710,
            )
        // 0.0005 deg latitude is ~55.66 m
        assertEquals(55.66, d, 1.0)
    }

    @Test
    fun verifyPointSpatialMatchRejectsFarTracksAndComputesClosestDistance() {
        val cand = SpatialQueryMatch(trackId = "t1", matchedPoints = 10, firstTs = 1000L, lastTs = 1010L)
        val track =
            listOf(
                pt(1000L, 31.2300, 121.4700),
                pt(1005L, 31.2300, 121.4720),
            )
        // Point 55m north of midpoint: hits 100m radius via segment interpolation even though endpoints are >100m away
        val hit = verifyPointSpatialMatch(31.2305, 121.4710, 100.0, cand, track)
        assertNotNull(hit)
        assertEquals(55.7, hit!!.minDistanceM!!, 1.5)
        assertEquals(1002L, hit.closestTs)

        val miss = verifyPointSpatialMatch(31.2305, 121.4710, 30.0, cand, track)
        assertNull(miss)
    }

    @Test
    fun verifyBboxSpatialMatchCountsPointsInsideBox() {
        val cand = SpatialQueryMatch(trackId = "t2", matchedPoints = 5, firstTs = 1000L, lastTs = 2000L)
        val track =
            listOf(
                pt(1000L, 31.2000, 121.4000),
                pt(1010L, 31.2300, 121.4700),
                pt(1020L, 31.2310, 121.4710),
                pt(1030L, 31.2900, 121.5200),
            )
        val hit = verifyBboxSpatialMatch(31.225, 121.465, 31.235, 121.475, cand, track)
        assertNotNull(hit)
        assertEquals(2L, hit!!.matchedPoints)
        assertEquals(1010L, hit.firstTs)
        assertEquals(1020L, hit.lastTs)

        val miss = verifyBboxSpatialMatch(30.0, 120.0, 30.1, 120.1, cand, track)
        assertNull(miss)
    }

    @Test
    fun z15TileKeysForPointRadiusCoversCenterTile() {
        val keys = CoordTransform.z15TileKeysForPointRadius(31.2304, 121.4737, 200.0)
        assertTrue(keys.isNotEmpty())
        val (tx, ty) = CoordTransform.latLonToTile(31.2304, 121.4737, 15)
        assertTrue(keys.contains(CoordTransform.encodeTileKey(tx, ty)))
    }

    @Test
    fun parseAllGpsl0BundleRoundTripsMultipleTracks() {
        val out = ByteArrayOutputStream()

        fun writeU16(v: Int) {
            out.write(v and 0xFF)
            out.write((v ushr 8) and 0xFF)
        }

        fun writeU32(v: Int) {
            out.write(v and 0xFF)
            out.write((v ushr 8) and 0xFF)
            out.write((v ushr 16) and 0xFF)
            out.write((v ushr 24) and 0xFF)
        }
        writeU32(2)
        val id1 = "2026-12-19".toByteArray()
        val blob1 = byteArrayOf(1, 2, 3, 4)
        writeU16(id1.size)
        out.write(id1)
        writeU32(blob1.size)
        out.write(blob1)

        val id2 = "2026-12-20".toByteArray()
        val blob2 = byteArrayOf(9, 8, 7)
        writeU16(id2.size)
        out.write(id2)
        writeU32(blob2.size)
        out.write(blob2)

        val parsed = parseAllGpsl0Bundle(out.toByteArray())
        assertEquals(2, parsed.size)
        assertEquals("2026-12-19", parsed[0].trackId)
        assertTrue(parsed[0].gpsl0Bytes.contentEquals(blob1))
        assertEquals("2026-12-20", parsed[1].trackId)
        assertTrue(parsed[1].gpsl0Bytes.contentEquals(blob2))
    }

    @Test
    fun buildRebuildVisitedRegionsRequestProducesValidJson() {
        val reqBytes =
            buildRebuildVisitedRegionsRequest(
                tracks =
                    listOf(
                        RebuildTrackPayload(
                            trackId = "t1",
                            date = "2026-12-20",
                            tiles = listOf(RasterizedTileHeader(tileKey = 12345L, pointCount = 4L, firstTs = 100L, lastTs = 200L)),
                        ),
                    ),
                tileKeyToRid = mapOf(12345L to 99L),
                metaFileData = "{\"rows\":[]}".toByteArray(Charsets.UTF_8),
            )
        val text = reqBytes.toString(Charsets.UTF_8)
        assertTrue(text.contains("\"trackId\":\"t1\""))
        assertTrue(text.contains("\"tileKeyToRid\":[[12345,99]]"))
        assertTrue(text.contains("\"metaFile\":{\"rows\":[]}"))
    }
}
