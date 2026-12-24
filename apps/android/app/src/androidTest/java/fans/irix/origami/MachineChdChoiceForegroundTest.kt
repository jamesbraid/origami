package fans.irix.origami

import android.content.Intent
import android.net.Uri
import android.os.SystemClock
import androidx.test.core.app.ActivityScenario
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.rule.ServiceTestRule
import java.io.File
import java.util.UUID
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Rule
import org.junit.Test
import uniffi.origami_ffi.OrigamiCreateRequest
import uniffi.origami_ffi.OrigamiOperationState
import uniffi.origami_ffi.OrigamiScsiAddress

class MachineChdChoiceForegroundTest {
    @get:Rule val service = ServiceTestRule()

    @Test fun keepingChangesApartSetsOverlay() = runChoice(true)
    @Test fun writingChangesIntoCopyDisablesOverlay() = runChoice(false)
    @Test fun cancellingChoiceDoesNotAttachDisk() = runChoice(null)

    private fun runChoice(overlay: Boolean?) {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val selected = InstrumentationRegistry.getArguments().getString("class").orEmpty()
        assumeTrue(InstrumentationRegistry.getArguments().getString("foregroundImport") == "true")
        assumeTrue(selected.startsWith("${javaClass.name}#") && !selected.contains(','))
        val context = instrumentation.targetContext
        val binder = service.bindService(Intent(context, SessionService::class.java)) as SessionService.LocalBinder
        val name = "chd-choice-${UUID.randomUUID()}"
        val prom = File(context.cacheDir, "$name.bin").apply { writeBytes(ByteArray(16)) }
        val ready = CountDownLatch(1)
        var machine: String? = null
        var target: OrigamiScsiAddress? = null
        var failure: Exception? = null
        binder.withCore(onFailure = { failure = it; ready.countDown() }) { core ->
            try {
                core.createMachine(OrigamiCreateRequest(name, "fake.1", null, null,
                    prom.absolutePath, null, null, null, null)).use { operation ->
                    check(operation.wait(10_000uL) == OrigamiOperationState.Succeeded)
                    machine = operation.resultMachine()
                }
                core.openMachine(requireNotNull(machine)).use { target = it.settings().diskTarget }
            } catch (problem: Exception) { failure = problem } finally { ready.countDown() }
        }
        assertTrue("machine setup timed out", ready.await(15, TimeUnit.SECONDS))
        failure?.let { throw AssertionError("machine setup failed", it) }
        val key = requireNotNull(machine)
        val diskTarget = requireNotNull(target)
        val fixtureId = UUID.randomUUID().toString()
        val fixture = Uri.parse("content://${instrumentation.context.packageName}.media.fixture.provider/add-chd/$fixtureId")
        fun provider(method: String) = requireNotNull(context.contentResolver.call(fixture, method, fixtureId, null))
        var controller: MachineImportViewModel? = null
        var completed = false
        try {
            provider("add-disk-reset")
            ActivityScenario.launch(MainActivity::class.java).use { scenario ->
                scenario.onActivity { activity ->
                    controller = MachineImportViewModel.get(activity.application)
                    assertTrue(controller!!.startDiskAdd(key, diskTarget, fixture))
                }
                val deadline = SystemClock.uptimeMillis() + 10000
                while (!provider("add-disk-state").getBoolean("started") && SystemClock.uptimeMillis() < deadline) SystemClock.sleep(20)
                assertTrue("provider did not start", provider("add-disk-state").getBoolean("started"))
            }
            provider("add-disk-release")
            val choiceDeadline = SystemClock.uptimeMillis() + 15000
            while (controller!!.status.value !is MachineImportStatus.AwaitingDiskChoice &&
                controller!!.status.value.active && SystemClock.uptimeMillis() < choiceDeadline) SystemClock.sleep(20)
            val choice = controller!!.status.value as? MachineImportStatus.AwaitingDiskChoice
            assertNotNull("CHD choice not offered: ${controller!!.status.value}", choice)
            instrumentation.runOnMainSync {
                if (overlay == null) controller!!.cancel()
                else assertTrue(controller!!.chooseDiskOverlay(choice!!.runId, overlay))
            }
            val finishedDeadline = SystemClock.uptimeMillis() + 30000
            while (controller!!.status.value !is MachineImportStatus.Finished && SystemClock.uptimeMillis() < finishedDeadline) SystemClock.sleep(20)
            val result = (controller!!.status.value as? MachineImportStatus.Finished)?.result
            if (overlay == null) {
                assertTrue("cancel did not finish: $result", result is MachineImportResult.Cancelled)
                assertFalse(File(context.filesDir, "machines/$name/drives/disk.chd").exists())
            } else {
                assertTrue("disk add failed: ${(result as? MachineImportResult.Failed)?.message}", result is MachineImportResult.DiskAdded)
                fun drives(file: String) = File(context.filesDir, "machines/$name/$file").readText().split("[[drive]]").drop(1)
                val drive = drives("machine.toml").first { it.contains("target = ${diskTarget.target}") }.lines().first { it.startsWith("name = ") }
                assertEquals(overlay, drives("host.toml").first { drive in it.lines() }.contains("overlay = true"))
                assertTrue(File(context.filesDir, "machines/$name/drives/disk.chd").isFile)
            }
            instrumentation.runOnMainSync { controller!!.consume(requireNotNull(result)) }
            completed = true
        } finally {
            provider("add-disk-release")
            if (!completed) {
                instrumentation.runOnMainSync { controller?.cancel() }
                val deadline = SystemClock.uptimeMillis() + 10000
                while (controller?.status?.value?.active == true && SystemClock.uptimeMillis() < deadline) SystemClock.sleep(20)
            }
            val removed = CountDownLatch(1)
            var removeFailure: Exception? = null
            binder.withCore(onFailure = { removeFailure = it; removed.countDown() }) { core ->
                try { core.removeMachine(key) } catch (problem: Exception) { removeFailure = problem } finally { removed.countDown() }
            }
            assertTrue("machine removal timed out", removed.await(10, TimeUnit.SECONDS))
            removeFailure?.let { throw AssertionError("machine removal failed", it) }
            prom.delete()
        }
    }
}
