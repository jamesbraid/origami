package fans.irix.origami

import java.io.IOException
import org.junit.Assert.assertEquals
import org.junit.Test

class SpawnAcceptTest {
    @Test fun anAcceptThatFailsIsRetriedUntilTheServerIsClosed() {
        // EMFILE and its kin: two failures, a client, another failure, then the socket is closed.
        val steps = ArrayDeque<() -> String>(listOf(
            { throw IOException("Too many open files") },
            { throw IOException("Too many open files") },
            { "client" },
            { throw IOException("Too many open files") },
            { throw IOException("Socket closed") },
        ))
        var closed = false
        val handled = ArrayList<String>()
        val pauses = ArrayList<Int>()
        acceptUntilClosed(
            accept = { steps.removeFirst().also { if (steps.isEmpty()) closed = true }() },
            closed = { closed },
            handle = { handled.add(it) },
            pause = { pauses.add(it) },
        )
        assertEquals(listOf("client"), handled)
        // Each failure that was not the end waits before it asks again, and a client resets the count.
        assertEquals(listOf(1, 2, 1), pauses)
    }

    @Test fun theWaitDoublesFrom200MillisToFiveSeconds() {
        assertEquals(listOf(200L, 400L, 800L, 1600L, 3200L, 5000L, 5000L), (1..7).map(::retryDelayMillis))
    }
}
