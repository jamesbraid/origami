package fans.irix.origami

import android.Manifest
import android.content.Context
import android.content.Intent
import android.os.Build
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isDialog
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToNode
import androidx.test.core.app.ApplicationProvider
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.rule.ServiceTestRule
import java.io.File
import java.util.concurrent.CompletableFuture
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.ExternalResource
import uniffi.origami_ffi.*

private val Dialog = hasAnyAncestor(isDialog())

// The words and buttons of each confirmation are the core's, as the desktops show them.
class CoreAlertsScreenTest {
    @get:Rule(order = 0) val preferences = object : ExternalResource() {
        override fun before() {
            ApplicationProvider.getApplicationContext<Context>()
                .getSharedPreferences(PreferenceKeys.FILE, Context.MODE_PRIVATE).edit()
                .clear().putBoolean(PreferenceKeys.POWER_NOTE_SEEN, true).commit()
        }
    }
    @get:Rule(order = 1) val service = ServiceTestRule()
    @get:Rule(order = 2) val compose = createAndroidComposeRule<MainActivity>()

    private val context = ApplicationProvider.getApplicationContext<Context>()
    private val binder by lazy { service.bindService(Intent(context, SessionService::class.java)) as SessionService.LocalBinder }

    private fun <T> onCore(block: (OrigamiCore) -> T): T {
        val result = CompletableFuture<T>()
        binder.withCore(onFailure = { result.completeExceptionally(it) }) { core ->
            result.complete(block(core))
        }
        return result.get(10, TimeUnit.SECONDS)
    }

    private fun state(key: String): OrigamiMachineState = onCore { core -> core.openMachine(key).use { it.view().state } }

    // Nothing is sent when the condition stays false for the whole bounded window.
    private fun assertNever(windowMs: Long, what: String, condition: () -> Boolean) {
        val end = System.nanoTime() + TimeUnit.MILLISECONDS.toNanos(windowMs)
        while (System.nanoTime() < end) {
            assertTrue(what, !condition())
            compose.waitForIdle()
        }
    }

    private fun resets(key: String): Int = onCore { core ->
        core.openMachine(key).use { it.diagnosticsReport("", 0uL, 0uL).text }
    }.let { text -> Regex("""Resets\D*(\d+)""").find(text)?.groupValues?.get(1)?.toInt() ?: 0 }

    private fun runningMachine(name: String): String {
        if (Build.VERSION.SDK_INT >= 33) {
            InstrumentationRegistry.getInstrumentation().uiAutomation.grantRuntimePermission(
                context.packageName, Manifest.permission.POST_NOTIFICATIONS,
            )
        }
        val key = onCore { core ->
            val prom = File(context.cacheDir, "alerts-prom.bin").apply { writeBytes(ByteArray(16)) }
            val operation = core.createMachine(OrigamiCreateRequest(name, "fake.1", null, null,
                prom.absolutePath, null, null, null, null))
            assertEquals(OrigamiOperationState.Succeeded, operation.wait(10_000uL))
            requireNotNull(operation.resultMachine())
        }
        context.startForegroundService(Intent(context, SessionService::class.java).apply {
            action = SessionService.ACTION_START
            putExtra(SessionService.EXTRA_MACHINE, key)
        })
        compose.waitUntil(30_000) { state(key) == OrigamiMachineState.RUNNING }
        compose.waitUntil(10_000) { compose.onAllNodesWithText(name).fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithTag("machine-list").performScrollToNode(hasText(name))
        compose.onNodeWithText(name).performClick()
        compose.waitUntil(30_000) {
            compose.onAllNodesWithTag("guest-toolbar-more").fetchSemanticsNodes().isNotEmpty() ||
                compose.onAllNodesWithTag("guest-toolbar-expand").fetchSemanticsNodes().isNotEmpty()
        }
        return key
    }

    private fun stop(key: String) {
        context.startService(Intent(context, SessionService::class.java).apply {
            action = SessionService.ACTION_STOP
            putExtra(SessionService.EXTRA_MACHINE, key)
        })
    }

    // A phone folds Reset and Power off into the power menu; a tablet has Reset under More and Power off on the toolbar.
    private val compact get() = compose.activity.resources.configuration.screenWidthDp < 600

    private fun chooseReset() {
        compose.revealGuestToolbar()
        if (compact) compose.onNodeWithTag("guest-toolbar-power").performClick() else compose.openGuestMore()
        compose.onNodeWithText(origamiUiString(OrigamiUiString.RESET)).performClick()
    }

    private fun choosePowerOff() {
        compose.revealGuestToolbar()
        compose.onNodeWithTag("guest-toolbar-power").performClick()
        if (compact) compose.onNodeWithText(origamiUiString(OrigamiUiString.POWER_OFF)).performClick()
    }

    @Test fun resetAsksFirstAndCancelSendsNothing() {
        assumeTrue(InstrumentationRegistry.getArguments().getString("fakeRenderer") == "true")
        val name = "Alerts ${System.nanoTime()}"
        val key = runningMachine(name)
        try {
            val alert = origamiAlert(OrigamiAlertKind.Reset(name), OrigamiPlatform.ANDROID)
            chooseReset()
            compose.onNode(hasText(alert.title) and Dialog).assertExists()
            compose.onNode(hasText(alert.body) and Dialog).assertExists()
            compose.onNode(hasText(origamiUiString(OrigamiUiString.CANCEL)) and Dialog).performClick()
            compose.onNode(hasText(alert.title) and Dialog).assertDoesNotExist()
            assertNever(2_000, "Cancel must not reset the machine") { resets(key) > 0 }

            chooseReset()
            compose.onNode(hasText(alert.buttons.last().label) and Dialog).performClick()
            compose.waitUntil(10_000) { resets(key) == 1 }
        } finally {
            stop(key)
        }
    }

    @Test fun powerOffCarriesTheCoresWarning() {
        assumeTrue(InstrumentationRegistry.getArguments().getString("fakeRenderer") == "true")
        val name = "Alerts ${System.nanoTime()}"
        val key = runningMachine(name)
        try {
            val alert = origamiAlert(OrigamiAlertKind.PowerOff(name), OrigamiPlatform.ANDROID)
            choosePowerOff()
            compose.onNode(hasText(alert.title) and Dialog).assertExists()
            compose.onNode(hasText(alert.body) and Dialog).assertExists()
            compose.onNode(hasText(origamiUiString(OrigamiUiString.CANCEL)) and Dialog).performClick()
            assertNever(2_000, "Cancel must not power the machine off") { state(key) != OrigamiMachineState.RUNNING }
        } finally {
            stop(key)
        }
    }
}

class DetachDriveAlertTest {
    @get:Rule val compose = createComposeRule()

    @Test fun detachAsksWithTheCoresWordsForTheDrivesTitle() {
        val settings = OrigamiMachineSettings(
            1u, "r4400", "R4400", 1u, listOf(1u), 128u,
            listOf(64u, 128u), emptyList(), listOf(OrigamiDriveSetting("scsi0:2", "disk", 0u, 2u, "/x/second.img", false)),
            1u, 6u,
            OrigamiNetworkSetting(OrigamiNetworkMode.NONE, null, null, null, "", null, "", "", emptyList()),
            emptyList(), emptyList(), "a", emptyList(), hostGpu = false,
        )
        var change: OrigamiChange? = null
        compose.setContent {
            AndroidMachineSettings(
                name = "Indy", model = "Indy", settings = settings, locked = false, busy = false, expanded = false,
                networkModes = emptyList(), bootConsole = OrigamiBootConsole.SCREEN,
                onChange = { change = it }, onNetwork = {}, onPowerOff = {}, onBack = {},
                driveRows = listOf(OrigamiDriveRow("scsi0:2", "Disk 2", "second.img")),
                initialPane = 3,
            )
        }
        val alert = origamiAlert(OrigamiAlertKind.DetachDrive("Disk 2"), OrigamiPlatform.ANDROID)
        compose.onNodeWithText(origamiUiString(OrigamiUiString.DETACH)).performClick()
        compose.onNode(hasText(alert.title) and Dialog).assertExists()
        compose.onNode(hasText(alert.body) and Dialog).assertExists()
        compose.onNode(hasText(origamiUiString(OrigamiUiString.CANCEL)) and Dialog).performClick()
        compose.runOnIdle { assertNull(change) }

        compose.onNodeWithText(origamiUiString(OrigamiUiString.DETACH)).performClick()
        compose.onNode(hasText(origamiUiString(OrigamiUiString.DETACH)) and Dialog).performClick()
        compose.runOnIdle { assertEquals(OrigamiChange.DetachDrive("scsi0:2"), change) }
    }
}
