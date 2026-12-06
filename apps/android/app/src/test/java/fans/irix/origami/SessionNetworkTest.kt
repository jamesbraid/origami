package fans.irix.origami

import java.io.Closeable
import java.io.IOException
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test

class SessionNetworkTest {
    @Test fun offlineStartDoesNotOpenDns() {
        val session = SessionNetwork { error("offline launch opened DNS") }
        assertEquals("runner", session.start("none", "iris") { "runner" })
        session.close()
    }

    @Test fun privateNetworkDoesNotOpenTheDnsSidecar() {
        val session = SessionNetwork { error("private networking opened DNS") }
        assertEquals("runner", session.start("private", "iris") { "runner" })
        session.close()
    }

    @Test fun qemuUserNetworkingDoesNotOpenTheIrisDnsEndpoint() {
        val session = SessionNetwork { error("QEMU opened the Iris DNS endpoint") }
        assertEquals("runner", session.start("user", "qemu") { "runner" })
        session.close()
    }

    @Test fun userStartKeepsDnsUntilTheSessionEnds() {
        val events = mutableListOf<String>()
        val session = SessionNetwork {
            events += "open"
            Closeable { events += "close" }
        }
        session.start("user", "iris") { events += "start" }
        assertEquals(listOf("open", "start"), events)
        session.close()
        session.close()
        assertEquals(listOf("open", "start", "close"), events)
    }

    @Test fun unavailableDnsPreventsUserLaunch() {
        val session = SessionNetwork { throw IOException("DNS unavailable") }
        assertThrows(IOException::class.java) {
            session.start("user", "iris") { error("runner launched without DNS") }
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
            session.start("user", "iris") { throw IOException("launch failed") }
        }
        assertEquals(false, open)
        session.start("user", "iris") { assertEquals(true, open) }
        session.close()
    }

    @Test fun sharedDnsClosesOnlyAfterTheLastIrisSession() {
        val events = mutableListOf<String>()
        val shared = SharedSessionDns { events += "open"; Closeable { events += "close" } }
        val a = SessionNetwork(shared::acquire)
        val b = SessionNetwork(shared::acquire)
        a.start("user", "iris") { }
        assertThrows(IOException::class.java) {
            b.start("user", "iris") { throw IOException("second launch failed") }
        }
        assertEquals(listOf("open"), events)
        b.start("user", "iris") { }
        a.close()
        a.close()
        assertEquals(listOf("open"), events)
        b.close()
        assertEquals(listOf("open", "close"), events)
    }
}
