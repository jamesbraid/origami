package fans.irix.origami

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.concurrent.Executor
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlin.concurrent.thread

class MachineImportStateTest {
    @Test fun diskCheckCancellationAndFailureHaveDistinctResults() {
        val cancelled = diskCheckTerminalResult(uniffi.origami_ffi.OrigamiOperationState.Cancelled)
        assertTrue(cancelled is MachineImportResult.DiskCheckCancelled)
        val failed = diskCheckTerminalResult(uniffi.origami_ffi.OrigamiOperationState.Failed(
            uniffi.origami_ffi.OrigamiErrorKind.IO, "Read failed"))
        assertEquals("Read failed", (failed as MachineImportResult.Failed).message)
        assertTrue(diskCheckTerminalResult(uniffi.origami_ffi.OrigamiOperationState.Succeeded) is MachineImportResult.DiskChecked)
    }

    @Test fun completedKindRemainsStableAfterAnotherTransferStarts() {
        val state = MachineImportState()
        assertTrue(state.begin("first", MachineTransferKind.DISK_CHECK))
        state.complete(MachineImportResult.Failed("check failed"))
        val completed = state.status.value as MachineImportStatus.Finished
        assertTrue(state.consume(completed))
        assertTrue(state.begin("second", MachineTransferKind.CREATE))
        assertEquals(MachineTransferKind.DISK_CHECK, completed.kind)
    }

    @Test fun staleCompletionCannotConsumeLaterIdenticalCancellation() {
        val state = MachineImportState()
        assertTrue(state.begin("first", MachineTransferKind.DISK_CHECK))
        state.complete(MachineImportResult.DiskCheckCancelled())
        val first = state.status.value as MachineImportStatus.Finished
        assertTrue(state.consume(first))
        assertTrue(state.begin("second", MachineTransferKind.DISK_CHECK))
        state.complete(MachineImportResult.DiskCheckCancelled())
        val second = state.status.value as MachineImportStatus.Finished
        assertFalse(state.consume(first))
        assertTrue(state.consume(second))
    }

    @Test fun cleanupWarningPreservesCancellation() {
        val cancelled = transferCleanupWarning(MachineImportResult.Cancelled(), "cleanup failed")
        assertEquals("cleanup failed", (cancelled as MachineImportResult.Cancelled).warning)
        val check = transferCleanupWarning(MachineImportResult.DiskCheckCancelled(), "cleanup failed")
        assertEquals("cleanup failed", (check as MachineImportResult.DiskCheckCancelled).warning)
    }

    @Test fun createInputFailureRetainsFieldAndCancellationRemainsTyped() {
        val failure = org.junit.Assert.assertThrows(CreateInputException::class.java) {
            createInput(CreateFailureField.DISK) { throw java.io.IOException("invalid image") }
        }
        assertEquals(CreateFailureField.DISK, failure.field)
        assertEquals("invalid image", failure.cause?.message)
        org.junit.Assert.assertThrows(MediaCancelledException::class.java) {
            createInput(CreateFailureField.FIRMWARE) { throw MediaCancelledException() }
        }
    }

    @Test fun diskChoiceIsRunScopedAndCanBeAnsweredOnce() {
        val state = MachineImportState()
        assertTrue(state.begin("disk", MachineTransferKind.DISK_ADD))
        assertTrue(state.awaitDiskChoice("disk") { })
        assertTrue(state.status.value is MachineImportStatus.AwaitingDiskChoice)
        assertFalse(state.chooseDisk("old") { })
        var chosen = false
        assertTrue(state.chooseDisk("disk") { chosen = true })
        assertTrue(chosen)
        assertFalse(state.chooseDisk("disk") { error("duplicate choice") })
        assertEquals(MachineImportStatus.Running, state.status.value)
    }

    @Test fun cancellingDiskChoicePreventsLateAnswer() {
        val state = MachineImportState()
        assertTrue(state.begin("disk", MachineTransferKind.DISK_ADD))
        assertTrue(state.awaitDiskChoice("disk") { })
        assertTrue(state.cancel("disk"))
        assertFalse(state.chooseDisk("disk") { error("cancelled choice resumed") })
        assertEquals(MachineImportStatus.Cancelling, state.status.value)
    }

    @Test fun cancellationAfterChoiceStopsQueuedNativeLaunch() {
        val state = MachineImportState()
        val queued = ArrayDeque<() -> Unit>()
        var started = false
        var result: String? = "not run"
        assertTrue(state.begin("disk", MachineTransferKind.DISK_ADD))
        assertTrue(state.awaitDiskChoice("disk") { })
        assertTrue(state.chooseDisk("disk") {
            queued.add {
                result = state.launchNative(start = { started = true; "operation" }, cancel = { })
            }
        })
        assertEquals(MachineImportStatus.Running, state.status.value)
        assertTrue(state.cancel("disk"))
        queued.removeFirst().invoke()
        assertFalse(started)
        assertNull(result)
        assertEquals(MachineImportStatus.Cancelling, state.status.value)
    }

    @Test fun firmwareCommitCannotBeCancelledAfterItStarts() {
        val state = MachineImportState()
        assertTrue(state.begin("firmware", MachineTransferKind.FIRMWARE_REPAIR))
        assertTrue(state.canCancel())
        assertTrue(state.beginFirmwareCommit())
        assertFalse(state.canCancel())
        assertFalse(state.cancel("firmware"))
        assertEquals(MachineImportStatus.Running, state.status.value)
        state.complete(MachineImportResult.FirmwareRepaired("machine"))
        assertTrue(state.status.value is MachineImportStatus.Finished)
    }

    @Test fun cancelledFirmwareCopyCannotEnterCommit() {
        val state = MachineImportState()
        assertTrue(state.begin("firmware", MachineTransferKind.FIRMWARE_REPAIR))
        assertTrue(state.cancel("firmware"))
        assertFalse(state.beginFirmwareCommit())
    }

    @Test fun publishesRunDetailsBeforeRunningStatus() {
        val state = MachineImportState()
        var prepared = false
        assertTrue(state.begin("cd") {
            assertEquals(MachineImportStatus.Idle, state.status.value)
            prepared = true
        })
        assertTrue(prepared)
        assertTrue(state.isCurrent("cd"))
        assertFalse(state.begin("other") { error("replaced an active run") })
    }

    @Test fun cancellationIsRecordedDuringLaunchAndForwardedWhenHandleArrives() {
        val state = MachineImportState()
        assertTrue(state.begin())
        val launchStarted = CountDownLatch(1)
        val returnHandle = CountDownLatch(1)
        val cancelled = CountDownLatch(1)
        val launch = thread {
            state.launchNative(
                start = {
                    launchStarted.countDown()
                    check(returnHandle.await(5, TimeUnit.SECONDS))
                    Unit
                },
                cancel = { cancelled.countDown() },
            )
        }
        try {
            assertTrue(launchStarted.await(5, TimeUnit.SECONDS))
            assertTrue(state.cancel())
            assertEquals(MachineImportStatus.Cancelling, state.status.value)
            assertEquals(1L, cancelled.count)
        } finally {
            returnHandle.countDown()
            launch.join(5_000)
        }
        assertTrue(cancelled.await(1, TimeUnit.SECONDS))
        state.complete(MachineImportResult.Failed("cancelled"))
        assertTrue(state.status.value is MachineImportStatus.Finished)
    }

    @Test fun staleCancellationCannotStopReplacementImport() {
        val state = MachineImportState()
        assertTrue(state.begin("first"))
        state.complete(MachineImportResult.Failed("finished"))
        val result = (state.status.value as MachineImportStatus.Finished).result
        assertTrue(state.consume(result))
        assertTrue(state.begin("second"))
        assertFalse(state.cancel("first"))
        assertEquals(MachineImportStatus.Running, state.status.value)
        assertTrue(state.cancel("second"))
        assertEquals(MachineImportStatus.Cancelling, state.status.value)
    }

    @Test fun cancellationSignalsCapturedRunOffCallerThread() {
        val state = MachineImportState()
        val tasks = ArrayDeque<Runnable>()
        val executor = Executor { tasks.add(it) }
        var signalled = false
        assertTrue(state.begin("first"))
        assertTrue(state.cancel("first", executor) { signalled = true })
        assertEquals(MachineImportStatus.Cancelling, state.status.value)
        assertFalse(signalled)
        assertFalse(state.cancel("first", executor) { error("duplicate") })
        tasks.removeFirst().run()
        assertTrue(signalled)
        assertTrue(tasks.isEmpty())
    }

    @Test fun newestCancellationSurvivesSaturatedWorker() {
        val executor = importCancellationWorker()
        val entered = CountDownLatch(1)
        val release = CountDownLatch(1)
        val newest = CountDownLatch(1)
        try {
            executor.execute { entered.countDown(); release.await(5, TimeUnit.SECONDS) }
            assertTrue(entered.await(5, TimeUnit.SECONDS))
            executor.execute { error("obsolete cancellation ran") }
            executor.execute { newest.countDown() }
            release.countDown()
            assertTrue(newest.await(5, TimeUnit.SECONDS))
        } finally {
            release.countDown()
            executor.shutdownNow()
        }
    }

    @Test fun readyDiskRequestCarriesStagedIrisProm() {
        val identity = uniffi.origami_ffi.OrigamiIdentityRequest("123", "08:00:69:00:00:7b")
        val request = readyMachineRequest("Indy", "indy.1", "iris", "irix.chd", "/stage/rom.bin", identity, 1024u)
        assertEquals(identity, request.identity)
        assertEquals(1024u, request.memoryPerNodeMib)
        assertEquals("Indy", request.name)
        assertEquals("indy.1", request.offering)
        assertEquals("iris", request.engine)
        assertEquals("/stage/rom.bin", request.bootProm)
        assertNull(request.ioProm)
        assertEquals(uniffi.origami_ffi.OrigamiSystemDisk.Ready("irix.chd"), request.systemDisk)
    }

    @Test fun localDiskRequestCarriesAdmittedMemory() {
        val request = localMachineRequest("Indy", "indy.1", "iris", "/stage/rom", "/stage/disk", memoryPerNodeMib = 512u)
        assertEquals(512u, request.memoryPerNodeMib)
        assertEquals(uniffi.origami_ffi.OrigamiSystemDisk.Image("/stage/disk", true, true), request.systemDisk)
    }

    @Test fun noDiskRequestDoesNotCreateABlankDisk() {
        val iris = localMachineRequest("Indy", "indy.1", "iris", "/stage/rom", null)
        assertEquals("/stage/rom", iris.bootProm)
        assertNull(iris.systemDisk)
        val qemu = localMachineRequest("Octane", "octane2.1", "qemu", null, null)
        assertNull(qemu.bootProm)
        assertNull(qemu.systemDisk)
    }

    @Test fun readyDiskRequestLetsCoreResolveQemuFirmware() {
        val request = readyMachineRequest("Octane2", "octane2.1", "qemu", "irix.chd", null)
        assertNull(request.bootProm)
        assertEquals(uniffi.origami_ffi.OrigamiSystemDisk.Ready("irix.chd"), request.systemDisk)
    }

    @Test fun replacementObserverCanConsumeCompletedImportOnce() {
        val state = MachineImportState()
        assertTrue(state.begin())
        assertFalse(state.begin())
        val completed = MachineImportResult.Created("machines/Indy")
        state.complete(completed)
        assertEquals(completed, (state.status.value as MachineImportStatus.Finished).result)
        assertFalse(state.begin())
        assertTrue(state.consume(completed))
        assertFalse(state.consume(completed))
        assertEquals(MachineImportStatus.Idle, state.status.value)
        assertTrue(state.begin())
    }
}
