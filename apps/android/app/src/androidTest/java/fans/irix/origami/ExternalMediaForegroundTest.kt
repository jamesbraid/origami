package fans.irix.origami

import android.net.Uri
import android.os.SystemClock
import androidx.test.core.app.ActivityScenario
import androidx.test.platform.app.InstrumentationRegistry
import java.util.UUID
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Test

class ExternalMediaForegroundTest {
    @Test fun copySurvivesActivityCloseAndCanBeDiscarded() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val args = InstrumentationRegistry.getArguments()
        assumeTrue(args.getString("foregroundImport") == "true")
        assumeTrue(args.getString("class") == "${javaClass.name}#copySurvivesActivityCloseAndCanBeDiscarded")
        val context = instrumentation.targetContext
        val id = UUID.randomUUID().toString()
        val uri = Uri.parse("content://${instrumentation.context.packageName}.media.fixture.provider/add-disk/$id")
        fun fixture(method: String) = requireNotNull(context.contentResolver.call(uri, method, id, null))
        fixture("add-disk-reset")
        var controller: MachineImportViewModel? = null
        var selection: ExternalMediaSelection? = null
        try {
            ActivityScenario.launch(MainActivity::class.java).use { scenario ->
                scenario.onActivity { activity ->
                    controller = MachineImportViewModel.get(activity.application)
                    assertTrue(controller!!.startExternalStage(ExternalMediaReference(uri, ExternalMediaSource.SEND, "application/octet-stream")))
                }
                val deadline = SystemClock.uptimeMillis() + 10000
                var started = fixture("add-disk-state").getBoolean("started")
                while (!started && SystemClock.uptimeMillis() < deadline) {
                    SystemClock.sleep(20)
                    started = fixture("add-disk-state").getBoolean("started")
                }
                assertTrue("provider did not start", started)
            }
            assertTrue(controller!!.status.value.active)
            fixture("add-disk-release")
            val deadline = SystemClock.uptimeMillis() + 30000
            while (controller!!.status.value !is MachineImportStatus.Finished && SystemClock.uptimeMillis() < deadline) SystemClock.sleep(20)
            val finished = controller!!.status.value as? MachineImportStatus.Finished
            val result = finished?.result as? MachineImportResult.ExternalStaged
            assertTrue("stage did not finish: ${controller!!.status.value}", result != null)
            selection = result!!.selection
            assertEquals("additional.img", selection!!.displayName)
            assertEquals(selection, controller!!.pendingExternal())
            assertTrue(controller!!.consume(finished!!))
            assertTrue(controller!!.discardExternal(selection!!.id))
            assertFalse(controller!!.discardExternal(selection!!.id))
            selection = null
        } finally {
            fixture("add-disk-release")
            instrumentation.runOnMainSync { controller?.cancel() }
            val deadline = SystemClock.uptimeMillis() + 10000
            while (controller?.status?.value?.active == true && SystemClock.uptimeMillis() < deadline) SystemClock.sleep(20)
            (controller?.status?.value as? MachineImportStatus.Finished)?.let { controller?.consume(it) }
            controller?.pendingExternal()?.let { controller?.discardExternal(it.id) }
        }
    }
}
