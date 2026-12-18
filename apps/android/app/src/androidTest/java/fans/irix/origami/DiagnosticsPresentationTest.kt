package fans.irix.origami

import android.content.ClipboardManager
import android.content.res.Configuration
import android.os.SystemClock
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.SemanticsNodeInteraction
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.unit.dp
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import uniffi.origami_ffi.origamiDiagnosticsGroups
import uniffi.origami_ffi.origamiDiagnosticsText
import uniffi.origami_ffi.OrigamiDiagnosticsFold
import uniffi.origami_ffi.OrigamiDiagnosticsGroup
import uniffi.origami_ffi.OrigamiMachineState
import uniffi.origami_ffi.OrigamiMachineSummary

class DiagnosticsPresentationTest {
    @get:Rule val compose = composeRule()
    private val machine = OrigamiMachineSummary(
        "test", "Test Octane", "octane2", "Octane2", null, null, emptyList(),
        true, true, 1u, 256u, OrigamiMachineState.RUNNING, null, false, null,
    )

    // The dialog window and a state change both reach the screen on a frame the test clock has to advance.
    private fun awaitDisplayed(node: SemanticsNodeInteraction): SemanticsNodeInteraction {
        compose.waitUntil("the node is displayed", 10_000) { runCatching { node.assertIsDisplayed() }.isSuccess }
        return node
    }

    @Test fun phoneWaitsForReportThenCopiesIt() {
        val report = mutableStateOf<List<OrigamiDiagnosticsGroup>?>(null)
        compose.setContent { AndroidDiagnostics(machine, report.value, expanded = false, onClose = {}) }
        compose.onNodeWithText("Test Octane").assertIsDisplayed()
        compose.onNodeWithText("Running").assertIsDisplayed()
        compose.onNodeWithText("Copy report").assertDoesNotExist()

        val measured = listOf(
            OrigamiDiagnosticsGroup(
                machine.name, "Imported lines=32\nCPU-copied pixel bytes=0\n",
                OrigamiDiagnosticsFold("Command line", "qemu -S"),
            ),
        )
        compose.runOnIdle { report.value = measured }
        compose.onNodeWithText("qemu -S").assertDoesNotExist()
        awaitDisplayed(compose.onNodeWithText("Copy report")).performClick()
        compose.runOnIdle {
            val context = InstrumentationRegistry.getInstrumentation().targetContext
            val clip = context.getSystemService(ClipboardManager::class.java).primaryClip
            assertEquals(origamiDiagnosticsText(measured), clip?.getItemAt(0)?.text?.toString())
        }
        compose.onNodeWithText("Command line").performClick()
        compose.onNodeWithText("qemu -S").assertIsDisplayed()
    }

    @Test fun noMachineShowsAndCopiesCoreGroups() {
        val groups = origamiDiagnosticsGroups("Origami fixture\nAndroid fixture\n", "Android host fixture", null)
        assertEquals(listOf("Versions", "This computer"), groups.map { it.title })
        assertTrue(groups.first().text.contains("Origami fixture"))
        val report = origamiDiagnosticsText(groups)
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val context = instrumentation.targetContext
        val expanded = context.resources.configuration.screenWidthDp >= 600
        val layout = if (expanded) "expanded" else "compact"
        val directory = File(context.filesDir, "diagnostics-captures")
        assertTrue(directory.isDirectory || directory.mkdirs())
        val dark = mutableStateOf(false)
        compose.setContent {
            val configuration = Configuration(LocalConfiguration.current).apply {
                val night = if (dark.value) Configuration.UI_MODE_NIGHT_YES else Configuration.UI_MODE_NIGHT_NO
                uiMode = (uiMode and Configuration.UI_MODE_NIGHT_MASK.inv()) or night
            }
            CompositionLocalProvider(LocalConfiguration provides configuration) {
                OrigamiTheme {
                    Surface(Modifier.fillMaxSize()) {
                        AndroidDiagnostics(null, groups, expanded, onClose = {})
                    }
                }
            }
        }
        for (night in listOf(false, true)) {
            compose.runOnIdle { dark.value = night }
            compose.onNodeWithText("Test Octane").assertDoesNotExist()
            if (expanded) compose.onNodeWithTag("diagnostics-dialog").assertIsDisplayed()
            else compose.onNodeWithTag("diagnostics-dialog").assertDoesNotExist()
            compose.onNodeWithText("Copy report").assertIsDisplayed()
            compose.waitForIdle()
            SystemClock.sleep(600)
            val theme = if (night) "dark" else "light"
            val screenshot = instrumentation.uiAutomation.takeScreenshot()
                ?: error("Could not capture Diagnostics")
            try {
                screenshot.writePng(File(directory, "diagnostics-$layout-$theme-no-machine.png"))
            } finally {
                screenshot.recycle()
            }
        }
        for (night in listOf(false, true)) {
            compose.runOnIdle { dark.value = night }
            compose.onNodeWithText("Copy report").performClick()
            compose.runOnIdle {
                val copied = context.getSystemService(ClipboardManager::class.java).primaryClip?.getItemAt(0)?.text.toString()
                assertEquals(report, copied)
                assertTrue(copied.contains("Versions"))
                assertTrue(copied.contains("Origami fixture"))
                assertTrue(copied.contains("This computer"))
            }
        }
    }

    @Test fun failureIsShownWithoutCopyAction() {
        compose.setContent {
            AndroidDiagnostics(null, null, expanded = false, onClose = {}, failure = "Service unavailable")
        }
        compose.onNodeWithText("Service unavailable").assertIsDisplayed()
        compose.onNodeWithText("Copy report").assertDoesNotExist()
    }

    @Test fun capturesDiagnosticsInBothThemes() {
        val layout = InstrumentationRegistry.getArguments().getString("diagnosticsCapture") ?: captureWindow()
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val width = instrumentation.targetContext.resources.configuration.screenWidthDp
        val expanded = width >= 600
        if (InstrumentationRegistry.getArguments().getString("diagnosticsCapture") != null) {
            assertEquals("window width was $width dp", layout == "expanded", expanded)
        }
        val dark = mutableStateOf(false)
        val report = mutableStateOf<List<OrigamiDiagnosticsGroup>?>(null)
        val directory = File(instrumentation.targetContext.filesDir, "diagnostics-captures")
        assertTrue(directory.isDirectory || directory.mkdirs())
        val sample = "Device=Android fixture\nAndroid API=36\n" +
            "Display path=GPU import requested\nFrames=12\n" +
            "Imported lines=5760\nCPU-copied pixel bytes=0"
        compose.setContent {
            val configuration = Configuration(LocalConfiguration.current).apply {
                val night = if (dark.value) Configuration.UI_MODE_NIGHT_YES else Configuration.UI_MODE_NIGHT_NO
                uiMode = (uiMode and Configuration.UI_MODE_NIGHT_MASK.inv()) or night
            }
            CompositionLocalProvider(LocalConfiguration provides configuration) {
                OrigamiTheme {
                    Surface(Modifier.fillMaxSize()) {
                        AndroidDiagnostics(machine, report.value, expanded, onClose = {})
                    }
                }
            }
        }

        for (night in listOf(false, true)) {
            for (loaded in listOf(false, true)) {
                compose.runOnIdle {
                    dark.value = night
                    report.value = if (loaded) listOf(OrigamiDiagnosticsGroup(machine.name, sample, null)) else null
                }
                compose.onNodeWithText("Test Octane").assertIsDisplayed()
                if (expanded) compose.onNodeWithTag("diagnostics-dialog").assertIsDisplayed()
                else compose.onNodeWithTag("diagnostics-dialog").assertDoesNotExist()
                val copy = compose.onNodeWithText("Copy report")
                if (loaded) awaitDisplayed(copy) else copy.assertDoesNotExist()
                compose.waitForIdle()
                SystemClock.sleep(600)
                val theme = if (night) "dark" else "light"
                val state = if (loaded) "populated" else "loading"
                val file = File(directory, "diagnostics-$layout-$theme-$state.png")
                val screenshot = instrumentation.uiAutomation.takeScreenshot()
                    ?: error("Could not capture Diagnostics")
                try {
                    screenshot.writePng(file)
                } finally {
                    screenshot.recycle()
                }
            }
        }
    }

    @Test fun tabletKeepsUnderlyingPageAndClosesDialog() {
        val show = mutableStateOf(true)
        compose.setContent {
            Text("Machine details", Modifier.testTag("details-under-diagnostics"))
            if (show.value) {
                val groups = listOf(OrigamiDiagnosticsGroup(machine.name, "Display path=Unavailable", null))
                AndroidDiagnostics(machine, groups, expanded = true, onClose = { show.value = false })
            }
        }
        compose.onNodeWithTag("details-under-diagnostics").assertExists()
        val dialog = awaitDisplayed(compose.onNodeWithTag("diagnostics-dialog"))
        val limit = with(compose.density) { 560.dp.roundToPx() }
        assertTrue(dialog.fetchSemanticsNode().size.width <= limit)
        compose.onNodeWithContentDescription("Close").performClick()
        compose.onNodeWithTag("diagnostics-dialog").assertDoesNotExist()
        compose.onNodeWithTag("details-under-diagnostics").assertIsDisplayed()
    }
}
