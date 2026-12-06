package fans.irix.origami

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.origami_ffi.OrigamiReadyDisk

class ReadyDiskSelectionTest {
    private val cached = OrigamiReadyDisk("one", "6.5", 123uL, true, "IRIX 6.5")
    private val download = OrigamiReadyDisk("two", "6.2", 456uL, false, "IRIX 6.2")

    @Test fun staleResultsCannotReplaceNewOffering() {
        val selection = ReadyDiskSelection()
        val old = selection.load("iris:indy.1")
        val current = selection.load("qemu:octane2.1")
        selection.complete(old, listOf(cached))
        assertTrue(selection.disks.isEmpty())
        selection.complete(current, listOf(download))
        assertEquals("two", selection.selected?.name)
        assertFalse(selection.loading)
    }

    @Test fun confirmationTracksWhetherSelectedDiskNeedsDownload() {
        val selection = ReadyDiskSelection()
        val request = selection.load("iris:indy.1")
        selection.complete(request, listOf(cached, download))
        assertTrue(selection.needsConfirmation(true))
        selection.select("two")
        assertTrue(selection.needsConfirmation(true))
        assertFalse(selection.needsConfirmation(false))
        selection.load("qemu:octane2.1")
        assertNull(selection.selected)
    }

    @Test fun clearRejectsLateResultsAndRestoreSelectsNamedDisk() {
        val selection = ReadyDiskSelection()
        val old = selection.load("iris:indy.1")
        selection.clear()
        selection.complete(old, listOf(cached))
        assertTrue(selection.disks.isEmpty())
        assertNull(selection.selected)
        val restored = selection.load("iris:indy.1", "two")
        selection.complete(restored, listOf(cached, download))
        assertEquals("two", selection.selected?.name)
    }

    @Test fun retryRestoresSelectionAfterFailure() {
        val selection = ReadyDiskSelection()
        val request = selection.load("iris:indy.1", "two")
        assertEquals("two", selection.selectedName)
        selection.fail(request, "Unavailable")
        assertEquals("two", selection.selectedName)
        val retry = selection.load("iris:indy.1", selection.selectedName)
        selection.complete(retry, listOf(cached, download))
        assertEquals("two", selection.selected?.name)
    }

    @Test fun failureClearsSelectionAndRetryCanRecover() {
        val selection = ReadyDiskSelection()
        val request = selection.load("iris:indy.1")
        selection.fail(request, "Unavailable")
        assertEquals("Unavailable", selection.error)
        assertNull(selection.selected)
        val retry = selection.load("iris:indy.1")
        selection.complete(retry, listOf(cached))
        assertEquals("one", selection.selected?.name)
        assertNull(selection.error)
    }
}
