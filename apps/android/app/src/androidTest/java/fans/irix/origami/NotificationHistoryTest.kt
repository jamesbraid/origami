package fans.irix.origami

import android.Manifest
import android.content.pm.PackageManager
import android.content.Context
import android.content.Intent
import android.os.Build
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.test.core.app.ApplicationProvider
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.rule.ServiceTestRule
import androidx.lifecycle.Lifecycle
import java.io.File
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.ExternalResource
import uniffi.origami_ffi.*
import uniffi.origami_ffi.OrigamiAlertText
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiAlertText
import uniffi.origami_ffi.origamiUiString

class NotificationHistoryTest {
    private val context = ApplicationProvider.getApplicationContext<Context>()
    private val prefs get() = context.getSharedPreferences(PreferenceKeys.FILE, Context.MODE_PRIVATE)
    private val instrumentation get() = InstrumentationRegistry.getInstrumentation()
    private val history = PreferenceKeys.NOTIFICATION_HAS_RUN
    private var oldHistory: Boolean? = null
    @get:Rule(order = 0) val setup = object : ExternalResource() {
        override fun before() {
            assumeTrue(Build.VERSION.SDK_INT >= 33)
            assumeTrue(InstrumentationRegistry.getArguments().getString("fakeRenderer") == "true")
            oldHistory = if (prefs.contains(history)) prefs.getBoolean(history, false) else null
            assumeTrue(context.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED)
            prefs.edit().remove(history).commit()
        }
        override fun after() {
            prefs.edit().apply { if (oldHistory == null) remove(history) else putBoolean(history, oldHistory!!) }.commit()
            // Revoking kills instrumentation; the runner restores the grant afterward.
        }
    }
    @get:Rule(order = 1) val service = ServiceTestRule()
    @get:Rule(order = 2) val compose = createAndroidComposeRule<MainActivity>()

    @Test fun deniedBannerStartsAfterARealSessionAndSurvivesRecreation() {
        val binder = service.bindService(Intent(context, SessionService::class.java)) as SessionService.LocalBinder
        val banner = origamiAlertText(OrigamiAlertText.NOTIFICATIONS_ARE_OFF_FOR_ORIGAMI)
        compose.waitUntil(10_000) { compose.onAllNodesWithText(origamiUiString(OrigamiUiString.MACHINES)).fetchSemanticsNodes().isNotEmpty() }
        assertTrue("fresh library must not warn", compose.onAllNodesWithText(banner).fetchSemanticsNodes().isEmpty())
        val root = File(context.filesDir, "machines")
        assertTrue(root.isDirectory || root.mkdirs())
        val fixture = File(root, "notification-history-${System.nanoTime()}")
        assertTrue("fixture directory already exists", fixture.mkdir())
        var selected: String? = null
        var startRequested = false
        try {
            assertTrue(File(fixture, "drives").mkdir())
            assertTrue(File(fixture, "logs").mkdir())
            val state = File(fixture, "state")
            assertTrue(state.mkdir())
            File(state, "nvram0.raw").writeBytes(ByteArray(256))
            File(state, "flash0.raw").writeBytes(ByteArray(4096))
            File(fixture, "machine.toml").writeText("""
                format = 5
                [machine]
                topology = "fake"
                population = [1]
                model = "fake"
                nodes = 1
                cpus_per_node = 1
                memory_per_node = "128MiB"
                [network]
                mode = "none"
                [engine]
                id = "fake"
            """.trimIndent())
            val found = CountDownLatch(1)
            var lookupFailure: Throwable? = null
            binder.withCore(onFailure = { failure -> lookupFailure = failure; found.countDown() }) { core ->
                try {
                    selected = core.listMachines().single { it.key == fixture.canonicalPath }.key
                    core.openMachine(requireNotNull(selected)).use { it.view() }
                } catch (failure: Throwable) {
                    lookupFailure = failure
                } finally {
                    found.countDown()
                }
            }
            assertTrue("fixture lookup timed out", found.await(10, TimeUnit.SECONDS))
            lookupFailure?.let { throw it }
            val machine = requireNotNull(selected)
            context.startForegroundService(Intent(context, SessionService::class.java).setAction(SessionService.ACTION_START).putExtra(SessionService.EXTRA_MACHINE, machine))
            startRequested = true
            instrumentation.waitForIdleSync()
            val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(30)
            var actual: OrigamiMachineState? = null
            while (actual != OrigamiMachineState.RUNNING && actual != OrigamiMachineState.PAUSED && System.nanoTime() < deadline) {
                val checked = CountDownLatch(1)
                binder.withCore { core -> core.openMachine(machine).use { actual = it.view().state }; checked.countDown() }
                assertTrue(checked.await(2, TimeUnit.SECONDS))
                if (actual != OrigamiMachineState.RUNNING && actual != OrigamiMachineState.PAUSED) Thread.sleep(50)
            }
            assertTrue("fake session did not reach active state: $actual", actual == OrigamiMachineState.RUNNING || actual == OrigamiMachineState.PAUSED)
            compose.waitUntil(30_000) { compose.onAllNodesWithText(banner).fetchSemanticsNodes().isNotEmpty() }
            context.startService(Intent(context, SessionService::class.java).setAction(SessionService.ACTION_STOP).putExtra(SessionService.EXTRA_MACHINE, machine))
            compose.waitUntil(30_000) { binder.copyModeFor(machine) == null }
            compose.activityRule.scenario.recreate()
            compose.waitUntil(10_000) { compose.onAllNodesWithText(banner).fetchSemanticsNodes().isNotEmpty() }
            compose.activityRule.scenario.moveToState(Lifecycle.State.STARTED)
            instrumentation.uiAutomation.grantRuntimePermission(context.packageName, Manifest.permission.POST_NOTIFICATIONS)
            compose.activityRule.scenario.moveToState(Lifecycle.State.RESUMED)
            compose.waitUntil(10_000) { compose.onAllNodesWithText(origamiUiString(OrigamiUiString.MACHINES)).fetchSemanticsNodes().isNotEmpty() }
            compose.waitUntil(10_000) { compose.onAllNodesWithText(banner).fetchSemanticsNodes().isEmpty() }
        } finally {
            selected?.takeIf { startRequested }?.let { owned ->
                instrumentation.waitForIdleSync()
                binder.startCancellation(owned)?.invoke()
                context.startService(Intent(context, SessionService::class.java).setAction(SessionService.ACTION_STOP).putExtra(SessionService.EXTRA_MACHINE, owned))
                val stopDeadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(30)
                while (binder.copyModeFor(owned) != null && System.nanoTime() < stopDeadline) Thread.sleep(50)
                assertTrue("owned session did not stop", binder.copyModeFor(owned) == null)
            }
            assertTrue("owned fixture could not be deleted", fixture.deleteRecursively())
        }
    }
}
