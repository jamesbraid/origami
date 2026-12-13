package fans.irix.origami

import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import android.content.Context
import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.origami_ffi.*

@RunWith(AndroidJUnit4::class)
class ControlBindingTest {
    @Test fun createsAndListsMachineThroughFakeCore() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val root = File(context.cacheDir, "binding-test-${System.nanoTime()}")
        root.mkdirs()
        val prom = File(root, "prom.bin").apply { writeBytes(ByteArray(16)) }
        val core = OrigamiCore(root.absolutePath, null)
        try {
            val operation = core.createMachine(OrigamiCreateRequest(
                "Test machine", "fake.1", null, null, prom.absolutePath,
                null, null, null, null,
            ))
            assertEquals(OrigamiOperationState.Succeeded, operation.wait(10_000uL))
            assertEquals("Test machine", core.listMachines().single().name)
        } finally {
            core.shutdown()
        }
    }

    @Test fun aCdIsInsertedChangedAndEjectedThroughTheCoresOneCopiedInPath() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val root = File(context.cacheDir, "cd-test-${System.nanoTime()}").apply { mkdirs() }
        val prom = File(root, "prom.bin").apply { writeBytes(ByteArray(16)) }
        val first = File(root, "first.iso").apply { writeBytes(ByteArray(2048) { 1 }) }
        val second = File(root, "second.iso").apply { writeBytes(ByteArray(2048) { 2 }) }
        val bad = File(root, "bad.iso").apply { writeBytes(ByteArray(0)) }
        val core = OrigamiCore(root.absolutePath, null)
        try {
            val key = core.createMachine(OrigamiCreateRequest(
                "CD machine", "fake.1", null, null, prom.absolutePath, null, null, null, null,
            )).use { create ->
                assertEquals(OrigamiOperationState.Succeeded, create.wait(10_000uL))
                requireNotNull(create.resultMachine())
            }
            core.openMachine(key).use { machine ->
                val empty = machine.cdChange()
                assertEquals(null, empty.drive)
                assertTrue(empty.canInsert)
                assertEquals(null, machine.startProblem())
                val target = requireNotNull(empty.target)
                machine.importDrive(first.absolutePath, OrigamiDriveKind.CDROM, target, false, true).use {
                    assertEquals(OrigamiOperationState.Succeeded, it.wait(10_000uL))
                }
                val held = machine.cdChange()
                val drive = requireNotNull(held.drive)
                assertTrue(held.canInsert && held.canEject)
                machine.changeMedia(drive, second.absolutePath)!!.use {
                    assertEquals(OrigamiOperationState.Succeeded, it.wait(10_000uL))
                }
                try {
                    machine.changeMedia(drive, bad.absolutePath)
                    fail("an empty file was taken as a CD")
                } catch (error: CoreException.Invalid) {
                    assertEquals(origamiAndroidError(OrigamiAndroidError.CHOOSE_A_RAW_CD_IMAGE), error.summary)
                }
                assertEquals(null, machine.changeMedia(drive, null))
                assertEquals(null, machine.cdChange().drive)
            }
        } finally {
            core.shutdown()
        }
    }

    @Test fun missingMachineErrorRetainsItsDetails() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val root = File(context.cacheDir, "error-test-${System.nanoTime()}")
        root.mkdirs()
        val core = OrigamiCore(root.absolutePath, null)
        try {
            try {
                core.openMachine("does-not-exist")
                fail("opening a missing machine should fail")
            } catch (error: CoreException.NotFound) {
                val info = origamiErrorInfo(error)
                assertEquals(OrigamiErrorKind.NOT_FOUND, info.kind)
                assertEquals(error.summary, info.message)
                assertEquals(error.detail, info.detail)
                assertEquals(error.fix, info.fix)
            }
        } finally {
            core.shutdown()
        }
    }

}
