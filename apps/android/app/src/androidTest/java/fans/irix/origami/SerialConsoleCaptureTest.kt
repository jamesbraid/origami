package fans.irix.origami

import android.content.Context
import android.content.res.Configuration
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.test.core.app.ApplicationProvider
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Rule
import org.junit.Test
import uniffi.origami_ffi.OrigamiCore
import uniffi.origami_ffi.OrigamiCreateRequest
import uniffi.origami_ffi.OrigamiMachine
import uniffi.origami_ffi.OrigamiMachineState
import uniffi.origami_ffi.OrigamiOperationState
import uniffi.origami_ffi.OrigamiStopKind

class SerialConsoleCaptureTest {
    @get:Rule val compose = composeRule()

    @Test fun capturesConnectedEmptyAndDisconnectedInBothThemes() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val context = ApplicationProvider.getApplicationContext<Context>()
        val layout = captureWindow()
        val expanded = context.resources.configuration.screenWidthDp >= 600
        require(layout == "compact" || layout == "expanded")
        // A window argument must describe the window the device shows; with none, the layout is read from it.
        InstrumentationRegistry.getArguments().getString("window")?.let { assertEquals(it == "expanded", expanded) }
        val root = File(context.cacheDir, "serial-capture-${System.nanoTime()}").apply { mkdirs() }
        val prom = File(root, "prom.bin").apply { writeBytes(ByteArray(16)) }
        val core = openAndroidCore(root.absolutePath, context.applicationInfo.nativeLibraryDir,
            root.absolutePath, "", context.cacheDir.absolutePath, null)
        var machine: OrigamiMachine? = null
        val selected = mutableStateOf<OrigamiMachine?>(null)
        val dark = mutableStateOf(false)
        val directory = File(requireNotNull(context.getExternalFilesDir(null)), "serial-state-captures")
        assertTrue(directory.isDirectory || directory.mkdirs())
        compose.setContent {
            val configuration = Configuration(LocalConfiguration.current).apply {
                uiMode = (uiMode and Configuration.UI_MODE_NIGHT_MASK.inv()) or
                    if (dark.value) Configuration.UI_MODE_NIGHT_YES else Configuration.UI_MODE_NIGHT_NO
            }
            CompositionLocalProvider(LocalConfiguration provides configuration) {
                OrigamiTheme {
                    Box(Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing)) {
                        selected.value?.let { SerialConsole(it) }
                    }
                }
            }
        }
        // Null until the terminal has composed, so a wait on its text cannot pass on a missing node.
        fun text(): String? = compose.onAllNodesWithTag("serial-terminal", useUnmergedTree = true).fetchSemanticsNodes()
            .firstOrNull()?.config?.let { it.getOrNull(SemanticsProperties.ContentDescription).orEmpty().joinToString("") }
        fun capture(state: String) {
            for (night in listOf(false, true)) {
                compose.runOnIdle { dark.value = night }
                compose.onNodeWithTag("serial-terminal", useUnmergedTree = true).assertIsDisplayed()
                compose.waitForIdle()
                val screenshot = requireNotNull(instrumentation.uiAutomation.takeScreenshot())
                try {
                    val theme = if (night) "dark" else "light"
                    screenshot.writePng(File(directory, "serial-$state-$layout-$theme.png"))
                } finally { screenshot.recycle() }
            }
        }
        try {
            assumeTrue(core.engines().any { it.id == "fake" })
            val operation = core.createMachine(OrigamiCreateRequest("Serial capture", "fake.1", null, null,
                prom.absolutePath, null, null, null, null))
            assertEquals(OrigamiOperationState.Succeeded, operation.wait(10_000uL))
            val started = core.startMachine(requireNotNull(operation.resultMachine()))
            machine = started
            compose.runOnIdle { selected.value = started }
            compose.waitUntil(10_000) { text()?.contains("fake console") == true }
            assertTrue(started.view().console.connected)
            capture("connected")
            started.consoleSend("\u001b[2J\u001b[H".toByteArray())
            compose.waitUntil(10_000) { text()?.isBlank() == true }
            assertTrue(started.view().console.connected)
            capture("empty")
            assertEquals(OrigamiOperationState.Succeeded, started.stop(OrigamiStopKind.FORCE).wait(10_000uL))
            compose.waitUntil(10_000) { !started.view().console.connected }
            val reason = requireNotNull(started.view().console.downReason)
            compose.waitUntil(10_000) { compose.onAllNodesWithText(reason).fetchSemanticsNodes().isNotEmpty() }
            compose.onNodeWithText(reason).assertIsDisplayed()
            capture("disconnected")
        } finally {
            compose.runOnIdle { selected.value = null }
            compose.waitForIdle()
            machine?.let {
                if (it.view().state == OrigamiMachineState.RUNNING) it.stop(OrigamiStopKind.FORCE).wait(10_000uL)
                it.close()
            }
            core.shutdown()
            core.close()
        }
    }
}
