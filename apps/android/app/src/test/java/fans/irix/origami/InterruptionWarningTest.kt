package fans.irix.origami

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import uniffi.origami_ffi.OrigamiMachineState

class InterruptionWarningTest {
    @Test fun showsCoreInterruptionOnlyForCurrentStoppedMachine() {
        val warning = InterruptionWarning()
        val old = warning.select("one")
        warning.complete(old, "Old interruption")
        assertNull(warning.forMachine("two", OrigamiMachineState.NOT_RUNNING))
        val current = warning.select("two")
        warning.complete(old, "Old interruption")
        assertNull(warning.notice)
        warning.complete(current, "Previous interruption")
        assertEquals("Previous interruption", warning.notice?.coreDetail)
        assertNull(warning.notice?.androidExit)
        assertEquals(warning.notice, warning.forMachine("two", OrigamiMachineState.NOT_RUNNING))
        assertEquals(warning.notice, warning.forMachine("two", OrigamiMachineState.EXITED))
        assertNull(warning.forMachine("two", OrigamiMachineState.RUNNING))
        assertNull(warning.forMachine("two", OrigamiMachineState.PAUSED))
    }

    @Test fun attachesOnlyEvidenceForTheSelectedCoreInterruption() {
        val warning = InterruptionWarning()
        val request = warning.select("one")
        val evidence = AndroidProcessExitEvidence("one", "session-one", 42, 120, AndroidExitCause.LOW_MEMORY, "low memory")
        warning.complete(request, "Core interruption", evidence)
        assertEquals(evidence, warning.forMachine("one", OrigamiMachineState.NOT_RUNNING)?.androidExit)
        warning.start()
        val next = warning.select("one")
        warning.complete(next, "Core interruption", evidence.copy(machineKey = "two"))
        assertNull(warning.notice?.androidExit)
    }

    @Test fun startClearsAndInvalidatesPendingReceipt() {
        val warning = InterruptionWarning()
        val request = warning.select("one")
        warning.complete(request, "Previous interruption")
        assertEquals("Previous interruption", warning.notice?.coreDetail)
        warning.start()
        assertNull(warning.notice)
        warning.complete(request, "Previous interruption")
        assertNull(warning.notice)
    }
}
