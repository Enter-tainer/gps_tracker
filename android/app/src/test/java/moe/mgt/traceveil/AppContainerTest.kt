package moe.mgt.traceveil

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.async
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Pure-JVM tests for the A-GNSS auto-renew reset/cooldown wiring owned by AppContainer.kt
 * (transport reset clears the 6 h attempt cooldown; cancellation is never logged as failure).
 */
class AppContainerTest {
    @Test
    fun attemptCooldownIsSixHoursMeasuredFromAttemptStart() {
        var now = 1_800_000_000_000L
        val tracker = AutoRenewAttemptTracker { now }

        assertTrue("no attempt yet → allowed", tracker.canAttempt())
        assertEquals(0L, tracker.lastAttemptAtMs)

        tracker.markAttempt()
        assertEquals(now, tracker.lastAttemptAtMs)
        assertFalse("immediately after attempt", tracker.canAttempt())

        now += AutoRenewAttemptTracker.ATTEMPT_COOLDOWN_MS - 1
        assertFalse("1 ms before 6 h cooldown elapses", tracker.canAttempt())

        now += 1
        assertTrue("exactly 6 h after attempt start", tracker.canAttempt())

        // The cooldown is measured from attempt start, not completion.
        now += 1_000L
        tracker.markAttempt()
        assertFalse(tracker.canAttempt())
        now += AutoRenewAttemptTracker.ATTEMPT_COOLDOWN_MS
        assertTrue(tracker.canAttempt())
        assertEquals(6 * 60 * 60 * 1000L, AutoRenewAttemptTracker.ATTEMPT_COOLDOWN_MS)
    }

    @Test
    fun oldAutoRenewRunFinallyCannotClobberNewRunStateAfterQuickReconnect() {
        val guard = AutoRenewRunGuard()
        var epoAutoRenewing = false
        var preparingNote: String? = null
        var bleAutoRenewing = false

        fun startRun(): Long {
            val run = guard.beginRun()
            epoAutoRenewing = true
            preparingNote = "检查在线星历更新…"
            bleAutoRenewing = true
            return run
        }

        fun finallyBlock(run: Long) {
            if (guard.isCurrent(run)) {
                epoAutoRenewing = false
                bleAutoRenewing = false
                preparingNote = null
            }
        }

        // Old run is scheduled and marks the UI/running state.
        val oldRun = startRun()
        assertTrue(guard.isCurrent(oldRun))
        assertTrue(epoAutoRenewing)
        assertTrue(bleAutoRenewing)

        // Quick reconnect: AppContainer schedules a new run, superseding the old token first.
        val newRun = startRun()
        assertNotEquals(oldRun, newRun)
        assertFalse("old run must be stale immediately", guard.isCurrent(oldRun))
        assertTrue(guard.isCurrent(newRun))
        // The new run has just published its running state.
        epoAutoRenewing = true
        preparingNote = "检查在线星历更新…"
        bleAutoRenewing = true

        // The cancelled old job's finally executes late: it must not clear the new run's state.
        finallyBlock(oldRun)
        assertTrue("old finally cleared epoAutoRenewing of the new run", epoAutoRenewing)
        assertEquals("检查在线星历更新…", preparingNote)
        assertTrue("old finally cleared ble.agnssAutoRenewing of the new run", bleAutoRenewing)

        // A stale catch path is guarded too: it cannot publish a failure note into the new run.
        if (guard.isCurrent(oldRun)) {
            preparingNote = "自动续期失败: stale"
            epoAutoRenewing = false
        }
        assertEquals("检查在线星历更新…", preparingNote)
        assertTrue(epoAutoRenewing)

        // The current run's own finally still clears its state normally.
        finallyBlock(newRun)
        assertFalse(epoAutoRenewing)
        assertNull(preparingNote)
        assertFalse(bleAutoRenewing)
    }

    @Test
    fun transportResetInvalidatesInFlightRunAndNextRunStartsFresh() {
        val guard = AutoRenewRunGuard()
        val inFlight = guard.beginRun()
        assertTrue(guard.isCurrent(inFlight))

        // handleTransportReset(): invalidate before cancelling; handler clears state itself.
        guard.invalidate()
        assertFalse("invalidated run must be stale", guard.isCurrent(inFlight))
        var running = false
        // Old job's finally is now a no-op...
        if (guard.isCurrent(inFlight)) running = false

        // ...and a fresh run after reconnect gets a new token and works normally.
        val afterReconnect = guard.beginRun()
        assertNotEquals(inFlight, afterReconnect)
        assertFalse(guard.isCurrent(inFlight))
        assertTrue(guard.isCurrent(afterReconnect))
        running = true
        if (guard.isCurrent(inFlight)) running = false
        assertTrue("stale run must not clear a post-reset run", running)
        if (guard.isCurrent(afterReconnect)) running = false
        assertFalse(running)

        // Repeated invalidation is harmless and keeps older tokens stale.
        guard.invalidate()
        guard.invalidate()
        assertFalse(guard.isCurrent(afterReconnect))
        val third = guard.beginRun()
        assertTrue(guard.isCurrent(third))
        assertFalse(guard.isCurrent(afterReconnect))
    }

    @Test
    fun transportResetClearsCooldownAndAllowsImmediateRetry() {
        var now = 1_800_000_000_000L
        val tracker = AutoRenewAttemptTracker { now }
        tracker.markAttempt()
        now += 1_000L
        assertFalse("still cooling down", tracker.canAttempt())

        // Mirrors AppContainer.handleTransportReset() → autoRenewAttempts.reset().
        tracker.reset()
        assertEquals(0L, tracker.lastAttemptAtMs)
        assertTrue("transport reset must allow renewal right after reconnect", tracker.canAttempt())

        // After the reset a new attempt starts a fresh cooldown.
        tracker.markAttempt()
        assertFalse(tracker.canAttempt())
        now += AutoRenewAttemptTracker.ATTEMPT_COOLDOWN_MS - 1
        assertFalse(tracker.canAttempt())
        now += 1
        assertTrue(tracker.canAttempt())

        // Repeated resets are idempotent.
        tracker.reset()
        tracker.reset()
        assertEquals(0L, tracker.lastAttemptAtMs)
        assertTrue(tracker.canAttempt())
    }

    @Test
    fun defaultClockTrackerUsesCurrentTimeAndResets() {
        val before = System.currentTimeMillis()
        val tracker = AutoRenewAttemptTracker()
        assertTrue(tracker.canAttempt())
        tracker.markAttempt()
        val after = System.currentTimeMillis()
        assertTrue(tracker.lastAttemptAtMs in before..after)
        assertFalse(tracker.canAttempt())
        tracker.reset()
        assertTrue(tracker.canAttempt())
    }

    @Test
    fun runCatchingCancellableRethrowsCancellationInsteadOfFailure() {
        val err =
            assertThrows(CancellationException::class.java) {
                runBlocking {
                    runCatchingCancellable<Int> { throw CancellationException("transport reset") }
                }
            }
        assertEquals("transport reset", err.message)

        // Ordinary exceptions still become a Result.failure (same as runCatching for non-cancel errors).
        val failure = runBlocking { runCatchingCancellable<Int> { throw IllegalStateException("boom") } }
        assertTrue(failure.isFailure)
        assertEquals("boom", failure.exceptionOrNull()!!.message)

        val success = runBlocking { runCatchingCancellable { 42 } }
        assertEquals(42, success.getOrThrow())
    }

    @Test
    fun runCatchingCancellablePropagatesSuspendingJobCancellation() {
        val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)
        try {
            val deferred =
                scope.async {
                    runCatchingCancellable {
                        delay(60_000)
                        1
                    }
                }
            // Wait briefly so the block is genuinely suspended inside delay().
            Thread.sleep(50)
            deferred.cancel()
            val thrown =
                assertThrows(CancellationException::class.java) {
                    runBlocking { deferred.await() }
                }
            assertTrue(thrown is CancellationException)
            assertTrue(deferred.isCancelled)
        } finally {
            scope.cancel()
        }
    }
}
