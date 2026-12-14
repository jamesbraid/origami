package fans.irix.origami

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.IOException
import uniffi.origami_ffi.OrigamiCdChange
import uniffi.origami_ffi.OrigamiCdProblem
import uniffi.origami_ffi.OrigamiCdProblemKind

class RemovableMediaTest {
    private val ready = OrigamiCdChange("cdrom4", null, true, true, null)

    @Test fun theCoresAnswerIsWhatTheControlsOffer() {
        val actions = removableActions(ready, busy = false)
        assertTrue(actions.canChoose)
        assertTrue(actions.canEject)
        assertEquals(null, actions.reason)
        val blocked = OrigamiCdChange("cdrom4", null, false, false,
            OrigamiCdProblem(OrigamiCdProblemKind.POWER_OFF, "Power off the machine to change its CD."))
        val refused = removableActions(blocked, busy = false)
        assertFalse(refused.canChoose)
        assertFalse(refused.canEject)
        assertEquals("Power off the machine to change its CD.", refused.reason)
    }

    @Test fun aFileThisAppIsStillMovingHoldsEveryControlOff() {
        val held = removableActions(ready, busy = true) { "Wait." }
        assertFalse(held.canChoose)
        assertFalse(held.canEject)
        assertEquals("Wait.", held.reason)
    }

    @Test fun aCdThatTheCoreSaysCannotGoInIsRefusedInItsWords() {
        val blocked = OrigamiCdChange("cdrom4", null, false, false,
            OrigamiCdProblem(OrigamiCdProblemKind.POWER_OFF, "Power off the machine to change its CD."))
        val refusal = assertThrows(IOException::class.java) { requireCdInsertable(blocked) }
        assertEquals("Power off the machine to change its CD.", refusal.message)
        requireCdInsertable(ready)
    }
}
