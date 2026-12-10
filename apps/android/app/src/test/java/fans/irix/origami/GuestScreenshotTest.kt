package fans.irix.origami

import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test

class GuestScreenshotTest {
    @Test fun filenamesSanitizeTheMachineName() {
        val name = { machine: String, date: String, time: String -> "$machine $date at $time.png" }
        assertEquals("_My _ Indy 2026-12-02 at 12.00.00.png", screenshotFilename(" ../My / Indy ", "2026-12-02 12.00.00", name))
        assertEquals("Origami 2026-12-02 at 12.00.00.png", screenshotFilename("...", "2026-12-02 12.00.00", name))
        assertEquals("{date} 2026-12-02 at 12.00.00.png", screenshotFilename("{date}", "2026-12-02 12.00.00", name))
    }

    @Test fun failedSaveDeletesPendingEntry() {
        val events = mutableListOf<String>()
        assertThrows(IllegalStateException::class.java) {
            savePending({ events += "insert"; "entry" }, { events += "write"; throw IllegalStateException("failed") }, { events += "publish" }, { events += "delete" })
        }
        assertEquals(listOf("insert", "write", "delete"), events)
    }

    @Test fun cancellationBeforePublishDeletesPendingEntry() {
        val events = mutableListOf<String>()
        assertThrows(java.util.concurrent.CancellationException::class.java) {
            savePending({ "entry" }, { events += "write"; throw java.util.concurrent.CancellationException() }, { events += "publish" }, { events += "delete" })
        }
        assertEquals(listOf("write", "delete"), events)
    }

    @Test fun successfulSavePublishesWithoutDeletion() {
        val events = mutableListOf<String>()
        assertEquals("entry", savePending({ events += "insert"; "entry" }, { events += "write" }, { events += "publish" }, { events += "delete" }))
        assertEquals(listOf("insert", "write", "publish"), events)
    }
}
