package fans.irix.origami

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class GuestTextRequestStateTest {
    @Test fun sameGuestRetainsFailureTextUntilAnotherGuestOpens() {
        val state = GuestTextRequestState()
        assertTrue(state.open("octane"))
        state.edit("octane", "guest text")
        val request = checkNotNull(state.begin("octane"))
        state.complete("octane", request, success = false)

        assertEquals(GuestTextResult.FAILED, state.result)
        assertEquals("guest text", state.text)
        assertTrue(state.open("octane"))
        assertEquals(GuestTextResult.FAILED, state.result)
        assertEquals("guest text", state.text)
        assertTrue(state.open("fuel"))
        assertEquals("", state.text)
        assertEquals(GuestTextResult.NONE, state.result)
    }

    @Test fun pendingRequestRejectsAnotherGuestAndLateFailureCannotReplaceIt() {
        val state = GuestTextRequestState()
        assertTrue(state.open("octane"))
        state.edit("octane", "guest text")
        val request = checkNotNull(state.begin("octane"))

        assertFalse(state.open("fuel"))
        assertNull(state.begin("octane"))
        assertFalse(state.dismiss("octane"))
        state.complete("octane", request, success = false)

        assertEquals(GuestTextResult.FAILED, state.result)
        assertEquals("guest text", state.text)
        assertTrue(state.open("fuel"))
        assertEquals("", state.text)
        val replacement = checkNotNull(state.begin("fuel"))
        state.complete("octane", request, success = true)
        assertEquals(GuestTextResult.PENDING, state.result)
        state.complete("fuel", replacement, success = true)
        assertEquals(GuestTextResult.SUCCEEDED, state.result)
    }

    @Test fun staleCompletionCannotChangeANewerRequestForTheSameGuest() {
        val state = GuestTextRequestState()
        state.open("octane")
        state.edit("octane", "first")
        val first = checkNotNull(state.begin("octane"))
        state.complete("octane", first, success = false)
        state.dismiss("octane")

        state.edit("octane", "second")
        val second = checkNotNull(state.begin("octane"))
        state.complete("octane", first, success = true)

        assertEquals(GuestTextResult.PENDING, state.result)
        assertEquals("second", state.text)
        state.complete("octane", second, success = false)
        assertEquals(GuestTextResult.FAILED, state.result)
    }
}
