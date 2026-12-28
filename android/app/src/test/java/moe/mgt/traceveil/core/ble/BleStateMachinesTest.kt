package moe.mgt.traceveil.core.ble

import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNotSame
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Pure-JVM tests for the BleManager reliability fixes:
 * 1) serialized GATT setup (MTU → CCCD → descriptor write → handshake),
 * 2) download completion holder (early FIN / double completion / cancel cleanup),
 * 3) auto-reconnect gating and bounded backoff policy.
 */
class BleStateMachinesTest {
    // ------------------------------------------------------------ GATT setup

    /** Drive the machine from IDLE to WRITING_CCCD via the happy MTU path. */
    private fun GattSetupMachine.reachCccdPhase() {
        assertEquals(GattSetupMachine.State.IDLE, state)
        assertEquals(GattSetupMachine.Step.Wait, onServicesDiscovered())
        assertEquals(GattSetupMachine.State.REQUESTING_MTU, state)
        assertEquals(GattSetupMachine.Step.Wait, onMtuRequestFinished(true))
        assertEquals(GattSetupMachine.Step.WriteCccd, onMtuResult())
        assertEquals(GattSetupMachine.State.WRITING_CCCD, state)
    }

    private fun GattSetupMachine.reachAwaitingDescriptorWrite() {
        reachCccdPhase()
        assertEquals(GattSetupMachine.Step.Wait, onCccdWriteStarted(true))
        assertEquals(GattSetupMachine.State.AWAITING_DESCRIPTOR_WRITE, state)
    }

    @Test
    fun gattSetupDefaultTimeoutsAreSafeAndBounded() {
        val m = GattSetupMachine()
        assertTrue("MTU timeout should be within 1.2-1.5s, was ${m.mtuTimeoutMs}", m.mtuTimeoutMs in 1_200L..1_500L)
        assertTrue("CCCD timeout should be positive and bounded, was ${m.cccdTimeoutMs}", m.cccdTimeoutMs in 1_000L..5_000L)
        assertEquals(GattSetupMachine.State.IDLE, m.state)
    }

    @Test
    fun gattSetupHappyPathGatesHandshakeOnDescriptorWriteSuccessOnly() {
        val m = GattSetupMachine()

        // Services discovered starts MTU phase; duplicate service callbacks are ignored.
        assertEquals(GattSetupMachine.Step.Wait, m.onServicesDiscovered())
        assertEquals(GattSetupMachine.State.REQUESTING_MTU, m.state)
        assertEquals(GattSetupMachine.Step.Wait, m.onServicesDiscovered())
        assertEquals(GattSetupMachine.State.REQUESTING_MTU, m.state)

        // requestMtu started: wait for callback/timeout (no CCCD yet).
        assertEquals(GattSetupMachine.Step.Wait, m.onMtuRequestFinished(true))
        assertEquals(GattSetupMachine.State.REQUESTING_MTU, m.state)
        assertEquals(GattSetupMachine.Step.Wait, m.onDescriptorWrite(0))
        assertEquals(GattSetupMachine.State.REQUESTING_MTU, m.state)

        // onMtuChanged: proceed to CCCD exactly once.
        assertEquals(GattSetupMachine.Step.WriteCccd, m.onMtuResult())
        assertEquals(GattSetupMachine.State.WRITING_CCCD, m.state)
        assertEquals(GattSetupMachine.Step.Wait, m.onMtuResult())
        assertEquals(GattSetupMachine.State.WRITING_CCCD, m.state)
        assertEquals(GattSetupMachine.Step.Wait, m.onDescriptorWrite(0))
        assertEquals(GattSetupMachine.State.WRITING_CCCD, m.state)

        // writeDescriptor started: now (and only now) waiting for descriptor callback.
        assertEquals(GattSetupMachine.Step.Wait, m.onCccdWriteStarted(true))
        assertEquals(GattSetupMachine.State.AWAITING_DESCRIPTOR_WRITE, m.state)

        // First success triggers handshake; duplicate success/late callbacks are ignored.
        assertEquals(GattSetupMachine.Step.BeginHandshake, m.onDescriptorWrite(0))
        assertEquals(GattSetupMachine.State.HANDSHAKING, m.state)
        assertEquals(GattSetupMachine.Step.Wait, m.onDescriptorWrite(0))
        assertEquals(GattSetupMachine.Step.Wait, m.onMtuResult())
        assertEquals(GattSetupMachine.Step.Wait, m.onMtuTimeout())
        assertEquals(GattSetupMachine.Step.Wait, m.onCccdTimeout())
        assertEquals(GattSetupMachine.Step.Wait, m.onCccdWriteStarted(true))
        assertEquals(GattSetupMachine.State.HANDSHAKING, m.state)
    }

    @Test
    fun gattSetupReturnsBeginHandshakeOnlyFromFirstDescriptorSuccess() {
        val m = GattSetupMachine()
        m.reachAwaitingDescriptorWrite()
        assertEquals(GattSetupMachine.Step.BeginHandshake, m.onDescriptorWrite(0))
        assertEquals(GattSetupMachine.State.HANDSHAKING, m.state)
        assertEquals(GattSetupMachine.Step.Wait, m.onDescriptorWrite(0))
        assertEquals(GattSetupMachine.State.HANDSHAKING, m.state)
    }

    @Test
    fun gattSetupMtuRequestNotStartedProceedsStraightToCccd() {
        val m = GattSetupMachine()
        assertEquals(GattSetupMachine.Step.Wait, m.onServicesDiscovered())
        // requestMtu returned false (or threw): no need to wait for a callback that never comes.
        assertEquals(GattSetupMachine.Step.WriteCccd, m.onMtuRequestFinished(false))
        assertEquals(GattSetupMachine.State.WRITING_CCCD, m.state)
        // A late MTU callback/timeout must not restart or skip the CCCD phase.
        assertEquals(GattSetupMachine.Step.Wait, m.onMtuResult())
        assertEquals(GattSetupMachine.Step.Wait, m.onMtuTimeout())
        assertEquals(GattSetupMachine.State.WRITING_CCCD, m.state)
        assertEquals(GattSetupMachine.Step.Wait, m.onCccdWriteStarted(true))
        assertEquals(GattSetupMachine.Step.BeginHandshake, m.onDescriptorWrite(0))
    }

    @Test
    fun gattSetupMtuTimeoutProceedsWithCurrentMtuAndIgnoresLateCallback() {
        val m = GattSetupMachine(mtuTimeoutMs = 1_300L)
        assertEquals(GattSetupMachine.Step.Wait, m.onServicesDiscovered())
        assertEquals(GattSetupMachine.Step.Wait, m.onMtuRequestFinished(true))
        // Legacy device never invokes onMtuChanged: timeout advances with current MTU.
        assertEquals(GattSetupMachine.Step.WriteCccd, m.onMtuTimeout())
        assertEquals(GattSetupMachine.State.WRITING_CCCD, m.state)
        // Late onMtuChanged after timeout: ignored, does not issue a second WriteCccd.
        assertEquals(GattSetupMachine.Step.Wait, m.onMtuResult())
        assertEquals(GattSetupMachine.State.WRITING_CCCD, m.state)
        assertEquals(GattSetupMachine.Step.Wait, m.onCccdWriteStarted(true))
        assertEquals(GattSetupMachine.Step.BeginHandshake, m.onDescriptorWrite(0))
    }

    @Test
    fun gattSetupMtuTimeoutBeforeServicesIsIgnored() {
        val m = GattSetupMachine()
        assertEquals(GattSetupMachine.Step.Wait, m.onMtuTimeout())
        assertEquals(GattSetupMachine.State.IDLE, m.state)
        assertEquals(GattSetupMachine.Step.Wait, m.onMtuRequestFinished(false))
        assertEquals(GattSetupMachine.State.IDLE, m.state)
        assertEquals(GattSetupMachine.Step.Wait, m.onMtuResult())
        assertEquals(GattSetupMachine.State.IDLE, m.state)
    }

    @Test
    fun gattSetupCccdUnavailableOrNotifyFailureNeverHandshakes() {
        for (reason in listOf("开启 RX 本地通知失败", "RX 特征无 CCCD", "RX 特征不可用")) {
            val m = GattSetupMachine()
            m.reachCccdPhase()
            val step = m.onCccdUnavailable(reason)
            assertTrue("expected Fail for $reason, got $step", step is GattSetupMachine.Step.Fail)
            assertEquals(reason, (step as GattSetupMachine.Step.Fail).reason)
            assertEquals(GattSetupMachine.State.FAILED, m.state)
            // Everything after failure is inert: no handshake can start.
            assertEquals(GattSetupMachine.Step.Wait, m.onCccdWriteStarted(true))
            assertEquals(GattSetupMachine.Step.Wait, m.onDescriptorWrite(0))
            assertEquals(GattSetupMachine.Step.Wait, m.onCccdTimeout())
            assertEquals(GattSetupMachine.State.FAILED, m.state)
        }
    }

    @Test
    fun gattSetupCccdWriteStartFalseFailsAndBlocksLateDescriptorSuccess() {
        val m = GattSetupMachine()
        m.reachCccdPhase()
        val step = m.onCccdWriteStarted(false)
        assertTrue(step is GattSetupMachine.Step.Fail)
        assertEquals("写入 RX CCCD 失败", (step as GattSetupMachine.Step.Fail).reason)
        assertEquals(GattSetupMachine.State.FAILED, m.state)
        assertEquals(GattSetupMachine.Step.Wait, m.onDescriptorWrite(0))
        assertEquals(GattSetupMachine.Step.Wait, m.onCccdWriteStarted(true))
        assertEquals(GattSetupMachine.State.FAILED, m.state)
    }

    @Test
    fun gattSetupDescriptorWriteErrorFailsWithStatusAndIsTerminal() {
        for (status in listOf(1, 133, 257)) {
            val m = GattSetupMachine()
            m.reachAwaitingDescriptorWrite()
            val step = m.onDescriptorWrite(status)
            assertTrue(step is GattSetupMachine.Step.Fail)
            assertEquals("开启 RX 通知失败 (status=$status)", (step as GattSetupMachine.Step.Fail).reason)
            assertEquals(GattSetupMachine.State.FAILED, m.state)
            // A late successful descriptor callback cannot rescue a failed write.
            assertEquals(GattSetupMachine.Step.Wait, m.onDescriptorWrite(0))
            assertEquals(GattSetupMachine.Step.Wait, m.onCccdTimeout())
            assertEquals(GattSetupMachine.State.FAILED, m.state)
        }
    }

    @Test
    fun gattSetupCccdTimeoutFailsAndIgnoresLateDescriptorSuccess() {
        val m = GattSetupMachine()
        m.reachAwaitingDescriptorWrite()
        val step = m.onCccdTimeout()
        assertTrue(step is GattSetupMachine.Step.Fail)
        assertEquals("开启 RX 通知超时", (step as GattSetupMachine.Step.Fail).reason)
        assertEquals(GattSetupMachine.State.FAILED, m.state)
        assertEquals(GattSetupMachine.Step.Wait, m.onDescriptorWrite(0))
        assertEquals(GattSetupMachine.State.FAILED, m.state)
        // CCCD timeout in earlier phases is a no-op.
        val early = GattSetupMachine()
        assertEquals(GattSetupMachine.Step.Wait, early.onCccdTimeout())
        early.reachCccdPhase()
        assertEquals(GattSetupMachine.Step.Wait, early.onCccdTimeout())
        assertEquals(GattSetupMachine.State.WRITING_CCCD, early.state)
    }

    @Test
    fun gattSetupResetAllowsFreshAttemptAndDropsStaleCallbacks() {
        val m = GattSetupMachine()
        m.reachAwaitingDescriptorWrite()
        m.reset()
        assertEquals(GattSetupMachine.State.IDLE, m.state)
        // Stale callbacks from the previous connection do nothing.
        assertEquals(GattSetupMachine.Step.Wait, m.onDescriptorWrite(0))
        assertEquals(GattSetupMachine.Step.Wait, m.onCccdTimeout())
        assertEquals(GattSetupMachine.Step.Wait, m.onMtuTimeout())
        assertEquals(GattSetupMachine.State.IDLE, m.state)

        // A fresh discovery starts a new serialized attempt.
        assertEquals(GattSetupMachine.Step.Wait, m.onServicesDiscovered())
        assertEquals(GattSetupMachine.State.REQUESTING_MTU, m.state)
        assertEquals(GattSetupMachine.Step.WriteCccd, m.onMtuRequestFinished(false))
        assertEquals(GattSetupMachine.Step.Wait, m.onCccdWriteStarted(true))
        assertEquals(GattSetupMachine.Step.BeginHandshake, m.onDescriptorWrite(0))

        // Reset from FAILED also returns to a clean IDLE.
        val failed = GattSetupMachine()
        failed.reachAwaitingDescriptorWrite()
        assertTrue(failed.onDescriptorWrite(133) is GattSetupMachine.Step.Fail)
        failed.reset()
        assertEquals(GattSetupMachine.State.IDLE, failed.state)
        assertEquals(GattSetupMachine.Step.Wait, failed.onServicesDiscovered())
        assertEquals(GattSetupMachine.State.REQUESTING_MTU, failed.state)
    }

    @Test
    fun gattSetupAuthErrorTransitionsToAwaitingBondAndRetriesCccdOnBonded() {
        for (status in listOf(5, 15, 137)) {
            val m = GattSetupMachine()
            m.reachAwaitingDescriptorWrite()
            assertEquals(GattSetupMachine.Step.AwaitBond, m.onDescriptorWrite(status))
            assertEquals(GattSetupMachine.State.AWAITING_BOND, m.state)

            assertEquals(GattSetupMachine.Step.AwaitBond, m.onBondingStarted())
            assertEquals(GattSetupMachine.Step.WriteCccd, m.onBonded())
            assertEquals(GattSetupMachine.State.WRITING_CCCD, m.state)

            assertEquals(GattSetupMachine.Step.Wait, m.onCccdWriteStarted(true))
            assertEquals(GattSetupMachine.Step.BeginHandshake, m.onDescriptorWrite(0))
            assertEquals(GattSetupMachine.State.HANDSHAKING, m.state)
        }
    }

    @Test
    fun gattSetupBondFailureAndTimeoutTerminateCleanly() {
        val m = GattSetupMachine()
        m.reachAwaitingDescriptorWrite()
        assertEquals(GattSetupMachine.Step.AwaitBond, m.onDescriptorWrite(5))
        val fail = m.onBondFailed("配对取消")
        assertTrue(fail is GattSetupMachine.Step.Fail)
        assertEquals(GattSetupMachine.State.FAILED, m.state)

        val m2 = GattSetupMachine()
        m2.reachAwaitingDescriptorWrite()
        assertEquals(GattSetupMachine.Step.AwaitBond, m2.onDescriptorWrite(5))
        val timeout = m2.onCccdTimeout()
        assertTrue(timeout is GattSetupMachine.Step.Fail)
        assertTrue((timeout as GattSetupMachine.Step.Fail).reason.contains("配对超时"))
        assertEquals(GattSetupMachine.State.FAILED, m2.state)
    }

    // ------------------------------------------------------ DownloadCompletion

    @Test
    fun earlyFinAfterOpenResponseIsNotLostBeforeOpenerResumes() {
        val c = DownloadCompletion()
        assertFalse(c.opened.isCompleted)
        assertFalse(c.done.isCompleted)

        // Notification dispatch processes OPEN then DATA/FIN back-to-back while the opener
        // coroutine has not been resumed from `opened.await()` yet.
        c.completeOpen(totalSize = 4_096L, actualFlags = 1)
        c.completeDone(byteArrayOf(10, 20, 30, 40))

        runBlocking {
            // Opener resumes only now; both results must already be available.
            val (size, flags) = c.opened.await()
            assertEquals(4_096L, size)
            assertEquals(1, flags)
            assertArrayEquals(byteArrayOf(10, 20, 30, 40), c.done.await())
        }
    }

    @Test
    fun earlyFinWithZeroLengthBodyCompletesNormally() {
        val c = DownloadCompletion()
        c.completeOpen(0L, 0)
        c.completeDone(ByteArray(0))
        runBlocking {
            assertEquals(0L to 0, c.opened.await())
            assertEquals(0, c.done.await().size)
        }
    }

    @Test
    fun finBeforeOpenFailsOpenSideInsteadOfHangingForever() {
        val c = DownloadCompletion()
        val data = byteArrayOf(9, 8, 7)
        c.completeDone(data)
        assertTrue("open side must be completed", c.opened.isCompleted)
        assertTrue(c.done.isCompleted)
        runBlocking {
            val openError = runCatching { c.opened.await() }.exceptionOrNull()
            assertTrue("expected BleMuxException, got $openError", openError is BleMuxException)
            assertTrue(openError!!.message!!.contains("OPEN"))
            // The received bytes are still preserved for a caller that inspects `done`.
            assertArrayEquals(data, c.done.await())
        }
    }

    @Test
    fun doubleCompletionKeepsFirstResultAndLateFailureIsIgnored() {
        // First OPEN meta wins.
        val c = DownloadCompletion()
        c.completeOpen(10L, 0)
        c.completeOpen(99L, 1)
        runBlocking {
            assertEquals(10L to 0, c.opened.await())
        }

        // First FIN body wins; a second FIN or a late error does not replace it.
        c.completeDone(byteArrayOf(1, 2))
        c.completeDone(byteArrayOf(3, 4, 5))
        c.fail(RuntimeException("late watchdog"))
        runBlocking {
            assertArrayEquals(byteArrayOf(1, 2), c.done.await())
            assertEquals(10L to 0, c.opened.await())
        }

        // First failure wins on both sides; later completions are ignored.
        val failed = DownloadCompletion()
        val first = BleDisconnectedException()
        failed.fail(first)
        failed.fail(RpcException(0x05, 7))
        failed.completeOpen(1L, 0)
        failed.completeDone(byteArrayOf(1))
        runBlocking {
            // await() may surface a stack-trace-recovered copy of the exception; check type/message.
            val openErr = runCatching { failed.opened.await() }.exceptionOrNull()
            val doneErr = runCatching { failed.done.await() }.exceptionOrNull()
            assertTrue(openErr is BleDisconnectedException)
            assertTrue(doneErr is BleDisconnectedException)
            assertEquals("设备已断开连接", doneErr!!.message)
            // Repeated fail() calls are harmless.
            failed.fail(BleAbortedException())
            val afterRepeat = runCatching { failed.done.await() }.exceptionOrNull()
            assertTrue("first failure must win, got $afterRepeat", afterRepeat is BleDisconnectedException)
            assertEquals("设备已断开连接", afterRepeat!!.message)
        }
    }

    @Test
    fun failureAfterOpenKeepsOpenMetaButFailsDone() {
        val c = DownloadCompletion()
        c.completeOpen(500L, 0)
        val aborted = BleAbortedException()
        c.fail(aborted)
        runBlocking {
            // Opener may already be past `opened.await()`; the waiting download fails with abort.
            assertEquals(500L to 0, c.opened.await())
            val err = runCatching { c.done.await() }.exceptionOrNull()
            assertTrue("expected BleAbortedException, got $err", err is BleAbortedException)
            assertEquals("传输已中止", err!!.message)
        }
        // Late FIN after abort must not turn the failure into success.
        c.completeDone(byteArrayOf(1, 2, 3))
        runBlocking {
            val err = runCatching { c.done.await() }.exceptionOrNull()
            assertTrue("late FIN must not replace abort failure, got $err", err is BleAbortedException)
        }
    }

    @Test
    fun watchdogOrTransportFailureBeforeOpenCleansBothStages() {
        val c = DownloadCompletion()
        val timeout = BleTimeoutException("文件下载流超时")
        c.fail(timeout)
        assertTrue(c.opened.isCompleted)
        assertTrue(c.done.isCompleted)
        runBlocking {
            val openErr = runCatching { c.opened.await() }.exceptionOrNull()
            val doneErr = runCatching { c.done.await() }.exceptionOrNull()
            assertTrue("expected BleTimeoutException, got $openErr", openErr is BleTimeoutException)
            assertTrue("expected BleTimeoutException, got $doneErr", doneErr is BleTimeoutException)
            assertEquals("操作超时: 文件下载流超时", doneErr!!.message)
        }
        // Repeated cleanup (disconnect path / abort path) is idempotent.
        c.fail(BleDisconnectedException())
        c.fail(BleAbortedException())
        runBlocking {
            val err = runCatching { c.done.await() }.exceptionOrNull()
            assertTrue("first failure must stay, got $err", err is BleTimeoutException)
        }
    }

    @Test
    fun activeDownloadPreCreatesItsCompletionHolder() {
        val dl = ActiveDownload(7, "track.gpz", 0L)
        val other = ActiveDownload(8, "track2.gpz", 0L)
        assertNotNull(dl.completion)
        assertNotSame(dl.completion, other.completion)
        assertFalse(dl.completion.opened.isCompleted)
        assertFalse(dl.completion.done.isCompleted)

        // Simulate notifications completing before downloadFile resumes after open.
        dl.completion.completeOpen(12L, 1)
        dl.completion.completeDone(ByteArray(12) { it.toByte() })
        runBlocking {
            assertEquals(12L to 1, dl.completion.opened.await())
            assertArrayEquals(ByteArray(12) { it.toByte() }, dl.completion.done.await())
        }
        assertFalse(other.completion.opened.isCompleted)
    }

    // ------------------------------------------------------ AutoReconnectPolicy

    @Test
    fun autoReconnectBackoffIsBoundedAndNeverGivesUp() {
        assertEquals(1_500L, AutoReconnectPolicy.delayForAttempt(0))
        assertEquals(3_000L, AutoReconnectPolicy.delayForAttempt(1))
        assertEquals(6_000L, AutoReconnectPolicy.delayForAttempt(2))
        assertEquals(12_000L, AutoReconnectPolicy.delayForAttempt(3))
        assertEquals(24_000L, AutoReconnectPolicy.delayForAttempt(4))
        assertEquals(30_000L, AutoReconnectPolicy.delayForAttempt(5))
        // Attempts beyond the old 4-try limit still schedule, capped at 30 s forever.
        assertEquals(30_000L, AutoReconnectPolicy.delayForAttempt(6))
        assertEquals(30_000L, AutoReconnectPolicy.delayForAttempt(50))
        assertEquals(30_000L, AutoReconnectPolicy.delayForAttempt(10_000))
        // Defensive clamping for negative attempts.
        assertEquals(1_500L, AutoReconnectPolicy.delayForAttempt(-1))
        // Monotonic non-decreasing and always finite/positive.
        var prev = 0L
        for (i in -3..100) {
            val d = AutoReconnectPolicy.delayForAttempt(i)
            assertTrue(d > 0L)
            assertTrue("delay must not decrease at attempt $i", d >= prev)
            prev = d
        }
    }

    @Test
    fun autoReconnectAllowedOnlyWhenIdleReadyAndNotUserDisconnectedOrScanning() {
        fun allowed(
            autoReconnect: Boolean = true,
            userDisconnected: Boolean = false,
            bluetoothEnabled: Boolean = true,
            connectPermissionGranted: Boolean = true,
            hasRememberedDevice: Boolean = true,
            isScanning: Boolean = false,
            phase: ConnectionPhase = ConnectionPhase.Disconnected,
        ) = AutoReconnectPolicy.shouldSchedule(
            autoReconnect = autoReconnect,
            userDisconnected = userDisconnected,
            bluetoothEnabled = bluetoothEnabled,
            connectPermissionGranted = connectPermissionGranted,
            hasRememberedDevice = hasRememberedDevice,
            isScanning = isScanning,
            phase = phase,
        )

        assertTrue("baseline disconnected/ready state", allowed())

        // Each blocker alone must suppress auto-reconnect.
        assertFalse("autoReconnect preference off", allowed(autoReconnect = false))
        assertFalse("explicit user disconnect", allowed(userDisconnected = true))
        assertFalse("adapter not ready / bluetooth off", allowed(bluetoothEnabled = false))
        assertFalse("BLUETOOTH_CONNECT not granted", allowed(connectPermissionGranted = false))
        assertFalse("no remembered device", allowed(hasRememberedDevice = false))
        assertFalse("picker scan active (flag)", allowed(isScanning = true))
        assertFalse("phase Scanning", allowed(phase = ConnectionPhase.Scanning))
        assertFalse("phase Connecting", allowed(phase = ConnectionPhase.Connecting("Traceveil")))
        assertFalse("phase Handshaking", allowed(phase = ConnectionPhase.Handshaking("Traceveil")))
        assertFalse("phase Connected", allowed(phase = ConnectionPhase.Connected("Traceveil")))

        // Scanning with phase already reset to Disconnected (e.g. brief race) still stands down.
        assertFalse(allowed(isScanning = true, phase = ConnectionPhase.Disconnected))
        // Adapter ready + idle + remembered + auto reconnect + permission → allowed again.
        assertTrue(allowed(userDisconnected = false, bluetoothEnabled = true))
    }
}
