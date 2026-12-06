package fans.irix.origami

import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import android.content.Context
import java.io.File
import org.junit.Assert.assertEquals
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
