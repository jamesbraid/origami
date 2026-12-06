package fans.irix.origami

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class AndroidExitEvidenceTest {
    @Test fun matchesLowMemoryOnlyWithNewCoreInterruptionAndStoppedState() {
        val receipt = receipt("one", 42, 100, priorCount = 1uL)
        val evidence = match(
            listOf(receipt), listOf(exit(42, 101, AndroidExitReason.LOW_MEMORY)),
            listOf(core("one", AndroidExitMachineState.EXITED, "interrupted", 2uL)),
        ).single()

        assertEquals("one", evidence.machineKey)
        assertEquals("session-one", evidence.sessionToken)
        assertEquals(AndroidExitCause.LOW_MEMORY, evidence.cause)
        assertEquals("low memory", evidence.description)
    }

    @Test fun refusesOldPidsAndExitTimes() {
        val receipt = receipt("one", 42, 200)
        val core = listOf(core("one", AndroidExitMachineState.NOT_RUNNING, "interrupted", 1uL))
        assertEquals(emptyList<AndroidProcessExitEvidence>(), match(
            listOf(receipt), listOf(exit(42, 199, AndroidExitReason.LOW_MEMORY)), core,
        ))
        assertEquals(emptyList<AndroidProcessExitEvidence>(), match(
            listOf(receipt), listOf(exit(43, 201, AndroidExitReason.LOW_MEMORY)), core,
        ))
    }

    @Test fun requiresAStoppedMachineAndAnIncreasedNativeInterruptionCount() {
        val receipt = receipt("one", 42, 100, priorCount = 2uL)
        val exit = listOf(exit(42, 101, AndroidExitReason.LOW_MEMORY))
        assertEquals(emptyList<AndroidProcessExitEvidence>(), match(
            listOf(receipt), exit, listOf(core("one", AndroidExitMachineState.RUNNING, "interrupted", 3uL)),
        ))
        assertEquals(emptyList<AndroidProcessExitEvidence>(), match(
            listOf(receipt), exit, listOf(core("one", AndroidExitMachineState.EXITED, "interrupted", 2uL)),
        ))
        assertEquals(emptyList<AndroidProcessExitEvidence>(), match(
            listOf(receipt), exit, listOf(core("one", AndroidExitMachineState.EXITED, "interrupted", null)),
        ))
        assertEquals(emptyList<AndroidProcessExitEvidence>(), match(
            listOf(receipt), exit, listOf(core("one", AndroidExitMachineState.EXITED, null, 3uL)),
        ))
    }

    @Test fun signalsNativeCrashesAndOtherReasonsRemainGeneric() {
        val receipt = receipt("one", 42, 100)
        val core = listOf(core("one", AndroidExitMachineState.EXITED, "interrupted", 1uL))
        val evidence = match(
            listOf(receipt), listOf(
                exit(42, 101, AndroidExitReason.SIGNALED, "signal 4"),
                exit(42, 102, AndroidExitReason.NATIVE_CRASH, "SIGILL"),
                exit(42, 103, AndroidExitReason.UNKNOWN, "unknown"),
                exit(42, 104, AndroidExitReason.OTHER, "MemoryLimiter:AnonSwap"),
                exit(42, 105, AndroidExitReason.USER_REQUESTED),
                exit(42, 106, AndroidExitReason.EXCESSIVE_RESOURCE_USAGE),
            ), core,
        ).single()
        assertNull(evidence.cause)
        assertNull(evidence.description)
        assertEquals(101L, evidence.exitAtWallMs)
    }

    @Test fun requiresExactAndroidProcessStateToken() {
        val receipt = receipt("one", 42, 100)
        val mismatch = exit(42, 101, AndroidExitReason.LOW_MEMORY).copy(processStateToken = "another-process")
        assertEquals(emptyList<AndroidProcessExitEvidence>(), match(
            listOf(receipt), listOf(mismatch), listOf(core("one", AndroidExitMachineState.EXITED, "interrupted", 1uL)),
        ))
    }

    @Test fun oneProcessExitCanMatchEachInterruptedMachine() {
        val receipts = listOf(receipt("one", 42, 100), receipt("two", 42, 102))
        val core = listOf(
            core("one", AndroidExitMachineState.NOT_RUNNING, "interrupted", 1uL),
            core("two", AndroidExitMachineState.EXITED, "interrupted", 1uL),
        )
        val evidence = match(receipts, listOf(exit(42, 103, AndroidExitReason.LOW_MEMORY)), core)
        assertEquals(listOf("one", "two"), evidence.map { it.machineKey })
    }

    @Test fun clockAndElapsedAgesMustStayOnTheSameBootTimebase() {
        val receipt = receipt("one", 42, 100)
        assertEquals(true, receiptSharesCurrentTimebase(receipt, 200, 200))
        assertEquals(false, receiptSharesCurrentTimebase(receipt, 200, 6_000))
    }

    @Test fun newSuccessfulSessionReplacesOldReceiptAndRetirementChecksItsToken() {
        val old = receipt("one", 42, 100)
        val newer = old.copy(sessionToken = "session-new", startedAtWallMs = 200)
        val live = recordSessionReceipt(listOf(old), newer)
        assertEquals(listOf(newer), live)
        assertEquals(live, retireSessionReceipt(live, "one", "session-old"))
        assertEquals(emptyList<AndroidSessionReceipt>(), retireSessionReceipt(live, "one", "session-new"))
    }

    @Test fun liveReceiptsStayBounded() {
        val live = (1..33).fold(emptyList<AndroidSessionReceipt>()) { all, id ->
            recordSessionReceipt(all, receipt("machine-$id", id, id.toLong()))
        }
        assertEquals(32, live.size)
        assertEquals("machine-2", live.first().machineKey)
        assertEquals("machine-33", live.last().machineKey)
    }

    private fun receipt(key: String, pid: Int, start: Long, priorCount: ULong = 0uL) = AndroidSessionReceipt(
        key, "session-${if (key == "one") "one" else key}", pid, start, start, "process-$pid", priorCount,
    )

    private fun exit(
        pid: Int, at: Long, reason: AndroidExitReason, description: String? = if (reason == AndroidExitReason.LOW_MEMORY) "low memory" else null,
    ) = AndroidProcessExitObservation(pid, at, reason, description, "process-$pid")

    private fun core(key: String, state: AndroidExitMachineState, detail: String?, count: ULong?) =
        AndroidCoreInterruption(key, state, detail, count)

    private fun match(
        receipts: List<AndroidSessionReceipt>, exits: List<AndroidProcessExitObservation>, core: List<AndroidCoreInterruption>,
    ) = matchAndroidProcessExits(receipts, exits, core, 200, 200)
}
