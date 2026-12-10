package fans.irix.origami

import java.io.IOException
import org.junit.Assert.assertEquals
import org.junit.Test

class FailureTextTest {
    @Test fun aCoreFailureShowsTheCoresWordsAndOthersShowTheTypedFallback() {
        val core = IllegalStateException("core")
        val core_message = { failure: Throwable -> "Core says no".takeIf { failure === core } }
        val logged = mutableListOf<Throwable>()
        assertEquals("Core says no", failureText(core, core_message, { "Fallback" }, logged::add))
        val io = IOException("/data/user/0/x: open failed: ENOENT")
        assertEquals("Fallback", failureText(io, core_message, { "Fallback" }, logged::add))
        assertEquals(listOf<Throwable>(core, io), logged)
    }

    @Test fun aMessagelessFailureNeverShowsItsClassName() {
        val text = failureText(IllegalStateException(), { null }, { "Fallback" }) {}
        assertEquals("Fallback", text)
    }
}
