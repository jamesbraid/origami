package fans.irix.origami

import java.io.Closeable
import java.io.IOException
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test
import uniffi.origami_ffi.OrigamiNetworkMode

class SessionNetworkTest {
    @Test fun offlineStartDoesNotOpenDns() {
        val session = SessionNetwork { error("offline launch opened DNS") }
        assertEquals("runner", session.start(OrigamiNetworkMode.NONE, "iris") { "runner" })
        session.close()
    }

    @Test fun privateNetworkDoesNotOpenTheDnsSidecar() {
        val session = SessionNetwork { error("private networking opened DNS") }
        assertEquals("runner", session.start(OrigamiNetworkMode.PRIVATE, "iris") { "runner" })
        session.close()
    }

    @Test fun qemuUserNetworkingDoesNotOpenTheIrisDnsEndpoint() {
        val session = SessionNetwork { error("QEMU opened the Iris DNS endpoint") }
        assertEquals("runner", session.start(OrigamiNetworkMode.USER, "qemu") { "runner" })
        session.close()
    }

    @Test fun userStartKeepsDnsUntilTheSessionEnds() {
        val events = mutableListOf<String>()
        val session = SessionNetwork {
            events += "open"
            Closeable { events += "close" }
        }
        session.start(OrigamiNetworkMode.USER, "iris") { events += "start" }
        assertEquals(listOf("open", "start"), events)
        session.close()
        session.close()
        assertEquals(listOf("open", "start", "close"), events)
    }

    @Test fun unavailableDnsPreventsUserLaunch() {
        val session = SessionNetwork { throw IOException("DNS unavailable") }
        assertThrows(IOException::class.java) {
            session.start(OrigamiNetworkMode.USER, "iris") { error("runner launched without DNS") }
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
            session.start(OrigamiNetworkMode.USER, "iris") { throw IOException("launch failed") }
        }
        assertEquals(false, open)
        session.start(OrigamiNetworkMode.USER, "iris") { assertEquals(true, open) }
        session.close()
    }

    @Test fun sharedDnsClosesOnlyAfterTheLastIrisSession() {
        val events = mutableListOf<String>()
        val shared = SharedSessionDns { events += "open"; Closeable { events += "close" } }
        val a = SessionNetwork(shared::acquire)
        val b = SessionNetwork(shared::acquire)
        a.start(OrigamiNetworkMode.USER, "iris") { }
        assertThrows(IOException::class.java) {
            b.start(OrigamiNetworkMode.USER, "iris") { throw IOException("second launch failed") }
        }
        assertEquals(listOf("open"), events)
        b.start(OrigamiNetworkMode.USER, "iris") { }
        a.close()
        a.close()
        assertEquals(listOf("open"), events)
        b.close()
        assertEquals(listOf("open", "close"), events)
    }
}
