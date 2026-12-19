package moe.mgt.traceveil.ui.gnss

import moe.mgt.traceveil.core.gnss.ConstellationId
import moe.mgt.traceveil.core.gnss.SatRecord
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class GnssSignalLogicTest {
    private fun sat(
        constellation: ConstellationId,
        prn: Int,
        cn0: Int? = null,
        elevation: Double? = null,
        azimuth: Double? = null,
        inUse: Boolean = false,
    ) = SatRecord(
        key = "${constellation.raw}-$prn-L1",
        constellation = constellation,
        prn = prn,
        elevation = elevation,
        azimuth = azimuth,
        cn0 = cn0,
        signalId = "1",
        signalLabel = "L1",
        inUse = inUse,
        seenAt = 0L,
    )

    @Test
    fun cn0Sort_isDescendingWithPrnTieBreakAndNullLast() {
        val sats =
            listOf(
                sat(ConstellationId.GP, 12, cn0 = null),
                sat(ConstellationId.GP, 8, cn0 = 41),
                sat(ConstellationId.GB, 21, cn0 = 41),
                sat(ConstellationId.GA, 3, cn0 = 46),
                sat(ConstellationId.GL, 9, cn0 = 0),
            )

        val ordered = filterAndSortSatellites(sats, null, GnssSatSort.CN0)

        assertEquals(
            listOf("GAL03", "GPS08", "BDS21", "GLO09", "GPS12"),
            ordered.map { satellitePrnLabel(it) },
        )
    }

    @Test
    fun constellationSort_usesWireLexicographicOrderThenStrength() {
        val sats =
            listOf(
                sat(ConstellationId.SB, 120, cn0 = 50),
                sat(ConstellationId.GP, 5, cn0 = 42),
                sat(ConstellationId.GA, 7, cn0 = 39),
                sat(ConstellationId.GB, 20, cn0 = 44),
                sat(ConstellationId.GB, 19, cn0 = 47),
                sat(ConstellationId.GL, 11, cn0 = 40),
            )

        val ordered = filterAndSortSatellites(sats, null, GnssSatSort.CONSTELLATION)

        // raw identifiers sort GA, GB, GL, GP, SB (not enum declaration order).
        assertEquals(
            listOf("GAL07", "BDS19", "BDS20", "GLO11", "GPS05", "SBAS120"),
            ordered.map { satellitePrnLabel(it) },
        )
    }

    @Test
    fun elevationSort_putsUnknownLastAndBreaksTiesByCn0() {
        val sats =
            listOf(
                sat(ConstellationId.GP, 1, cn0 = 45, elevation = null),
                sat(ConstellationId.GP, 2, cn0 = 30, elevation = 55.0),
                sat(ConstellationId.GB, 3, cn0 = 44, elevation = 55.0),
                sat(ConstellationId.GA, 4, cn0 = 47, elevation = 12.0),
            )

        val ordered = filterAndSortSatellites(sats, null, GnssSatSort.ELEVATION)

        assertEquals(
            listOf("BDS03", "GPS02", "GAL04", "GPS01"),
            ordered.map { satellitePrnLabel(it) },
        )
    }

    @Test
    fun constellationFilter_isAppliedBeforeSorting() {
        val sats =
            listOf(
                sat(ConstellationId.GP, 5, cn0 = 42),
                sat(ConstellationId.GB, 20, cn0 = 44),
                sat(ConstellationId.GB, 21, cn0 = 47),
            )

        val ordered = filterAndSortSatellites(sats, ConstellationId.GB, GnssSatSort.CN0)

        assertEquals(listOf("BDS21", "BDS20"), ordered.map { satellitePrnLabel(it) })
    }

    @Test
    fun epeFormatting_matchesMeterAndKilometerThreshold() {
        assertEquals("12.3 m", formatEpe(12.34))
        assertEquals("99.9 m", formatEpe(99.94))
        assertEquals("100.0 m", formatEpe(99.96))
        assertEquals("123 m", formatEpe(123.4))
        assertEquals("--", formatEpe(Double.NaN))
    }

    @Test
    fun epeQuality_boundariesMatchIos() {
        assertEquals("极佳", epeQualityLabel(3.0))
        assertEquals("良好", epeQualityLabel(3.01))
        assertEquals("良好", epeQualityLabel(8.0))
        assertEquals("一般", epeQualityLabel(8.01))
        assertEquals("一般", epeQualityLabel(20.0))
        assertEquals("漂移较大", epeQualityLabel(20.01))
    }

    @Test
    fun baselineDelta_requiresBothSamplesAndSignsPositiveValues() {
        assertNull(baselineDelta(null, 30.0, "dB"))
        assertNull(baselineDelta(31.0, null, "m"))
        assertEquals("Δ +1.2 dB", baselineDelta(31.2, 30.0, "dB"))
        assertEquals("Δ -0.8 m", baselineDelta(7.2, 8.0, "m"))
        assertEquals("Δ +0.0 dB", baselineDelta(30.0, 30.0, "dB"))
    }

    @Test
    fun elevationAndAzimuth_roundAndHandleMissingValues() {
        assertEquals("45°", formatElevation(44.6))
        assertEquals("--", formatElevation(null))
        assertEquals("--", formatElevation(Double.NaN))
        assertEquals("212°", formatAzimuth(212.4))
        assertEquals("--", formatAzimuth(null))
        assertEquals("--", formatDop(Double.POSITIVE_INFINITY))
        assertEquals("1.8", formatDop(1.76))
    }
}
