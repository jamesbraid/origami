package fans.irix.origami

import java.io.IOException
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test
import uniffi.origami_ffi.OrigamiErrorKind
import uniffi.origami_ffi.OrigamiOperationState
import uniffi.origami_ffi.OrigamiStartProblem
import uniffi.origami_ffi.OrigamiStartProblemKind

class LaunchOutcomeTest {
    @Test fun aMachineTheCoreSaysCannotStartIsRefusedInTheCoresWords() {
        val problem = OrigamiStartProblem(OrigamiStartProblemKind.MEMORY, "Needs more memory than this device has")
        val refusal = assertThrows(IOException::class.java) { requireStartable(problem) }
        assertEquals("Needs more memory than this device has", refusal.message)
        requireStartable(null)
    }

    @Test fun aFailedOrCancelledStartEndsTheSessionAndASuccessfulOneKeepsIt() {
        assertEquals(LaunchOutcome.STARTED, launchOutcome(OrigamiOperationState.Succeeded))
        assertEquals(LaunchOutcome.ENDED, launchOutcome(OrigamiOperationState.Cancelled))
        assertEquals(LaunchOutcome.ENDED, launchOutcome(OrigamiOperationState.Failed(OrigamiErrorKind.IO, "no room")))
        assertThrows(IllegalStateException::class.java) { launchOutcome(OrigamiOperationState.Running) }
    }
}
