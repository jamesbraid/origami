package fans.irix.origami

import java.io.Closeable
import java.io.IOException
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test

class SessionNetworkTest {
    @Test fun aStartThatNeedsNoHostDnsDoesNotOpenIt() {
        val session = SessionNetwork { error("a launch without host DNS opened it") }
        assertEquals("runner", session.start(false) { "runner" })
        session.close()
    }

    @Test fun aStartThatNeedsHostDnsKeepsItUntilTheSessionEnds() {
        val events = mutableListOf<String>()
        val session = SessionNetwork {
            events += "open"
            Closeable { events += "close" }
        }
        session.start(true) { events += "start" }
        assertEquals(listOf("open", "start"), events)
        session.close()
        session.close()
        assertEquals(listOf("open", "start", "close"), events)
    }

    @Test fun unavailableDnsPreventsUserLaunch() {
        val session = SessionNetwork { throw IOException("DNS unavailable") }
        assertThrows(IOException::class.java) {
            session.start(true) { error("runner launched without DNS") }
        }
    }

    @Test fun failedStartReleasesDnsBeforeAnotherStart() {
        var open = false
        val session = SessionNetwork {
            check(!open)
            open = true
            Closeable { open = false }
        }
        assertThrows(IOException::class.java) {
            session.start(true) { throw IOException("launch failed") }
        }
        assertEquals(false, open)
        session.start(true) { assertEquals(true, open) }
        session.close()
    }

    @Test fun sharedDnsClosesOnlyAfterTheLastIrisSession() {
        val events = mutableListOf<String>()
        val shared = SharedSessionDns { events += "open"; Closeable { events += "close" } }
        val a = SessionNetwork(shared::acquire)
        val b = SessionNetwork(shared::acquire)
        a.start(true) { }
        assertThrows(IOException::class.java) {
            b.start(true) { throw IOException("second launch failed") }
        }
        assertEquals(listOf("open"), events)
        b.start(true) { }
        a.close()
        a.close()
        assertEquals(listOf("open"), events)
        b.close()
        assertEquals(listOf("open", "close"), events)
    }
}
