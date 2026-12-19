package moe.mgt.traceveil.ui.device

import moe.mgt.traceveil.core.ble.ConnectionPhase
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Regression tests for the picker auto-dismiss rule: the bottom sheet used to close itself
 * 350 ms after opening whenever the tracker was already connected.
 */
class DevicePickerSheetTest {

    @Test
    fun openingWhileAlreadyConnectedDoesNotDismiss() {
        // previous == null models the sheet's first phase observation on entering composition.
        assertFalse(shouldDismissPickerOnConnect(null, ConnectionPhase.Connected("MGT V2-1234")))
    }

    @Test
    fun firstConnectedObservationAfterNonConnectedPhasesDismisses() {
        val nonConnected = listOf(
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
}
