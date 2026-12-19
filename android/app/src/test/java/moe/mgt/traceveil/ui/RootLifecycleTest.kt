package moe.mgt.traceveil.ui

import androidx.lifecycle.Lifecycle
import org.junit.Assert.assertEquals
import org.junit.Test

/**
 * The root used to fire its foreground work on both ON_START and ON_RESUME and its background
 * work on both ON_PAUSE and ON_STOP, doubling telemetry/EPO side effects on every transition.
 */
class RootLifecycleTest {
    private fun effects(events: List<Lifecycle.Event>) = events.map(::rootLifecycleEffect).filter { it != RootLifecycleEffect.NONE }

    @Test
    fun onlyResumeDrivesForegroundAndOnlyStopDrivesBackground() {
        assertEquals(RootLifecycleEffect.FOREGROUND, rootLifecycleEffect(Lifecycle.Event.ON_RESUME))
        assertEquals(RootLifecycleEffect.BACKGROUND, rootLifecycleEffect(Lifecycle.Event.ON_STOP))
        listOf(
            Lifecycle.Event.ON_CREATE,
            Lifecycle.Event.ON_START,
            Lifecycle.Event.ON_PAUSE,
            Lifecycle.Event.ON_DESTROY,
            Lifecycle.Event.ON_ANY,
        ).forEach { event ->
            assertEquals("unexpected effect for $event", RootLifecycleEffect.NONE, rootLifecycleEffect(event))
        }
    }

    @Test
    fun initialLaunchRunsForegroundWorkExactlyOnce() {
        // Activity launch order: onCreate -> onStart -> onResume.
        val launch = listOf(Lifecycle.Event.ON_CREATE, Lifecycle.Event.ON_START, Lifecycle.Event.ON_RESUME)
        assertEquals(listOf(RootLifecycleEffect.FOREGROUND), effects(launch))
    }

    @Test
    fun backgroundAndReturnEachRunOnce() {
        val cycle =
            listOf(
                Lifecycle.Event.ON_RESUME,
                Lifecycle.Event.ON_PAUSE,
                Lifecycle.Event.ON_STOP,
                Lifecycle.Event.ON_START,
                Lifecycle.Event.ON_RESUME,
                Lifecycle.Event.ON_PAUSE,
                Lifecycle.Event.ON_STOP,
            )
        assertEquals(
            listOf(
                RootLifecycleEffect.FOREGROUND,
                RootLifecycleEffect.BACKGROUND,
                RootLifecycleEffect.FOREGROUND,
                RootLifecycleEffect.BACKGROUND,
            ),
            effects(cycle),
        )
    }
}
