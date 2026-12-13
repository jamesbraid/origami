package fans.irix.origami

import android.content.Context
import android.content.Intent
import android.util.Log
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.rule.ServiceTestRule
import java.io.File
import java.util.concurrent.CompletableFuture
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.origami_ffi.*

/** Powers off a real Octane2 through the session service, as the Power off button does. */
@RunWith(AndroidJUnit4::class)
class HardwarePowerOffTest {
    @get:Rule val service = ServiceTestRule()
    private val context = ApplicationProvider.getApplicationContext<Context>()
    private val intent get() = Intent(context, SessionService::class.java)
    private val args = InstrumentationRegistry.getArguments()

    @Test fun qemuOctane2PowersOff() = powerOff()

    // Another core call stuck on the service's worker must not hold the power off back.
    @Test fun qemuOctane2PowersOffWhileTheServiceIsBusy() = powerOff(busyWorker = true)

    private fun powerOff(busyWorker: Boolean = false) {
        assumeTrue(args.getString("privateGuestDisplay") == "octane2")
        val stopSeconds = args.getString("privateGuestStopSeconds")?.toLong() ?: 60L
        val fixture = File(context.filesDir, "fixture")
        val prom = File(fixture, "ip30prom.bin")
        val disk = File(fixture, "octane.chd")
        assertTrue("fixtures missing", prom.isFile && disk.isFile)
        val binder = service.bindService(intent) as SessionService.LocalBinder
        val key = core(binder, 900) { core ->
            core.setAndroidMemoryInfo(androidHostMemory(context))
            val request = OrigamiCreateRequest("Power off ${System.nanoTime()}", "octane2.1", null, null,
                prom.absolutePath, null, "qemu", OrigamiSystemDisk.Image(disk.absolutePath, false, true), null)
            val key = core.createMachine(request).use { create ->
                assertEquals(OrigamiOperationState.Succeeded, create.wait(900_000uL))
                requireNotNull(create.resultMachine())
            }
            core.openMachine(key).use { it.setNetwork(OrigamiNetworkMode.NONE, "", null, null) }
            key
        }
        try {
            command(key, SessionService.ACTION_START)
            await("the machine runs", 300) { state(binder, key) == OrigamiMachineState.RUNNING }
            if (busyWorker) {
                val release = CountDownLatch(1)
                binder.withCore { release.await(10, TimeUnit.MINUTES) }
                try {
                    stopAndAwait(binder, key, stopSeconds)
                } finally {
                    release.countDown()
                }
                return
            }
            val handle = core(binder) { core -> core.openMachine(key).use { it.framePlaneHandle().toLong() } }
            ActivityScenario.launch(MainActivity::class.java).use { scenario ->
                val attached = CountDownLatch(1)
                val frames = AtomicInteger()
                val error = AtomicInteger()
                lateinit var surface: FrameSurface
                scenario.onActivity { activity ->
                    surface = FrameSurface(activity, handle,
                        onPresented = { frames.incrementAndGet() }, onError = { error.set(it) }) { attached.countDown() }
                    activity.setContentView(surface)
                }
                assertTrue("display attachment timed out", attached.await(60, TimeUnit.SECONDS))
                await("a frame is presented", 300) { frames.get() > 0 }
                stopAndAwait(binder, key, stopSeconds)
                scenario.onActivity { it.setContentView(android.view.View(it)) }
            }
            NativeDisplay.releaseMachine(handle)
        } finally {
            context.stopService(intent)
        }
    }

    private fun stopAndAwait(binder: SessionService.LocalBinder, key: String, seconds: Long) {
        val asked = System.nanoTime()
        command(key, SessionService.ACTION_STOP)
        await("the machine powers off", seconds) { !binder.owns(key) }
        Log.i("OrigamiPowerOff", "stopped in " +
            "${TimeUnit.NANOSECONDS.toMillis(System.nanoTime() - asked)} ms")
    }

    private fun command(key: String, action: String) {
        val command = intent.setAction(action).putExtra(SessionService.EXTRA_MACHINE, key)
        if (action == SessionService.ACTION_START) context.startForegroundService(command)
        else context.startService(command)
    }

    private fun state(binder: SessionService.LocalBinder, key: String) =
        core(binder) { it.openMachine(key).use { machine -> machine.view().state } }

    private fun <T> core(binder: SessionService.LocalBinder, seconds: Long = 10, action: (OrigamiCore) -> T): T {
        val result = CompletableFuture<T>()
        binder.withCore(onFailure = { result.completeExceptionally(it) }) {
            runCatching { action(it) }.fold(result::complete, result::completeExceptionally)
        }
        return result.get(seconds, TimeUnit.SECONDS)
    }

    private fun await(description: String, seconds: Long, condition: () -> Boolean) {
        val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(seconds)
        do {
            if (condition()) return
            Thread.sleep(100)
        } while (System.nanoTime() < deadline)
        error("Timed out after $seconds s waiting for $description")
    }
}

