package fans.irix.origami

import kotlinx.coroutines.cancel
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Test

class LiveDeviceDiagnosticsTest {
    @Test fun refreshesUntilCollectorIsCancelled() = runBlocking {
        var samples = 0
        val reports = Channel<String>(Channel.UNLIMITED)
        val collector = launch {
            pollDeviceDiagnostics(sample = { (++samples).toString() }, publish = { reports.trySend(it) })
        }

        assertEquals("1", withTimeout(3_000) { reports.receive() })
        assertEquals("2", withTimeout(3_000) { reports.receive() })
        collector.cancelAndJoin()
        assertEquals(2, samples)
    }

    @Test fun sampleCompletingAfterCancellationCannotPublish() = runBlocking {
        var published = false
        launch {
            pollDeviceDiagnostics(
                sample = { currentCoroutineContext().cancel(); "obsolete" },
                publish = { published = true },
            )
        }.join()
        assertFalse(published)
    }
}
