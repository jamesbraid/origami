package fans.irix.origami

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File
import java.io.IOException
import org.junit.Assert.fail

class RemovableMediaTest {
    @Test fun emptySlotCanOnlyBeAttachedWhileStoppedAndWithATarget() {
        val empty = removableActions(stopped = true, busy = false, hasCd = false, targetAvailable = true, slotPending = false)
        assertTrue(empty.canChoose)
        assertFalse(empty.canEject)
        assertFalse(empty.canRecover)
        val attached = removableActions(stopped = true, busy = false, hasCd = true, targetAvailable = false, slotPending = false)
        assertFalse(attached.canChoose)
        assertTrue(attached.canEject)
        assertFalse(attached.canRecover)
    }

    @Test fun attachedCdNeedsCorePermissionForReplacementAndLiveEject() {
        val blocked = removableActions(stopped = false, busy = false, hasCd = true, targetAvailable = false, slotPending = false)
        assertFalse(blocked.canChoose)
        assertFalse(blocked.canEject)
        assertEquals(RemovableReason.POWER_OFF_TO_CHANGE, blocked.reason)

        val running = removableActions(
            stopped = false, busy = false, hasCd = true, targetAvailable = false,
            slotPending = false,
            canReplaceCd = true, canLiveEject = true,
        )
        assertTrue(running.canChoose)
        assertTrue(running.canEject)
        assertEquals(null, running.reason)
    }

    @Test fun emptyRunningSlotAndBusyOrphanOfferCoreReasons() {
        val runningEmpty = removableActions(
            stopped = false, busy = false, hasCd = false, targetAvailable = true, slotPending = false,
        )
        assertFalse(runningEmpty.canChoose)
        assertEquals(RemovableReason.POWER_OFF_TO_CHANGE, runningEmpty.reason)
        val busy = removableActions(
            stopped = true, busy = true, hasCd = true, targetAvailable = false, slotPending = false,
            canReplaceCd = true,
        )
        assertFalse(busy.canChoose)
        assertFalse(busy.canEject)
        assertEquals(RemovableReason.WAIT_FOR_CHANGE, busy.reason)
        val unavailable = removableActions(
            stopped = true, busy = false, hasCd = false, targetAvailable = false, slotPending = false,
        )
        assertEquals(RemovableReason.NO_CD_DRIVE, unavailable.reason)
    }

    @Test fun interruptedSlotCanOnlyBeRecoveredWhenStoppedAndIdle() {
        assertTrue(removableActions(
            stopped = true, busy = false, hasCd = false, targetAvailable = true, slotPending = true,
        ).canRecover)
        assertFalse(removableActions(
            stopped = true, busy = false, hasCd = false, targetAvailable = true, slotPending = false,
        ).canRecover)
        assertFalse(removableActions(
            stopped = false, busy = false, hasCd = false, targetAvailable = true, slotPending = true,
        ).canRecover)
        assertFalse(removableActions(
            stopped = true, busy = true, hasCd = false, targetAvailable = true, slotPending = true,
        ).canRecover)
    }
    @Test fun rejectsEmptyOrContainerImagesDisguisedAsRaw() {
        val file = File("build/removable-media-test.iso")
        try {
            val parent = requireNotNull(file.parentFile)
            parent.mkdirs()
            file.writeBytes(byteArrayOf())
            try { checkRawCd(file); fail("empty image accepted") } catch (_: IOException) { }
            file.writeBytes(byteArrayOf(0x51, 0x46, 0x49, 0xfb.toByte()))
            try { checkRawCd(file); fail("qcow2 accepted") } catch (_: IOException) { }
            file.writeBytes("MComprHD".toByteArray())
            try { checkRawCd(file); fail("CHD accepted") } catch (_: IOException) { }
            file.writeBytes(ByteArray(512))
            checkRawCd(file)
        } finally { file.delete() }
    }
}
