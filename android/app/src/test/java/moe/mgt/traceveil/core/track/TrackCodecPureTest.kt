package moe.mgt.traceveil.core.track

import moe.mgt.traceveil.core.native.NativeFfi
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.ByteArrayOutputStream
import java.time.Instant
import java.time.ZoneOffset
import java.time.format.DateTimeFormatter
import java.util.Locale

/** Pure-JVM tests for [TrackCodec]; they pass with or without the native library loaded. */
class TrackCodecPureTest {
    private fun samplePoints(
        n: Int,
        t0: Long = 1_710_000_000L,
    ): List<GpsPoint> =
        (0 until n).map { i ->
            val lat = 31.2304 + i * 0.00008
            val lon = 121.4737 + i * 0.00006
            val alt = 15.0 + (i / 4)
            GpsPoint(
                timestamp = t0 + i * 2L,
                lat1e7 = Math.round(lat * 1e7).toInt(),
                lon1e7 = Math.round(lon * 1e7).toInt(),
                alt1e1 = Math.round(alt * 10.0).toInt(),
            )
        }

    // ---- GPZ fixtures ------------------------------------------------------------------------

    private fun concat(vararg parts: ByteArray): ByteArray {
        val out = ByteArrayOutputStream()
        for (p in parts) out.write(p)
        return out.toByteArray()
    }

    private fun u32le(v: Long): ByteArray =
        byteArrayOf(
            (v and 0xFF).toByte(),
            ((v ushr 8) and 0xFF).toByte(),
            ((v ushr 16) and 0xFF).toByte(),
            ((v ushr 24) and 0xFF).toByte(),
        )

    private fun i32le(v: Int): ByteArray = u32le(v.toLong() and 0xFFFFFFFFL)

    private fun varintS32(value: Int): ByteArray {
        val out = ByteArrayOutputStream()
        var u = (value shl 1) xor (value shr 31)
        while ((u and 0x7F.inv()) != 0) {
            out.write((u and 0x7F) or 0x80)
            u = u ushr 7
        }
        out.write(u and 0x7F)
        return out.toByteArray()
    }

    private fun v1Full(
        ts: Long,
        lat1e5: Int,
        lon1e5: Int,
        alt: Int,
    ): ByteArray = concat(byteArrayOf(0xFF.toByte()), u32le(ts), i32le(lat1e5), i32le(lon1e5), i32le(alt))

    private fun v2Full(
        ts: Long,
        lat1e7: Int,
        lon1e7: Int,
        alt: Int,
    ): ByteArray = concat(byteArrayOf(0xFE.toByte()), u32le(ts), i32le(lat1e7), i32le(lon1e7), i32le(alt))

    /** Independent test-side GPZ V2 encoder mirroring the Rust algorithm (full block every 65th point). */
    private fun encodeGpzV2(points: List<GpsPoint>): ByteArray {
        if (points.isEmpty()) return ByteArray(0)
        val out = ByteArrayOutputStream()
        var prev: GpsPoint? = null
        var deltaRun = 0
        for (pt in points) {
            val p = prev
            if (p == null || deltaRun >= 64) {
                out.write(0xFE)
                out.write(u32le(pt.timestamp))
                out.write(i32le(pt.lat1e7))
                out.write(i32le(pt.lon1e7))
                out.write(i32le(pt.alt1e1))
                prev = pt
                deltaRun = 0
                continue
            }
            val dts = (pt.timestamp - p.timestamp).toInt()
            val dlat = pt.lat1e7 - p.lat1e7
            val dlon = pt.lon1e7 - p.lon1e7
            val dalt = pt.alt1e1 - p.alt1e1
            var flags = 0
            if (dts != 0) flags = flags or 0x08
            if (dlat != 0) flags = flags or 0x04
            if (dlon != 0) flags = flags or 0x02
            if (dalt != 0) flags = flags or 0x01
            out.write(0x10 or flags)
            if (dts != 0) out.write(varintS32(dts))
            if (dlat != 0) out.write(varintS32(dlat))
            if (dlon != 0) out.write(varintS32(dlon))
            if (dalt != 0) out.write(varintS32(dalt))
            prev = pt
            deltaRun += 1
        }
        return out.toByteArray()
    }

    @Test
    fun isGpsl0ChecksFirstFiveAsciiBytes() {
        assertTrue(TrackCodec.isGpsl0("GPSL0".toByteArray(Charsets.US_ASCII)))
        assertTrue(TrackCodec.isGpsl0(byteArrayOf(0x47, 0x50, 0x53, 0x4C, 0x30, 0x00, 0x00, 0x00, 0x02)))
        assertFalse(TrackCodec.isGpsl0("GPSL".toByteArray(Charsets.US_ASCII)))
        assertFalse(TrackCodec.isGpsl0("GPSL1".toByteArray(Charsets.US_ASCII)))
        assertFalse(TrackCodec.isGpsl0("gpsl0".toByteArray(Charsets.US_ASCII)))
        assertFalse(TrackCodec.isGpsl0("GPL0".toByteArray(Charsets.US_ASCII))) // legacy dead-code magic is NOT accepted
        assertFalse(TrackCodec.isGpsl0(ByteArray(0)))
        assertFalse(TrackCodec.isGpsl0(byteArrayOf(0xFE.toByte())))
    }

    @Test
    fun decodesV1FullBlockAndDeltas() {
        // V1 stores lat/lon at 1e5: 31.2304 deg -> 3_123_040; decoder widens to 1e7 (x100).
        val v1 = v1Full(1_000L, 3_123_040, 12_147_370, 150)
        val delta =
            concat(
                byteArrayOf(0x0F), // ts, lat, lon, alt present
                varintS32(1), // ts +1
                varintS32(1), // lat +1 (x100 in V1)
                varintS32(-1), // lon -1 (x100)
                varintS32(5), // alt +5
            )
        val repeatDelta = byteArrayOf(0x00) // no fields: duplicate previous point
        val data = concat(v1, delta, repeatDelta)
        val pts = TrackCodec.decodeGpz(data)
        assertEquals(3, pts.size)

        val p0 = pts[0]
        assertEquals(1_000L, p0.timestamp)
        assertEquals(312_304_000, p0.lat1e7) // 3_123_040 * 100
        assertEquals(1_214_737_000, p0.lon1e7)
        assertEquals(150, p0.alt1e1)
        assertEquals(31.2304, p0.latitude, 1e-12)
        assertEquals(121.4737, p0.longitude, 1e-12)
        assertEquals(15.0, p0.altitudeM, 1e-12)

        val p1 = pts[1]
        assertEquals(1_001L, p1.timestamp)
        assertEquals(312_304_100, p1.lat1e7)
        assertEquals(1_214_736_900, p1.lon1e7)
        assertEquals(155, p1.alt1e1)
        assertEquals(p1, pts[2])
    }

    @Test
    fun decodesV2DeltaWithMultiByteVarintsAndMixedV1V2FullBlocks() {
        val ts0 = 2_000L
        // Delta headers are 0x10 | flags: 0x16 = lat+lon, 0x1C = ts+lat.
        val header =
            concat(
                v2Full(ts0, 312_304_000, 1_214_737_000, 150),
                byteArrayOf(0x16), // lat + lon only
                varintS32(64), // 2-byte zigzag: 128 -> 0x80 0x01
                varintS32(-300), // multi-byte negative
                byteArrayOf(0x1C), // ts + lat
                varintS32(10),
                varintS32(200),
            )
        val pts = TrackCodec.decodeGpz(header)
        assertEquals(3, pts.size)
        assertEquals(GpsPoint(2_000L, 312_304_000, 1_214_737_000, 150), pts[0])
        assertEquals(GpsPoint(2_000L, 312_304_064, 1_214_736_700, 150), pts[1])
        assertEquals(GpsPoint(2_010L, 312_304_264, 1_214_736_700, 150), pts[2])

        // V1 full block followed by V2 full block switches cur_ver and uses prev_v2 for deltas.
        val mixed =
            concat(
                v1Full(100L, 3_123_040, 12_147_370, 150),
                v2Full(200L, 312_304_000, 1_214_737_000, 160),
                byteArrayOf(0x19), // 0x10 | (ts + alt)
                varintS32(5),
                varintS32(-10),
            )
        val mixedPts = TrackCodec.decodeGpz(mixed)
        assertEquals(3, mixedPts.size)
        assertEquals(GpsPoint(100L, 312_304_000, 1_214_737_000, 150), mixedPts[0])
        assertEquals(GpsPoint(200L, 312_304_000, 1_214_737_000, 160), mixedPts[1])
        assertEquals(GpsPoint(205L, 312_304_000, 1_214_737_000, 150), mixedPts[2])

        // V2 delta right after a V1 full block (no V2 full block yet) is rejected -> prefix stops.
        val mismatch = concat(v1Full(100L, 3_123_040, 12_147_370, 150), byteArrayOf(0x18), varintS32(1), varintS32(1))
        assertEquals(1, TrackCodec.decodeGpz(mismatch).size)
    }

    @Test
    fun v1MultiplierWrapsLikeRustWrappingMul() {
        // A raw V1 coordinate large enough that * 100 overflows Int32 wraps in Kotlin exactly like Rust wrapping_mul(100).
        val raw = 31_230_400
        val expected = raw * 100
        val data = v1Full(42L, raw, 12_147_370, 0)
        val pts = TrackCodec.decodeGpz(data)
        assertEquals(1, pts.size)
        assertEquals(expected, pts[0].lat1e7)
        assertEquals(1_214_737_000, pts[0].lon1e7)
    }

    @Test
    fun corruptTailIsIgnoredButNoValidBlockThrows() {
        val valid = v2Full(1_000L, 312_304_000, 1_214_737_000, 150)
        // Unknown header after a valid point -> tolerant prefix of 1.
        assertEquals(1, TrackCodec.decodeGpz(concat(valid, byteArrayOf(0x99.toByte(), 1, 2))).size)
        // Truncated full block after a valid point -> prefix of 1.
        assertEquals(1, TrackCodec.decodeGpz(concat(valid, byteArrayOf(0xFE.toByte(), 1, 2, 3))).size)
        // Truncated varint delta after a valid point -> prefix of 1.
        assertEquals(1, TrackCodec.decodeGpz(concat(valid, byteArrayOf(0x18, 0x80.toByte()))).size)
        // First block truncated -> zero points -> explicit error.
        val ex =
            assertThrows(TrackCodecException::class.java) {
                TrackCodec.decodeGpz(byteArrayOf(0xFE.toByte(), 1, 2, 3))
            }
        assertTrue(ex.message!!.contains("GPZ 解码失败"))
        // Non-empty garbage -> error from decodeGpz, [] from decodeGpzOrEmpty.
        val garbage = byteArrayOf(0x01, 0x02, 0x03, 0x04)
        assertThrows(TrackCodecException::class.java) { TrackCodec.decodeGpz(garbage) }
        assertTrue(TrackCodec.decodeGpzOrEmpty(garbage).isEmpty())
        // Delta without any preceding full block -> error.
        assertThrows(TrackCodecException::class.java) { TrackCodec.decodeGpz(byteArrayOf(0x00)) }
        // Empty GPZ -> [].
        assertTrue(TrackCodec.decodeGpz(ByteArray(0)).isEmpty())
        assertTrue(TrackCodec.decodeGpzOrEmpty(ByteArray(0)).isEmpty())
    }

    @Test
    fun v2RoundTripWithReferenceEncoderMatchesRustLayout() {
        val pts = samplePoints(140)
        val encoded = encodeGpzV2(pts)
        // First byte of a V2 stream is a full block (0xFE); points 0, 65, 130 are full blocks.
        assertEquals(0xFE.toByte(), encoded[0])
        val decoded = TrackCodec.decodeGpz(encoded)
        assertEquals(pts, decoded)

        // Every point after the first few is delta-encoded: 140 points stay well under 10 B/point.
        assertTrue("encoded.size=${encoded.size}", encoded.size < pts.size * 10)
        // Prefix-tolerant tail after full valid stream
        val withTail = concat(encoded, byteArrayOf(0xFF.toByte(), 0x00, 0x00))
        assertEquals(pts, TrackCodec.decodeGpz(withTail))
    }

    @Test
    fun decodeTrackRoutesGpsl0OrGpzAndReportsEmptyInput() {
        val pts = samplePoints(10)
        val gpz = encodeGpzV2(pts)
        assertEquals(pts, TrackCodec.decodeTrack(gpz))

        val empty = assertThrows(TrackCodecException::class.java) { TrackCodec.decodeTrack(ByteArray(0)) }
        assertEquals("轨迹文件为空", empty.message)

        // "GPSL0" magic is routed to the GPSL0 decoder, which throws a descriptive error.
        val badGpsl0 = "GPSL0\u0000\u0000\u0000garbage".toByteArray(Charsets.ISO_8859_1)
        val gpsl0Error = assertThrows(TrackCodecException::class.java) { TrackCodec.decodeTrack(badGpsl0) }
        assertTrue("message=${gpsl0Error.message}", gpsl0Error.message!!.startsWith("GPSL0 解码失败"))
        assertNotNull(gpsl0Error.cause)

        // Garbage that does not start with GPSL0 is treated as GPZ and reports a GPZ error.
        val gpzError = assertThrows(TrackCodecException::class.java) { TrackCodec.decodeTrack(byteArrayOf(9, 9, 9, 9)) }
        assertTrue("message=${gpzError.message}", gpzError.message!!.startsWith("GPZ 解码失败"))
    }

    // ---- Stats ---------------------------------------------------------------------------------

    @Test
    fun computeStatsEmptyAndFallbackParity() {
        val empty = TrackCodec.computeStats(emptyList())
        assertEquals(TrackStats(0, 0.0, 0L, 0.0, null, null), empty)

        val pts =
            listOf(
                GpsPoint(1_700_000_000L, 312_304_000, 1_214_737_000, 150),
                GpsPoint(1_700_000_010L, 312_304_800, 1_214_737_600, 160),
            )
        val stats = TrackCodec.computeStats(pts)
        assertEquals(2, stats.pointCount)
        assertEquals(10L, stats.durationSeconds)
        assertEquals(1_700_000_000L, stats.startTimestamp)
        assertEquals(1_700_000_010L, stats.endTimestamp)
        if (NativeFfi.isAvailable()) {
            // Native present: real Rust summary (distance > 0).
            assertTrue("distance=${stats.distanceMeters}", stats.distanceMeters > 0.0)
            val summary =
                moe.mgt.traceveil.core.native.RustEtlBridge
                    .computeSummary(pts)
            assertEquals(summary.distanceM, stats.distanceMeters, 0.0)
            assertEquals(summary.elevGainM, stats.elevationGainMeters, 0.0)
        } else {
            // Swift-compatible fallback when the Rust call is unavailable.
            assertEquals(0.0, stats.distanceMeters, 0.0)
            assertEquals(0.0, stats.elevationGainMeters, 0.0)
        }

        // Out-of-order timestamps: Rust summary uses min/max timestamps (start=100, end=200,
        // duration=100). Without native, the Swift fallback uses first/last (start=200, end=100,
        // duration=0 because last < first).
        val backwards =
            listOf(
                GpsPoint(200L, 312_304_000, 1_214_737_000, 0),
                GpsPoint(100L, 312_304_000, 1_214_737_000, 0),
            )
        val backStats = TrackCodec.computeStats(backwards)
        assertEquals(2, backStats.pointCount)
        if (NativeFfi.isAvailable()) {
            assertEquals(100L, backStats.durationSeconds)
            assertEquals(100L, backStats.startTimestamp)
            assertEquals(200L, backStats.endTimestamp)
        } else {
            assertEquals(0L, backStats.durationSeconds)
            assertEquals(200L, backStats.startTimestamp)
            assertEquals(100L, backStats.endTimestamp)
        }
    }

    // ---- GPX -----------------------------------------------------------------------------------

    @Test
    fun gpxMatchesIosTemplateWithAndroidCreator() {
        val pts =
            listOf(
                GpsPoint(1_714_723_200L, 312_304_000, 1_214_737_000, 150),
                GpsPoint(1_714_723_202L, 312_304_800, 1_214_737_600, -5),
            )
        val expected =
            """
            <?xml version="1.0" encoding="UTF-8" standalone="no" ?>
            <gpx xmlns="http://www.topografix.com/GPX/1/1" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
              xsi:schemaLocation="http://www.topografix.com/GPX/1/1 http://www.topografix.com/GPX/1/1/gpx.xsd"
              version="1.1" creator="Traceveil Android">
              <metadata>
                <name>A &amp; &lt;B&gt; "Q"</name>
                <time>2024-05-03T08:00:00Z</time>
              </metadata>
              <trk>
                <name>A &amp; &lt;B&gt; "Q"</name>
                <trkseg>
                  <trkpt lat="31.2304000" lon="121.4737000">
                    <ele>15.0</ele>
                    <time>2024-05-03T08:00:00Z</time>
                  </trkpt>
                  <trkpt lat="31.2304800" lon="121.4737600">
                    <ele>-0.5</ele>
                    <time>2024-05-03T08:00:02Z</time>
                  </trkpt>
                </trkseg>
              </trk>
            </gpx>
            """.trimIndent() + "\n"
        val actual = TrackCodec.toGpxString(pts, "A & <B> \"Q\"")
        assertEquals(expected, actual)
        // Creator override mirrors iOS exactly.
        assertTrue(TrackCodec.toGpxString(pts, "t", creator = "Traceveil iOS").contains("creator=\"Traceveil iOS\""))
        assertEquals(expected, String(TrackCodec.toGpxBytes(pts, "A & <B> \"Q\""), Charsets.UTF_8))
    }

    @Test
    fun gpxEscapesOnlyAmpersandLessThanGreaterThanInOrder() {
        val gpx = TrackCodec.toGpxString(emptyList(), "a & b < c > d \" e ' f")
        assertTrue(gpx.contains("<name>a &amp; b &lt; c &gt; d \" e ' f</name>"))
        // No double escaping of the entities produced for '&'.
        assertFalse(gpx.contains("&amp;amp;"))
        assertTrue(gpx.contains("<metadata>"))
    }

    @Test
    fun gpxEmptyPointsUsesCurrentUtcTimeAndNoTrackPoints() {
        val before = System.currentTimeMillis() / 1000
        val gpx = TrackCodec.toGpxString(emptyList(), "empty")
        val after = System.currentTimeMillis() / 1000
        val match = Regex("<metadata>\\s*<name>empty</name>\\s*<time>([^<]+)</time>").find(gpx)
        assertNotNull(match)
        val iso = match!!.groupValues[1]
        val fmt = DateTimeFormatter.ofPattern("yyyy-MM-dd'T'HH:mm:ss'Z'", Locale.US).withZone(ZoneOffset.UTC)
        val epoch = Instant.from(fmt.parse(iso)).epochSecond
        assertTrue("metadata time $iso ($epoch) not near now [$before,$after]", epoch in (before - 2)..(after + 2))
        assertFalse(gpx.contains("<trkpt"))
        assertTrue(gpx.contains("<trkseg>\n    </trkseg>"))
        assertTrue(gpx.endsWith("</gpx>\n"))
        assertEquals(iso, Regex("<metadata>.*?<time>([^<]+)</time>", RegexOption.DOT_MATCHES_ALL).find(gpx)!!.groupValues[1])
    }

    @Test
    fun gpxSkipsOutOfRangePointsButKeepsBoundariesAndMetadataFromFirstPoint() {
        val pts =
            listOf(
                GpsPoint(1_714_723_200L, 900_000_001, 1_214_737_000, 0), // lat > 90 -> skip
                GpsPoint(1_714_723_201L, -900_000_001, 1_214_737_000, 0), // lat < -90 -> skip
                GpsPoint(1_714_723_202L, 312_304_000, 1_800_000_001, 0), // lon > 180 -> skip
                GpsPoint(1_714_723_203L, 312_304_000, -1_800_000_001, 0), // lon < -180 -> skip
                GpsPoint(1_714_723_204L, 312_304_000, 1_214_737_000, 150), // valid
                GpsPoint(1_714_723_205L, 900_000_000, -1_800_000_000, 0), // boundary valid (90, -180)
            )
        val gpx = TrackCodec.toGpxString(pts, "bounds")
        assertEquals(2, Regex("<trkpt ").findAll(gpx).count())
        assertTrue(gpx.contains("<trkpt lat=\"31.2304000\" lon=\"121.4737000\">"))
        assertTrue(gpx.contains("<trkpt lat=\"90.0000000\" lon=\"-180.0000000\">"))
        assertFalse(gpx.contains("90.0000001"))
        assertFalse(gpx.contains("180.0000001"))
        // iOS uses points.first timestamp for metadata time even if that point is filtered out.
        assertTrue(gpx.contains("<time>2024-05-03T08:00:00Z</time>"))
    }

    @Test
    fun gpxUsesDotDecimalSeparatorRegardlessOfDefaultLocale() {
        val previous = Locale.getDefault()
        try {
            Locale.setDefault(Locale.GERMANY)
            val gpx =
                TrackCodec.toGpxString(
                    listOf(GpsPoint(1_714_723_200L, -312_304_000, 1_214_737_000, 155)),
                    "locale",
                )
            assertTrue(gpx.contains("<trkpt lat=\"-31.2304000\" lon=\"121.4737000\">"))
            assertTrue(gpx.contains("<ele>15.5</ele>"))
            assertFalse(gpx.contains("31,2304000"))
            assertFalse(gpx.contains("15,5"))
        } finally {
            Locale.setDefault(previous)
        }
    }

    @Test
    fun gpxTimestampsBeyond2038StillFormatAsUnsignedEpochSeconds() {
        // GpsPoint.timestamp is a Long carrying a u32 epoch second; 2100-01-01T00:00:00Z = 4102444800.
        val gpx = TrackCodec.toGpxString(listOf(GpsPoint(4_102_444_800L, 312_304_000, 1_214_737_000, 0)), "future")
        assertTrue(gpx.contains("<time>2100-01-01T00:00:00Z</time>"))
    }
}
