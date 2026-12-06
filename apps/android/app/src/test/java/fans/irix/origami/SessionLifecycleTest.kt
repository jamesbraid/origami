package fans.irix.origami

import android.os.PowerManager
import uniffi.origami_ffi.OrigamiMachineState
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class SessionLifecycleTest {
    @Test fun backgroundKeepsRunningUnlessTheUserOptsIn() {
        assertNull(automaticPause(false, true, PowerManager.THERMAL_STATUS_NONE))
        assertEquals(PauseReason.BACKGROUND, automaticPause(true, true, PowerManager.THERMAL_STATUS_NONE))
        assertNull(automaticPause(true, false, PowerManager.THERMAL_STATUS_NONE))
    }

    @Test fun severeHeatWarnsAndCriticalHeatPausesEvenInTheForeground() {
        assertNull(automaticPause(false, false, PowerManager.THERMAL_STATUS_SEVERE))
        assertEquals(PauseReason.THERMAL, automaticPause(false, false, PowerManager.THERMAL_STATUS_CRITICAL))
        assertEquals(PauseReason.THERMAL, automaticPause(true, true, PowerManager.THERMAL_STATUS_EMERGENCY))
    }
    @Test fun visibilityTracksActivitiesIndependentlyAndIdempotently() {
        val visibility = UiVisibility()
        val first = Any()
        val second = Any()
        assertFalse(visibility.hidden)
        visibility.visible(first)
        visibility.visible(first)
        visibility.visible(second)
        visibility.hidden(first)
        visibility.hidden(first)
        assertFalse(visibility.hidden)
        visibility.hidden(second)
        assertTrue(visibility.hidden)
        visibility.visible(second)
        assertFalse(visibility.hidden)
    }

    @Test fun aRecreatedActivityDoesNotLeaveTheGuestHiddenBetweenItsStopAndItsNextStart() {
        val visibility = UiVisibility()
        val old = Any()
        val new = Any()
        visibility.visible(old)
        visibility.replaced(old)
        assertFalse(visibility.hidden)
        visibility.visible(new)
        assertFalse(visibility.hidden)
        visibility.hidden(new)
        assertTrue(visibility.hidden)
    }

    @Test fun aReplacementThatNeverStartsDoesNotKeepTheGuestVisible() {
        val visibility = UiVisibility()
        val old = Any()
        visibility.visible(old)
        visibility.replaced(old)
        visibility.hidden(Any())
        assertTrue(visibility.hidden)
    }

    @Test fun consoleUseCombinesWindowsForTheSameMachine() {
        val uses = ConsoleUses()
        val first = Any()
        val second = Any()
        uses.set(first, ConsoleUse("a", true, false, false, false))
        uses.set(second, ConsoleUse("a", false, true, true, false))
        assertEquals(ConsoleUse("a", true, true, true, false), uses.forMachine("a"))
        uses.remove(first)
        assertEquals(ConsoleUse("a", false, true, true, false), uses.forMachine("a"))
        assertEquals(ConsoleUse("b", false, false, false, false), uses.forMachine("b"))
        uses.remove(second)
        assertEquals(ConsoleUse("a", false, false, false, false), uses.forMachine("a"))
    }

    @Test fun repeatedConsoleUpdatesAreCoalescedPerMachine() {
        val pending = PendingConsoleUpdates()
        assertTrue(pending.schedule("a"))
        assertFalse(pending.schedule("a"))
        assertTrue(pending.schedule("b"))
        pending.complete("a")
        assertTrue(pending.schedule("a"))
        assertFalse(pending.schedule("b"))
    }

    @Test fun cancelledStartWaitsForTerminalOutcomeAndOpensGuestIfRunningWins() {
        assertEquals(StartupResult.WAIT, startupAfterCancellation(OrigamiMachineState.NOT_RUNNING, true, true, false, false))
        assertEquals(StartupResult.OPEN_GUEST, startupAfterCancellation(OrigamiMachineState.RUNNING, true, true, false, false))
        assertEquals(StartupResult.OPEN_GUEST, startupAfterCancellation(OrigamiMachineState.PAUSED, true, true, false, false))
        assertEquals(StartupResult.SHOW_FAILURE, startupAfterCancellation(OrigamiMachineState.NOT_RUNNING, true, true, true, false))
    }

    @Test fun aQueuedStartIgnoresThePreviousRunFailureUntilOwnershipIsReleased() {
        val states = listOf(OrigamiMachineState.NOT_RUNNING, OrigamiMachineState.EXITED)
        for (state in states) {
            assertEquals(StartupResult.WAIT, startupAfterCancellation(state, false, false, false, true, ownedUnstarted = true))
            assertEquals(StartupResult.SHOW_FAILURE, startupAfterCancellation(state, false, false, true, true))
        }
    }

    @Test fun startupStopSupersedesPauseWithoutChangingAnotherMachinesCommand() {
        val sessions = SessionRecords { error("unexpected DNS server") }
        val first = sessions.begin("first", false)!!
        val second = sessions.begin("second", false)!!
        first.startupControl.defer(SessionService.ACTION_PAUSE)
        second.startupControl.defer(SessionService.ACTION_PAUSE)
        first.startupControl.defer(SessionService.ACTION_STOP)
        first.startupControl.defer(SessionService.ACTION_PAUSE)

        assertEquals(SessionService.ACTION_STOP, first.startupControl.take(cancelled = false))
        assertEquals(SessionService.ACTION_PAUSE, second.startupControl.take(cancelled = false))
        assertNull(first.startupControl.take(cancelled = false))
    }

    @Test fun aCancelledStartupDiscardsItsDeferredCommand() {
        val control = DeferredStartupControl()
        control.defer(SessionService.ACTION_STOP)

        assertNull(control.take(cancelled = true))
        assertNull(control.take(cancelled = false))
    }

    @Test fun sessionsHaveIndependentStateAndStableNotificationIds() {
        val sessions = SessionRecords { error("unexpected DNS server") }
        val a = sessions.begin("a", false)!!
        val b = sessions.begin("b", true)!!
        assertNull(sessions.begin("a", true))
        assertTrue(a.notificationId != b.notificationId)
        a.audio.started(a.generation)
        a.userMuted = true
        assertFalse(b.userMuted)
        assertTrue(a.audio.isRunning)
        assertFalse(b.audio.isRunning)
        b.audio.started(b.generation)
        a.audio.focusChanged(a.generation, true)
        b.audio.focusChanged(b.generation, true)
        assertTrue(a.muted)
        assertFalse(b.muted)
        a.userMuted = false
        a.audio.paused(a.generation)
        assertTrue(a.muted)
        assertFalse(b.muted)
        b.audio.focusChanged(b.generation, false)
        assertTrue(b.muted)

        assertTrue(sessions.remove(a))
        assertEquals(listOf(b), sessions.all())
        val retry = sessions.begin("a", true)!!
        assertFalse(sessions.remove(a))
        assertTrue(a.notificationId != retry.notificationId)
        assertFalse(retry.userMuted)
        assertTrue(sessions.remove(b))
        assertEquals(listOf(retry), sessions.all())
        assertTrue(sessions.remove(retry))
        assertTrue(sessions.all().isEmpty())
    }
}
