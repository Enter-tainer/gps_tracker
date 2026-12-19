package moe.mgt.traceveil.ui.explore

import moe.mgt.traceveil.core.track.GpsPoint
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import kotlin.math.roundToInt

class TrackLineSegmentsTest {
    private fun fix(
        lat: Double,
        lon: Double,
        timestampMs: Long = 0L,
    ): GpsPoint =
        GpsPoint(
            timestamp = timestampMs,
            lat1e7 = (lat * 1e7).roundToInt(),
            lon1e7 = (lon * 1e7).roundToInt(),
            alt1e1 = 0,
        )

    @Test
    fun highSpeedContinuousRunStaysOneSegmentWithEveryFix() {
        // ~1.67 km between fixes every second (> 6000 km/h): speed must never split the line.
        val points = List(1200) { i -> fix(31.0 + i * 0.015, 121.47, i * 1000L) }

        val segments = buildTrackSegments(points)

        assertEquals(1, segments.size)
        assertEquals(1200, segments[0].size)
        assertEquals(31.0, segments[0].first().lat, 1e-7)
        assertEquals(31.0 + 1199 * 0.015, segments[0].last().lat, 1e-7)
    }

    @Test
    fun jumpOverTwoKilometresSplitsIntoTwoSegments() {
        val before = List(10) { i -> fix(31.0 + i * 0.001, 121.47, i * 1000L) }
        // 0.020 deg of latitude is ~2224 m: a real discontinuity, not a continuous leg.
        val after = List(11) { i -> fix(31.029 + i * 0.001, 121.47, 11_000L + i * 1000L) }

        val segments = buildTrackSegments(before + after)

        assertEquals(2, segments.size)
        assertEquals(10, segments[0].size)
        assertEquals(11, segments[1].size)
        assertEquals(31.009, segments[0].last().lat, 1e-6)
        assertEquals(31.029, segments[1].first().lat, 1e-6)
    }

    @Test
    fun normalSizedTrackIsNotDecimated() {
        // 5000 fixes is well beyond the old ~900-point stride yet below the 30k safety cap.
        val points = List(5000) { i -> fix(31.0 + i * 0.0005, 121.47 + (i % 7) * 0.00001, i * 10_000L) }

        val segments = buildTrackSegments(points)

        assertEquals(1, segments.size)
        assertEquals(5000, segments[0].size)
    }

    @Test
    fun hugeTrackIsDecimatedPerRunWithoutBridgingGaps() {
        val firstRun = List(15_005) { i -> fix(31.0 + i * 0.0001, 121.47, i * 10_000L) }
        val secondRun = List(15_005) { i -> fix(33.5 + i * 0.0001, 121.47, (i + 20_000) * 10_000L) }

        val segments = buildTrackSegments(firstRun + secondRun)

        assertEquals(2, segments.size)
        assertTrue(segments.sumOf { it.size } < firstRun.size + secondRun.size)
        assertEquals(31.0, segments[0].first().lat, 1e-6)
        assertEquals(31.0 + 15_004 * 0.0001, segments[0].last().lat, 1e-6)
        assertEquals(33.5, segments[1].first().lat, 1e-6)
        assertEquals(33.5 + 15_004 * 0.0001, segments[1].last().lat, 1e-6)
    }
}
