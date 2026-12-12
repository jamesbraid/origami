package fans.irix.origami

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.concurrent.CountDownLatch
import java.util.concurrent.ScheduledThreadPoolExecutor

class SessionStopTest {
    @Test fun failureEnablesForceOnlyForTheCurrentConfirmation() {
        val stop = SessionStopState()
        assertFalse(stop.beginForce(null))
        assertTrue(stop.beginClean())
        assertFalse(stop.beginClean())
        stop.failed("Clean stop is still pending.")
        val confirmation = stop.failure
        assertEquals("Clean stop is still pending.", confirmation?.message)
        assertTrue(stop.beginForce(confirmation))
        assertNull(stop.failure)
        stop.failed("Force quit failed.")
        assertFalse(stop.beginForce(confirmation))
        assertNotNull(stop.failure)
        stop.clear()
        assertNull(stop.failure)
    }

    @Test fun aStalledWorkerNamesTheCallItIsBlockedIn() {
        val thread = WorkerThread()
        val worker = ScheduledThreadPoolExecutor(1, thread)
        val started = CountDownLatch(1)
        val release = CountDownLatch(1)
        worker.execute { blockedInCoreCall(started, release) }
        started.await()
        val report = thread.describe()
        release.countDown()
        worker.shutdown()
        assertTrue(report, report.contains("blockedInCoreCall"))
    }

    private fun blockedInCoreCall(started: CountDownLatch, release: CountDownLatch) {
        started.countDown()
        release.await()
    }

    @Test fun liveForceConfirmationIsSingleUseAndBelongsToItsSession() {
        val first = SessionStopState()
        val second = SessionStopState()
        val old = requireNotNull(first.offerLiveForceQuit())
        val current = requireNotNull(first.offerLiveForceQuit())

        assertFalse(second.beginLiveForce(current))
        assertFalse(first.beginLiveForce(old))
        assertTrue(first.beginLiveForce(current))
        assertFalse(first.beginLiveForce(current))
        assertNull(first.offerLiveForceQuit())
    }

    @Test fun cleanStopInvalidatesAnEarlierLiveConfirmationEvenIfItFails() {
        val stop = SessionStopState()
        val live = requireNotNull(stop.offerLiveForceQuit())

        assertTrue(stop.beginClean())
        assertFalse(stop.beginLiveForce(live))
        stop.failed("The guest did not shut down.")
        assertFalse(stop.beginLiveForce(live))
        assertTrue(stop.beginForce(stop.failure))
    }

    @Test fun retryHidesPreviousFailureUntilTheCurrentStopResolves() {
        val stop = SessionStopState()
        assertTrue(stop.beginClean())
        stop.failed("Did not stop.")
        val confirmation = stop.failure
        assertTrue(stop.beginClean())
        assertFalse(stop.beginForce(confirmation))
        assertNull(stop.failure)
        stop.clear()
        assertTrue(stop.beginClean())
    }
}
