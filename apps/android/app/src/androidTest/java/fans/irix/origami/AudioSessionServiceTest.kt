package fans.irix.origami

import android.content.Context
import android.content.Intent
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.rule.ServiceTestRule
import java.io.File
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.origami_ffi.*

@RunWith(AndroidJUnit4::class)
class AudioSessionServiceTest {
    @get:Rule val service = ServiceTestRule()

    @Test fun silentFakeCanPauseAndResume() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val binder = service.bindService(Intent(context, SessionService::class.java)) as SessionService.LocalBinder
        val created = CountDownLatch(1)
        var key: String? = null
        binder.withCore { core ->
            val prom = File(context.cacheDir, "audio-test-prom.bin").apply { writeBytes(ByteArray(16)) }
            val operation = core.createMachine(OrigamiCreateRequest(
                "Audio ${System.nanoTime()}", "fake.1", null, null,
                prom.absolutePath, null, null, null, null,
            ))
            operation.wait(10_000uL)
            key = operation.resultMachine()
            created.countDown()
        }
        assertTrue(created.await(10, TimeUnit.SECONDS))
        val machine = requireNotNull(key)
        fun action(command: String) {
            val intent = Intent(context, SessionService::class.java).setAction(command)
                .putExtra(SessionService.EXTRA_MACHINE, machine)
            if (command == SessionService.ACTION_START) context.startForegroundService(intent) else context.startService(intent)
        }
        fun awaitState(want: OrigamiMachineState) {
            val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(10)
            var state: OrigamiMachineState? = null
            while (state != want && System.nanoTime() < deadline) {
                val checked = CountDownLatch(1)
                binder.withCore { core ->
                    state = core.openMachine(machine).use { it.view().state }
                    checked.countDown()
                }
                assertTrue(checked.await(2, TimeUnit.SECONDS))
                if (state != want) Thread.sleep(50)
            }
            assertEquals(want, state)
        }
        try {
            action(SessionService.ACTION_START)
            awaitState(OrigamiMachineState.RUNNING)
            action(SessionService.ACTION_PAUSE)
            awaitState(OrigamiMachineState.PAUSED)
            action(SessionService.ACTION_RESUME)
            awaitState(OrigamiMachineState.RUNNING)
        } finally {
            context.stopService(Intent(context, SessionService::class.java))
        }
    }
}
