package moe.mgt.traceveil.ui.device

import moe.mgt.traceveil.core.ble.ConnectionPhase
import moe.mgt.traceveil.core.ble.DiscoveredTracker
import moe.mgt.traceveil.ui.AppSettings
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Regression tests for the picker auto-dismiss rule: the bottom sheet used to close itself
 * 350 ms after opening whenever the tracker was already connected.
 */
class DevicePickerSheetTest {
    private fun tracker(
        id: String,
        name: String,
        isMgt: Boolean,
        hasRealName: Boolean = true,
        rssi: Int = -60,
    ) = DiscoveredTracker(
        id = id,
        name = name,
        hasRealName = hasRealName,
        isMgtTracker = isMgt,
        rssi = rssi,
        lastSeen = 0L,
    )

    @Test
    fun openingWhileAlreadyConnectedDoesNotDismiss() {
        // previous == null models the sheet's first phase observation on entering composition.
        assertFalse(shouldDismissPickerOnConnect(null, ConnectionPhase.Connected("MGT V2-1234")))
    }

    @Test
    fun firstConnectedObservationAfterNonConnectedPhasesDismisses() {
        val nonConnected =
            listOf(
                ConnectionPhase.Disconnected,
                ConnectionPhase.Scanning,
                ConnectionPhase.Connecting("MGT V2-1234"),
                ConnectionPhase.Handshaking("MGT V2-1234"),
            )
        nonConnected.forEach { previous ->
            assertTrue(
                "expected dismiss for $previous -> Connected",
                shouldDismissPickerOnConnect(previous, ConnectionPhase.Connected("MGT V2-1234")),
            )
        }
    }

    @Test
    fun repeatedConnectedOrLeavingConnectedNeverDismisses() {
        val connected = ConnectionPhase.Connected("MGT V2-1234")
        assertFalse(shouldDismissPickerOnConnect(connected, connected))
        assertFalse(shouldDismissPickerOnConnect(connected, ConnectionPhase.Disconnected))
        assertFalse(shouldDismissPickerOnConnect(connected, ConnectionPhase.Scanning))
        assertFalse(shouldDismissPickerOnConnect(connected, ConnectionPhase.Connecting("MGT V2-1234")))
        assertFalse(shouldDismissPickerOnConnect(null, ConnectionPhase.Scanning))
        assertFalse(shouldDismissPickerOnConnect(null, ConnectionPhase.Disconnected))
    }

    @Test
    fun openingWhileConnectedStaysOpenUntilUserDisconnectsAndReconnects() {
        val connected = ConnectionPhase.Connected("MGT V2-1234")
        var previous: ConnectionPhase? = null

        fun observe(phase: ConnectionPhase): Boolean {
            val dismiss = shouldDismissPickerOnConnect(previous, phase)
            previous = phase
            return dismiss
        }

        // Sheet opens while the tracker is connected: stays open.
        assertFalse(observe(connected))
        // startScanning() leaves the phase Connected while the sheet is showing.
        assertFalse(observe(connected))
        // User taps "断开" inside the sheet: still open, now on the disconnected layout.
        assertFalse(observe(ConnectionPhase.Disconnected))
        // User taps the remembered device / a nearby tracker: connecting states keep it open.
        assertFalse(observe(ConnectionPhase.Connecting("MGT V2-1234")))
        assertFalse(observe(ConnectionPhase.Handshaking("MGT V2-1234")))
        // Connection completes from the sheet: now it dismisses once.
        assertTrue(observe(connected))
        // And a lingering Connected observation cannot dismiss again after another reopen.
        previous = null
        assertFalse(observe(connected))
    }

    // ---- MGT filter + persisted show-all preference -------------------------------------------

    @Test
    fun pickerShowsOnlyMgtTrackersByDefaultAndAllNusWhenEnabled() {
        val mgtOne = tracker("AA:01", "MGT V2-0001", isMgt = true)
        val unnamed = tracker("BB:02", "未命名 NUS 设备 (B02)", isMgt = false, hasRealName = false)
        val traceveil = tracker("CC:03", "Traceveil V1-0002", isMgt = true)
        val other = tracker("DD:04", "OtherSensor", isMgt = false)
        val all = listOf(mgtOne, unnamed, traceveil, other)

        assertEquals(listOf(mgtOne, traceveil), visiblePickerDevices(all, showAllNus = false))
        assertEquals(all, visiblePickerDevices(all, showAllNus = true))
        assertEquals(2, hiddenNonMgtCount(all))
    }

    @Test
    fun hiddenCountAndSubtitleDescribeFilteredDevices() {
        val unnamed = tracker("BB:02", "未命名 NUS 设备 (B02)", isMgt = false, hasRealName = false)
        val mgt = tracker("AA:01", "MGT-0001", isMgt = true)

        assertEquals(0, hiddenNonMgtCount(listOf(mgt)))
        assertEquals(1, hiddenNonMgtCount(listOf(mgt, unnamed)))
        assertEquals(0, hiddenNonMgtCount(emptyList()))

        assertEquals("已隐藏 1 台非 MGT / 未命名设备", pickerNusFilterSubtitle(showAllNus = false, hiddenCount = 1))
        assertEquals("未发现其他 NUS 设备", pickerNusFilterSubtitle(showAllNus = false, hiddenCount = 0))
        assertTrue(pickerNusFilterSubtitle(showAllNus = true, hiddenCount = 3).contains("3 台"))
        assertEquals("正在显示全部 NUS 设备", pickerNusFilterSubtitle(showAllNus = true, hiddenCount = 0))
    }

    @Test
    fun showAllNusPreferenceKeyMatchesIOS() {
        assertEquals("traceveil.picker.showAllNus", AppSettings.KEY_PICKER_SHOW_ALL_NUS)
    }

    // ---- Bluetooth off gate -------------------------------------------------------------------

    @Test
    fun onlyAdapterOnIsUsableForScanning() {
        // BluetoothAdapter.STATE_ON / STATE_OFF / STATE_TURNING_ON / STATE_TURNING_OFF / ERROR.
        assertTrue(bluetoothEnabledFromState(12))
        assertFalse(bluetoothEnabledFromState(10))
        assertFalse(bluetoothEnabledFromState(11))
        assertFalse(bluetoothEnabledFromState(13))
        assertFalse(bluetoothEnabledFromState(14))
        assertFalse(bluetoothEnabledFromState(-1))
    }
}
