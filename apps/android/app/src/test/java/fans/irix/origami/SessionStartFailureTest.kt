package fans.irix.origami

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class SessionStartFailureTest {
    @Test fun currentPreStartErrorOverridesOlderCoreFailure() {
        val old = uniffi.origami_ffi.OrigamiErrorInfo(uniffi.origami_ffi.OrigamiErrorKind.ENGINE,
            "old engine failure", null, uniffi.origami_ffi.OrigamiErrorFix.NONE)
        assertEquals("DNS socket: ENOENT", effectiveStartError("DNS socket: ENOENT", old)?.message)
        assertEquals(old, effectiveStartError(null, old))
        assertNull(effectiveStartError(null, null))
    }

    @Test fun retryClearsFailureAndStaleSessionsCannotReplaceIt() {
        val state = SessionStartFailureState()
        state.begin("indy", 1)
        state.fail("indy", 1, "DNS socket: ENOENT")
        assertEquals("DNS socket: ENOENT", state.forKey("indy"))
        assertNull(state.forKey("octane"))
        state.begin("indy", 2)
        assertNull(state.forKey("indy"))
        state.fail("indy", 1, "stale")
        assertNull(state.forKey("indy"))
        state.fail("indy", 2, "retry failed")
        state.begin("octane", 3)
        state.fail("indy", 1, "late")
        assertEquals("retry failed", state.forKey("indy"))
        assertNull(state.forKey("octane"))
        state.fail("octane", 3, "current")
        assertEquals("current", state.forKey("octane"))
        state.end("indy", 2)
        state.forgetMissing(setOf("octane"))
        assertNull(state.forKey("indy"))
        assertEquals("current", state.forKey("octane"))
    }
}
