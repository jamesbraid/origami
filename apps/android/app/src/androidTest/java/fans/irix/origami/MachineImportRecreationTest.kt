package fans.irix.origami

import android.net.Uri
import android.os.SystemClock
import androidx.test.core.app.ActivityScenario
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.util.UUID
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertSame
import org.junit.Test

class MachineImportRecreationTest {
    @Test fun rotationKeepsStalledImportAndCancelCleansItsStage() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val files = instrumentation.targetContext.filesDir
        val staging = File(files, "media-staging")
        val existing = staging.listFiles()?.map { it.name }.orEmpty().toSet()
        val provider = "content://${instrumentation.context.packageName}.media.fixture.provider"
        val name = "rotation-${UUID.randomUUID()}"
        lateinit var retained: MachineImportViewModel
        lateinit var stage: File
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                retained = MachineImportViewModel.get(activity.application)
                retained.start(name, "indy.1", "iris", Uri.parse("$provider/stall"), Uri.parse("$provider/full"))
            }
            stage = awaitStage(staging, existing)
            scenario.recreate()
            scenario.onActivity { activity ->
                val replacement = MachineImportViewModel.get(activity.application)
                assertSame(retained, replacement)
                assertEquals(MachineImportStatus.Running, replacement.status.value)
            }
        }
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                val replacement = MachineImportViewModel.get(activity.application)
                assertSame(retained, replacement)
                assertEquals(MachineImportStatus.Running, replacement.status.value)
                replacement.cancel()
            }
            val deadline = SystemClock.uptimeMillis() + 3_000
            while (stage.exists() && SystemClock.uptimeMillis() < deadline) SystemClock.sleep(20)
            assertFalse("cancelled import left its staging directory", stage.exists())
            assertFalse(File(files, "machines/$name").exists())
        }
    }

    private fun awaitStage(root: File, existing: Set<String>): File {
        val deadline = SystemClock.uptimeMillis() + 3_000
        while (SystemClock.uptimeMillis() < deadline) {
            root.listFiles()?.firstOrNull { dir ->
                dir.name !in existing && File(dir, "rom.partial").length() == 1L
            }?.let { return it }
            SystemClock.sleep(20)
        }
        throw AssertionError("provider never started the staged copy")
    }
}
