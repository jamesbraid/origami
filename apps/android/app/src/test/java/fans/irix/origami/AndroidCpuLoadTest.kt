package fans.irix.origami

import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Test
import uniffi.origami_ffi.OrigamiOsview
import uniffi.origami_ffi.OrigamiOsviewSegment

class AndroidCpuLoadTest {
    @Test fun barPreservesSharedColorsAndFitsItsLastSegment() {
        val layout = cpuLoadSegments(listOf(
            OrigamiOsviewSegment(0.25f, 0xa12b3cu),
            OrigamiOsviewSegment(-0.5f, 0x001122u),
            OrigamiOsviewSegment(0.9f, 0x001234u),
        ))
        assertEquals(listOf(CpuLoadSegment(0f, 0.25f, 0xa12b3cu), CpuLoadSegment(0.25f, 1f, 0x001234u)), layout)
    }

    @Test fun pollingResamplesUntilThePanelIsCancelled() = runBlocking {
        val values = Channel<String>(Channel.UNLIMITED)
        var calls = 0
        val job = launch {
            pollCpuLoad(
                sample = { OrigamiOsview(emptyList(), 10u, 0xbfbfbfu, 0u, (++calls).toString(), null) },
                publish = { values.trySend(it.caption) },
            )
        }
        assertEquals("1", withTimeout(3_000) { values.receive() })
        assertEquals("2", withTimeout(3_000) { values.receive() })
        job.cancelAndJoin()
        assertEquals(2, calls)
    }
}
