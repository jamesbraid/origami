package fans.irix.origami

import java.util.concurrent.Executor
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

class LatestLookupTest {
    @Test fun coalescesPendingAndSkipsCancelledRequests() {
        val tasks = ArrayDeque<Runnable>()
        val lookup = LatestLookup(Executor { tasks.add(it) })
        val calls = mutableListOf<String>()
        val first = LookupCancellation()
        val second = LookupCancellation()
        val last = LookupCancellation()
        lookup.submit(first) { calls.add("first") }
        lookup.submit(second) { calls.add("second") }
        lookup.submit(last) { calls.add("last") }
        tasks.removeFirst().run()
        assertEquals(listOf("first"), calls)
        tasks.removeFirst().run()
        assertEquals(listOf("first", "last"), calls)
        val cancelled = LookupCancellation()
        lookup.submit(cancelled) { calls.add("cancelled") }
        cancelled.cancel()
        tasks.removeFirst().run()
        assertEquals(listOf("first", "last"), calls)
    }
}

class CoalescedRefreshTest {
    @Test fun wakesDuringInspectionQueueOneLatestPassBehindControls() {
        val queue = ArrayDeque<Runnable>()
        val worker = Executor(queue::addLast)
        val refresh = CoalescedRefresh()
        val calls = mutableListOf<String>()
        var state = "starting"

        fun inspect() {
            refresh.post(worker) {
                calls.add(state)
                if (state == "running") {
                    state = "paused"
                    repeat(4_000) { inspect() }
                    worker.execute { calls.add("control") }
                    state = "exited"
                }
            }
        }

        repeat(4_000) { inspect() }
        assertEquals(1, queue.size)
        state = "running"
        queue.removeFirst().run()
        assertEquals(2, queue.size)
        queue.removeFirst().run()
        queue.removeFirst().run()
        assertEquals(listOf("running", "control", "exited"), calls)
        assertTrue(queue.isEmpty())
    }

    @Test fun failureCanStillRefreshAndCancellationDiscardsQueuedWork() {
        val queue = ArrayDeque<Runnable>()
        val worker = Executor(queue::addLast)
        val refresh = CoalescedRefresh()
        refresh.post(worker) { error("inspection failed") }
        assertThrows(IllegalStateException::class.java) { queue.removeFirst().run() }
        var inspected = false
        refresh.post(worker) { inspected = true }
        assertEquals(1, queue.size)
        refresh.cancel()
        queue.removeFirst().run()
        assertFalse(inspected)
        assertFalse(refresh.request())
        assertTrue(queue.isEmpty())
    }
}
