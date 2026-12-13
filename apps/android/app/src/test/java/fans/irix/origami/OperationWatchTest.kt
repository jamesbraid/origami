package fans.irix.origami

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.origami_ffi.OrigamiOperationState

class OperationWatchTest {
    private var state: OrigamiOperationState = OrigamiOperationState.Running
    private var reads = 0
    private val results = mutableListOf<Result<OrigamiOperationState>>()
    private val queued = ArrayDeque<Runnable>()
    private val watch = OperationWatch({ queued.add(it) }, { reads++; state }) { results.add(it) }

    private fun runQueued() { while (queued.isNotEmpty()) queued.removeFirst().run() }

    @Test fun readsNothingUntilTheCoreReportsAChange() {
        assertEquals(0, reads)
        assertTrue(results.isEmpty())
    }

    @Test fun staysOpenWhileTheOperationRuns() {
        watch.poke()
        runQueued()
        assertEquals(1, reads)
        assertTrue(results.isEmpty())
    }

    @Test fun finishesOnTheEventThatFindsItDone() {
        watch.poke()
        runQueued()
        state = OrigamiOperationState.Succeeded
        watch.poke()
        runQueued()
        assertEquals(listOf(OrigamiOperationState.Succeeded), results.map { it.getOrThrow() })
    }

    @Test fun finishesOnceWhateverEventsFollow() {
        state = OrigamiOperationState.Cancelled
        watch.poke()
        watch.poke()
        runQueued()
        assertEquals(1, results.size)
        assertEquals(1, reads)
    }

    @Test fun anOperationThatEndedBeforeTheWatchExistedFinishesOnTheFirstPoke() {
        state = OrigamiOperationState.Succeeded
        assertTrue(results.isEmpty())
        watch.poke()
        assertEquals(0, reads)
        runQueued()
        assertEquals(listOf(OrigamiOperationState.Succeeded), results.map { it.getOrThrow() })
    }

    @Test fun aFailedReadIsTheResult() {
        val broken = IllegalStateException("closed")
        val failing = mutableListOf<Result<OrigamiOperationState>>()
        OperationWatch({ it.run() }, { throw broken }) { failing.add(it) }.poke()
        assertEquals(broken, failing.single().exceptionOrNull())
    }
}
