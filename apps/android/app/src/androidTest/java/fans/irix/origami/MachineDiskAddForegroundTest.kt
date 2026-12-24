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
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Rule
import org.junit.Test
import uniffi.origami_ffi.OrigamiCreateRequest
import uniffi.origami_ffi.OrigamiOperationState
import uniffi.origami_ffi.OrigamiScsiAddress

class MachineDiskAddForegroundTest {
    @get:Rule val service = ServiceTestRule()

    @Test fun addsProviderDiskAfterActivityCloses() {
        val args = InstrumentationRegistry.getArguments()
        assumeTrue(args.getString("foregroundImport") == "true")
        assumeTrue(args.getString("class") == "${javaClass.name}#addsProviderDiskAfterActivityCloses")
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val context = instrumentation.targetContext
        val binder = service.bindService(Intent(context, SessionService::class.java)) as SessionService.LocalBinder
        val name = "add-disk-${UUID.randomUUID()}"
        val prom = File(context.cacheDir, "$name.bin").apply { writeBytes(ByteArray(16)) }
        val created = CountDownLatch(1)
        var key: String? = null
        var target: OrigamiScsiAddress? = null
        var failure: Exception? = null
        binder.withCore(onFailure = { failure = it; created.countDown() }) { core ->
            try {
                core.createMachine(OrigamiCreateRequest(name, "fake.1", null, null,
                    prom.absolutePath, null, null, null, null)).use { operation ->
                    check(operation.wait(10_000uL) == OrigamiOperationState.Succeeded)
                    key = operation.resultMachine()
                }
                core.openMachine(requireNotNull(key)).use { target = it.settings().diskTarget }
            } catch (problem: Exception) {
                failure = problem
            } finally {
                created.countDown()
            }
        }
        assertTrue("fake machine setup timed out", created.await(15, TimeUnit.SECONDS))
        failure?.let { throw AssertionError("fake machine setup failed", it) }
        val machine = requireNotNull(key)
        val diskTarget = requireNotNull(target)
        val fixtureId = UUID.randomUUID().toString()
        val fixture = Uri.parse("content://${instrumentation.context.packageName}.media.fixture.provider/add-disk/$fixtureId")
        val staging = File(context.filesDir, "media-staging")
        val before = staging.listFiles()?.map { it.name }.orEmpty().toSet()
        val copiedDisk = File(context.filesDir, "machines/$name/drives/disk.img")
        val observations = mutableListOf<String>()
        var controller: MachineImportViewModel? = null
        var completed = false
        fun describe(): String {
            val status = controller?.status?.value
            val state = if (status is MachineImportStatus.Finished) {
                "Finished(${status.kind}, ${status.result.javaClass.simpleName})"
            } else status.toString()
            val stage = staging.listFiles()?.firstOrNull { it.name !in before }
            val partial = stage?.resolve("disk.img.partial")?.takeIf { it.exists() }?.length()
            val staged = stage?.resolve("disk.img")?.takeIf { it.exists() }?.length()
            return "status=$state stagePresent=${stage != null} partialBytes=$partial stagedBytes=$staged copiedDisk=${copiedDisk.exists()}"
        }
        fun record(message: String) {
            observations.add(message)
            android.util.Log.i("OrigamiDiskAddTest", message)
        }
        fun fixtureCall(method: String) = requireNotNull(context.contentResolver.call(fixture, method, fixtureId, null))
        var fixtureReady = false
        try {
            fixtureCall("add-disk-reset")
            fixtureReady = true
            ActivityScenario.launch(MainActivity::class.java).use { scenario ->
                scenario.onActivity { activity ->
                    controller = MachineImportViewModel.get(activity.application)
                    controller?.startDiskAdd(machine, diskTarget, fixture)
                    record("after start: lifecycle=${activity.lifecycle.currentState} ${describe()}")
                }
                val startedDeadline = SystemClock.uptimeMillis() + 10000
                var started = fixtureCall("add-disk-state").getBoolean("started")
                while (!started && SystemClock.uptimeMillis() < startedDeadline) {
                    SystemClock.sleep(20)
                    started = fixtureCall("add-disk-state").getBoolean("started")
                }
                record("before close: providerStarted=$started ${describe()}")
                assertTrue("provider did not begin: $observations", started)
            }
            record("after close: ${describe()}")
            assertTrue("transfer ended before release: $observations", controller?.status?.value?.active == true)
            fixtureCall("add-disk-release")
            val deadline = SystemClock.uptimeMillis() + 30000
            while (controller?.status?.value !is MachineImportStatus.Finished && SystemClock.uptimeMillis() < deadline) {
                SystemClock.sleep(20)
            }
            record("after release: ${describe()}")
            val finished = (controller?.status?.value as? MachineImportStatus.Finished)?.result
            assertTrue("disk add failed: ${(finished as? MachineImportResult.Failed)?.message}; $observations", finished is MachineImportResult.DiskAdded)
            assertArrayEquals(byteArrayOf(1, 2, 3, 4), copiedDisk.readBytes())
            instrumentation.runOnMainSync { controller?.consume(requireNotNull(finished)) }
            completed = true
        } finally {
            var fixtureFailure: Exception? = null
            if (fixtureReady) {
                try { fixtureCall("add-disk-release") } catch (failure: Exception) { fixtureFailure = failure }
            }
            if (!completed) {
                instrumentation.runOnMainSync { controller?.cancel() }
                val deadline = SystemClock.uptimeMillis() + 10000
                while (controller?.status?.value?.active == true && SystemClock.uptimeMillis() < deadline) SystemClock.sleep(20)
            }
            var fixtureReleased = !fixtureReady
            if (fixtureReady) {
                try {
                    val releasedDeadline = SystemClock.uptimeMillis() + 5000
                    var active = fixtureCall("add-disk-state").getBoolean("active")
                    while (active && SystemClock.uptimeMillis() < releasedDeadline) {
                        SystemClock.sleep(20)
                        active = fixtureCall("add-disk-state").getBoolean("active")
                    }
                    fixtureReleased = !active
                } catch (failure: Exception) {
                    if (fixtureFailure == null) fixtureFailure = failure
                }
            }
            val removed = CountDownLatch(1)
            var removalFailure: Exception? = null
            binder.withCore(onFailure = { removalFailure = it; removed.countDown() }) { core ->
                try {
                    core.removeMachine(machine)
                } catch (problem: Exception) {
                    removalFailure = problem
                } finally {
                    removed.countDown()
                }
            }
            val removalFinished = removed.await(10, TimeUnit.SECONDS)
            prom.delete()
            assertTrue("test machine removal timed out: $observations", removalFinished)
            removalFailure?.let { throw AssertionError("test machine removal failed: $observations", it) }
            fixtureFailure?.let { throw AssertionError("provider cleanup failed: $observations", it) }
            assertTrue("provider did not release: $observations", fixtureReleased)
        }
    }
}
