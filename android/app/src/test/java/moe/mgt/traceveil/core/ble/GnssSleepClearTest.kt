package moe.mgt.traceveil.core.ble

import moe.mgt.traceveil.core.gnss.GnssSkyModel
import moe.mgt.traceveil.core.gnss.GnssSkyState
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class GnssSleepClearTest {
    @Test
    fun sleepAndInitializingInvalidateRetainedGnssData() {
        assertTrue(gpsStateClearsGnssData(GpsStateKind.IDLE_OFF))
        assertTrue(gpsStateClearsGnssData(GpsStateKind.INITIALIZING))
        assertFalse(gpsStateClearsGnssData(GpsStateKind.SEARCHING))
        assertFalse(gpsStateClearsGnssData(GpsStateKind.TRACKING_FIXED))
        assertFalse(gpsStateClearsGnssData(GpsStateKind.ANALYZING_STILLNESS))
        assertFalse(gpsStateClearsGnssData(GpsStateKind.AGNSS_PROCESSING))
    }

    @Test
    fun resetAfterLiveFeedReturnsEmptySkyState() {
        val model = GnssSkyModel()
        model.feed("\$GNGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,*47")
        assertTrue(
            model.state.value.rawNmeaLines
                .isNotEmpty(),
        )
        model.reset()
        assertEquals(GnssSkyState(), model.state.value)
    }
}
