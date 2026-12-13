package fans.irix.origami

import android.app.NotificationManager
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
import org.junit.Assume.assumeFalse
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.origami_ffi.*

@RunWith(AndroidJUnit4::class)
class SessionServiceTest {
    @get:Rule val service = ServiceTestRule()

    @Test fun exposesSharedCoreOnWorkerThread() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val binder = service.bindService(Intent(context, SessionService::class.java)) as SessionService.LocalBinder
        val done = CountDownLatch(1)
        var engine: String? = null
        binder.withCore { core ->
            engine = core.engines().single().id
            done.countDown()
        }
        assertTrue("core callback timed out", done.await(10, TimeUnit.SECONDS))
        assertEquals("fake", engine)
    }

    @Test fun foregroundStartKeepsRunningWithNotificationsDeniedAndHonorsBackgroundPause() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        assumeFalse("run with notifications denied", context.getSystemService(NotificationManager::class.java).areNotificationsEnabled())
        val binder = service.bindService(Intent(context, SessionService::class.java)) as SessionService.LocalBinder
        val created = CountDownLatch(1)
        var key: String? = null
        binder.withCore { core ->
            val prom = File(context.cacheDir, "service-prom.bin").apply { writeBytes(ByteArray(16)) }
            val operation = core.createMachine(OrigamiCreateRequest(
                "Session ${System.nanoTime()}", "fake.1", null, null,
                prom.absolutePath, null, null, null, null,
            ))
            operation.wait(10_000uL)
            key = operation.resultMachine()
            created.countDown()
        }
        assertTrue("machine creation timed out", created.await(10, TimeUnit.SECONDS))
        val machine = requireNotNull(key)
        val changed = CountDownLatch(1)
        val listener: () -> Unit = { changed.countDown() }
        binder.addListener(listener)
        context.startForegroundService(Intent(context, SessionService::class.java).apply {
            action = SessionService.ACTION_START
            putExtra(SessionService.EXTRA_MACHINE, machine)
        })
        val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(10)
        var running = false
        var lastState = "not checked"
        while (!running && System.nanoTime() < deadline) {
            val checked = CountDownLatch(1)
            binder.withCore { core ->
                val view = core.openMachine(machine).view()
                lastState = "${view.state}: ${view.reason}; start=${view.startError}; last=${view.lastError}"
                running = view.state == OrigamiMachineState.RUNNING
                checked.countDown()
            }
            assertTrue("state check timed out", checked.await(2, TimeUnit.SECONDS))
            if (!running) Thread.sleep(50)
        }
        assertTrue("machine did not start: $lastState", running)
        assertTrue("machine event was not delivered", changed.await(10, TimeUnit.SECONDS))
        binder.removeListener(listener)
        val preferences = context.getSharedPreferences(PreferenceKeys.FILE, Context.MODE_PRIVATE)
        val previous = preferences.all[PreferenceKeys.PAUSE_IN_BACKGROUND] as? Boolean
        fun awaitState(expected: OrigamiMachineState) {
            val limit = System.nanoTime() + TimeUnit.SECONDS.toNanos(10)
            var state: OrigamiMachineState? = null
            while (state != expected && System.nanoTime() < limit) {
                val checked = CountDownLatch(1)
                binder.withCore { core ->
                    core.openMachine(machine).use { state = it.view().state }
                    checked.countDown()
                }
                assertTrue("state check timed out", checked.await(2, TimeUnit.SECONDS))
                if (state != expected) Thread.sleep(50)
            }
            assertEquals(expected, state)
        }
        val background = Any()
        val firstWindow = Any()
        val secondWindow = Any()
        try {
            preferences.edit().remove(PreferenceKeys.PAUSE_IN_BACKGROUND).apply()
            binder.onUiHidden(background)
            awaitState(OrigamiMachineState.RUNNING)
            preferences.edit().putBoolean(PreferenceKeys.PAUSE_IN_BACKGROUND, true).apply()
            binder.onUiHidden(background)
            awaitState(OrigamiMachineState.PAUSED)
            binder.onUiVisible(background)
            awaitState(OrigamiMachineState.RUNNING)
            binder.onUiVisible(firstWindow)
            binder.onUiVisible(secondWindow)
            binder.onUiHidden(background)
            binder.onUiHidden(firstWindow)
            awaitState(OrigamiMachineState.RUNNING)
            binder.onUiHidden(secondWindow)
            awaitState(OrigamiMachineState.PAUSED)
            binder.onUiVisible(firstWindow)
            awaitState(OrigamiMachineState.RUNNING)
            binder.onUiVisible(background)
            binder.onUiHidden(firstWindow)
        } finally {
            binder.onUiVisible(background)
            binder.onUiHidden(firstWindow)
            binder.onUiHidden(secondWindow)
            preferences.edit().apply {
                if (previous == null) remove(PreferenceKeys.PAUSE_IN_BACKGROUND)
                else putBoolean(PreferenceKeys.PAUSE_IN_BACKGROUND, previous)
            }.apply()
        }
        context.startService(Intent(context, SessionService::class.java).apply {
            action = SessionService.ACTION_STOP
            putExtra(SessionService.EXTRA_MACHINE, machine)
        })
        val stoppedDeadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(10)
        var stopped = false
        while (!stopped && System.nanoTime() < stoppedDeadline) {
            val checked = CountDownLatch(1)
            binder.withCore { core ->
                stopped = core.openMachine(machine).view().state in setOf(
                    OrigamiMachineState.NOT_RUNNING, OrigamiMachineState.EXITED,
                )
                checked.countDown()
            }
            assertTrue("stop state check timed out", checked.await(2, TimeUnit.SECONDS))
            if (!stopped) Thread.sleep(50)
        }
        assertTrue("machine did not stop", stopped)
        val recreated = CountDownLatch(1)
        binder.withCore { core ->
            val prom = File(context.cacheDir, "service-prom-2.bin").apply { writeBytes(ByteArray(16)) }
            val operation = core.createMachine(OrigamiCreateRequest(
                "Next ${System.nanoTime()}", "fake.1", null, null,
                prom.absolutePath, null, null, null, null,
            ))
            operation.wait(10_000uL)
            key = operation.resultMachine()
            recreated.countDown()
        }
        assertTrue("second creation timed out", recreated.await(10, TimeUnit.SECONDS))
        val next = requireNotNull(key)
        context.startForegroundService(Intent(context, SessionService::class.java).apply {
            action = SessionService.ACTION_START
            putExtra(SessionService.EXTRA_MACHINE, next)
        })
        val nextDeadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(10)
        var nextRunning = false
        while (!nextRunning && System.nanoTime() < nextDeadline) {
            val checked = CountDownLatch(1)
            binder.withCore { core ->
                nextRunning = core.openMachine(next).view().state in setOf(OrigamiMachineState.RUNNING, OrigamiMachineState.PAUSED)
                checked.countDown()
            }
            assertTrue("second state check timed out", checked.await(2, TimeUnit.SECONDS))
            if (!nextRunning) Thread.sleep(50)
        }
        assertTrue("second machine did not start after stop", nextRunning)
        context.stopService(Intent(context, SessionService::class.java))
    }

}
