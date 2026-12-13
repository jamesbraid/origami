package fans.irix.origami

import android.accessibilityservice.AccessibilityServiceInfo
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.res.Configuration
import android.view.accessibility.AccessibilityNodeInfo
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.CompositionLocalProvider
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.LifecycleRegistry
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.printToLog
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.click
import androidx.compose.ui.test.swipeUp
import androidx.compose.ui.geometry.Offset
import androidx.test.platform.app.InstrumentationRegistry
import androidx.compose.ui.test.performTextInput
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.test.core.app.ApplicationProvider
import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Rule
import org.junit.Test
import uniffi.origami_ffi.OrigamiCore
import uniffi.origami_ffi.OrigamiCreateRequest
import uniffi.origami_ffi.OrigamiMachine
import uniffi.origami_ffi.OrigamiOperationState
import uniffi.origami_ffi.OrigamiMachineState
import uniffi.origami_ffi.OrigamiStopKind
import uniffi.origami_ffi.OrigamiTerminal

class SerialConsoleInstrumentedTest {
    @get:Rule val compose = createComposeRule()

    @Test fun panelShowsFakeGuestOutputAndSendsImeAndControlKeys() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val root = File(context.cacheDir, "serial-${System.nanoTime()}").apply { mkdirs() }
        val prom = File(root, "prom.bin").apply { writeBytes(ByteArray(16)) }
        val core = openAndroidCore(
            root.absolutePath,
            context.applicationInfo.nativeLibraryDir,
            root.absolutePath,
            "",
            context.cacheDir.absolutePath,
            null,
        )
        // Handle drags are measured in cells, so the font size is pinned and its cell width read back.
        context.getSharedPreferences(PreferenceKeys.FILE, Context.MODE_PRIVATE).edit().putFloat(PreferenceKeys.CONSOLE_FONT_SIZE, 14f).commit()
        val cellWidth = serialFontMetrics(context.resources.getFont(R.font.jetbrains_mono_regular),
            14f * context.resources.displayMetrics.density * context.resources.configuration.fontScale).cellWidth
        var machine: OrigamiMachine? = null
        var reader: OrigamiTerminal? = null
        val selectedMachine = mutableStateOf<OrigamiMachine?>(null)
        val dark = mutableStateOf(false)
        val consoleUse = java.util.concurrent.CopyOnWriteArrayList<List<Boolean>>()
        val consoleKeyed = java.util.concurrent.atomic.AtomicInteger()
        val owner = object : LifecycleOwner { override val lifecycle = LifecycleRegistry(this) }
        compose.runOnIdle { owner.lifecycle.currentState = Lifecycle.State.RESUMED }
        compose.setContent {
            val configuration = Configuration(LocalConfiguration.current).apply {
                uiMode = (uiMode and Configuration.UI_MODE_NIGHT_MASK.inv()) or
                    if (dark.value) Configuration.UI_MODE_NIGHT_YES else Configuration.UI_MODE_NIGHT_NO
            }
            CompositionLocalProvider(LocalLifecycleOwner provides owner, LocalConfiguration provides configuration) {
                OrigamiTheme {
                    selectedMachine.value?.let { machine ->
                        SerialConsole(
                            machine,
                            onConsoleUse = { focused, selected, scrolledBack, waiting ->
                                consoleUse += listOf(focused, selected, scrolledBack, waiting)
                            },
                            onConsoleKeyed = { consoleKeyed.incrementAndGet() },
                        )
                    }
                }
            }
        }
        try {
            assumeTrue(core.engines().any { it.id == "fake" })
            val operation = core.createMachine(
                OrigamiCreateRequest("Serial panel", "fake.1", null, null, prom.absolutePath, null, null, null, null),
            )
            assertEquals(OrigamiOperationState.Succeeded, operation.wait(10_000uL))
            val started = core.startMachine(requireNotNull(operation.resultMachine()))
            machine = started
            reader = OrigamiTerminal(started, 24u, 80u)
            await("fake guest startup") { line(reader, 0).startsWith("fake console") }

            compose.runOnIdle { selectedMachine.value = started }
            compose.onNodeWithTag("serial-terminal", useUnmergedTree = true).fetchSemanticsNode()
            started.consoleSend("guest output".toByteArray(Charsets.UTF_8))
            try {
                compose.waitUntil(10_000) {
                    compose.onNodeWithTag("serial-terminal", useUnmergedTree = true).fetchSemanticsNode().config
                        .getOrNull(SemanticsProperties.ContentDescription).orEmpty().joinToString().contains("guest output")
                }
            } catch (failure: Throwable) {
                compose.onRoot(useUnmergedTree = true).printToLog("SerialConsoleTest")
                throw failure
            }
            fun announcement(): String = compose.onAllNodesWithTag("serial-announcement", useUnmergedTree = true)
                .fetchSemanticsNodes().firstOrNull()?.config?.getOrNull(SemanticsProperties.ContentDescription).orEmpty().joinToString()
            compose.waitUntil(10_000) { announcement().contains("guest output") }
            val beforeBackground = announcement()
            compose.runOnIdle { owner.lifecycle.currentState = Lifecycle.State.CREATED }
            started.consoleSend("\r\nlifecycle output".toByteArray(Charsets.UTF_8))
            compose.waitUntil(10_000) {
                compose.onNodeWithTag("serial-terminal", useUnmergedTree = true).fetchSemanticsNode().config
                    .getOrNull(SemanticsProperties.ContentDescription).orEmpty().joinToString().contains("lifecycle output")
            }
            Thread.sleep(1200)
            assertEquals(beforeBackground, announcement())
            compose.runOnIdle { owner.lifecycle.currentState = Lifecycle.State.RESUMED }
            compose.waitUntil(10_000) { announcement().contains("lifecycle output") }
            val history = (0 until 120).joinToString("") { "\r\nconsole line $it" }
            started.consoleSend(history.toByteArray(Charsets.UTF_8))
            compose.waitUntil(10_000) {
                compose.onNodeWithTag("serial-terminal", useUnmergedTree = true).fetchSemanticsNode().config
                    .getOrNull(SemanticsProperties.ContentDescription).orEmpty().joinToString().contains("console line 119")
            }
            val liveText = compose.onNodeWithTag("serial-terminal", useUnmergedTree = true).fetchSemanticsNode().config
                .getOrNull(SemanticsProperties.ContentDescription).orEmpty().joinToString()
            compose.onNodeWithTag("serial-terminal", useUnmergedTree = true).performTouchInput { swipeUp() }
            compose.waitUntil(10_000) {
                compose.onNodeWithTag("serial-terminal", useUnmergedTree = true).fetchSemanticsNode().config
                    .getOrNull(SemanticsProperties.ContentDescription).orEmpty().joinToString() != liveText
            }
            val scrolledText = compose.onNodeWithTag("serial-terminal", useUnmergedTree = true).fetchSemanticsNode().config
                .getOrNull(SemanticsProperties.ContentDescription).orEmpty().joinToString()
            val scrolledLines = Regex("console line (\\d+)").findAll(scrolledText).map { it.groupValues[1].toInt() }.toList()
            assertTrue("scrolled rows are not a coherent frame: $scrolledLines", scrolledLines.size > 1 &&
                scrolledLines.zipWithNext().all { (first, second) -> second == first + 1 })
            compose.waitUntil(10_000) { consoleUse.any { it[2] } }
            fun selectFirstCells(origin: Offset) {
                compose.onNodeWithTag("serial-terminal", useUnmergedTree = true).performTouchInput {
                    down(origin)
                    advanceEventTime(650)
                    moveBy(Offset(40f, 0f))
                    up()
                }
            }
            selectFirstCells(Offset(4f, 4f))
            val selected = compose.onNodeWithTag("serial-terminal", useUnmergedTree = true).fetchSemanticsNode().config
                .getOrNull(SemanticsProperties.Text).orEmpty().joinToString("") { it.text }
            assertTrue("long press did not select text", selected.isNotEmpty())
            compose.waitUntil(10_000) { consoleUse.any { it[1] } }
            val startHandle = compose.onNodeWithTag("serial-selection-handle-left", useUnmergedTree = true).fetchSemanticsNode()
            val endHandle = compose.onNodeWithTag("serial-selection-handle-right", useUnmergedTree = true).fetchSemanticsNode()
            assertEquals("Move selection start", startHandle.config.getOrNull(SemanticsProperties.ContentDescription).orEmpty().joinToString())
            assertEquals("Move selection end", endHandle.config.getOrNull(SemanticsProperties.ContentDescription).orEmpty().joinToString())
            val window = InstrumentationRegistry.getArguments().getString("window") ?: "unknown"
            val captures = File(context.getExternalFilesDir(null), "serial-console-captures").apply { mkdirs() }
            for (night in listOf(false, true)) {
                compose.runOnIdle { dark.value = night }
                compose.waitForIdle()
                val image = requireNotNull(InstrumentationRegistry.getInstrumentation().uiAutomation.takeScreenshot())
                val file = File(captures, "selection-$window-${if (night) "dark" else "light"}.png")
                image.writePng(file)
            }
            compose.onNodeWithTag("serial-selection-handle-left", useUnmergedTree = true).performTouchInput {
                down(Offset(0f, center.y))
                moveBy(Offset(1.5f * cellWidth, 0f))
                up()
            }
            val adjusted = compose.onNodeWithTag("serial-terminal", useUnmergedTree = true).fetchSemanticsNode().config
                .getOrNull(SemanticsProperties.Text).orEmpty().joinToString("") { it.text }
            assertTrue("dragging a native handle did not adjust the selected cells", adjusted.isNotEmpty() && adjusted != selected)
            compose.onNodeWithTag("serial-selection-handle-left", useUnmergedTree = true).performTouchInput {
                down(Offset(0f, center.y))
                moveBy(Offset(1.5f * cellWidth, 0f))
                up()
            }
            val adjustedAgain = compose.onNodeWithTag("serial-terminal", useUnmergedTree = true).fetchSemanticsNode().config
                .getOrNull(SemanticsProperties.Text).orEmpty().joinToString("") { it.text }
            assertTrue("a second handle drag used stale endpoint geometry", adjustedAgain.isNotEmpty() && adjustedAgain != adjusted)
            started.consoleSend("\r\nnew guest output".toByteArray(Charsets.UTF_8))
            await("new guest output") { (0 until 24).any { line(reader, it).contains("new guest output") } }
            toolbarAction(context.getString(android.R.string.copy))
            val clipboard = context.getSystemService(ClipboardManager::class.java)
            assertEquals(adjustedAgain, clipboard.primaryClip?.getItemAt(0)?.text?.toString())
            compose.onNodeWithTag("serial-terminal", useUnmergedTree = true).performTouchInput { click(Offset(120f, 100f)) }
            compose.onNodeWithTag("serial-selection-handle-left", useUnmergedTree = true).assertDoesNotExist()
            compose.onNodeWithTag("serial-selection-handle-right", useUnmergedTree = true).assertDoesNotExist()
            compose.waitUntil(10_000) { consoleUse.lastOrNull()?.get(1) == false }
            clipboard.setPrimaryClip(ClipData.newPlainText("", "a\nb"))
            selectFirstCells(Offset(120f, 100f))
            val beforePaste = started.consoleRead(0uL, 4096u).next
            val keyedBeforePaste = consoleKeyed.get()
            toolbarAction(context.getString(android.R.string.paste))
            compose.onNodeWithTag("serial-input", useUnmergedTree = true).performTextInput("x")
            compose.waitUntil(10_000) { consoleUse.any { it[0] } && consoleKeyed.get() >= keyedBeforePaste + 2 }
            await("paste before subsequent key") {
                consoleBytes(started, beforePaste).windowed(4).any { it == listOf(97, 13, 98, 120).map(Int::toByte) }
            }
            val beforeIme = started.consoleRead(0uL, 4096u).next
            compose.onNodeWithTag("serial-input", useUnmergedTree = true).performTextInput("x")
            await("IME text reaching the guest") {
                consoleBytes(started, beforeIme).contains('x'.code.toByte())
            }
            val beforeEnter = started.consoleRead(0uL, 4096u).next
            compose.onNodeWithText("Enter").performClick()
            await("Enter reaching the guest") { consoleBytes(started, beforeEnter).contains('\r'.code.toByte()) }
            val beforeInterrupt = started.consoleRead(0uL, 4096u).next
            compose.onNodeWithText("Ctrl-C").performClick()
            await("Ctrl-C reaching the guest") { consoleBytes(started, beforeInterrupt).contains(3.toByte()) }
            started.stop(OrigamiStopKind.FORCE).wait(10_000uL)
            await("console disconnected") { !started.view().console.connected }
            val reason = requireNotNull(started.view().console.downReason)
            compose.waitUntil(10_000) {
                compose.onAllNodesWithText(reason).fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNodeWithText(reason).assertIsDisplayed()
            assertTrue("terminal text disappeared after disconnect", compose.onNodeWithTag("serial-terminal", useUnmergedTree = true)
                .fetchSemanticsNode().config.getOrNull(SemanticsProperties.ContentDescription).orEmpty().joinToString().isNotEmpty())
        } finally {
            compose.runOnIdle { selectedMachine.value = null }
            compose.waitForIdle()
            reader?.close()
            machine?.let {
                if (it.view().state == OrigamiMachineState.RUNNING) it.stop(OrigamiStopKind.FORCE).wait(10_000uL)
                it.close()
            }
            core.shutdown()
            core.close()
        }
    }

    private fun toolbarAction(label: String) {
        val automation = InstrumentationRegistry.getInstrumentation().uiAutomation
        val info = automation.serviceInfo
        val originalFlags = info.flags
        try {
            info.flags = originalFlags or AccessibilityServiceInfo.FLAG_RETRIEVE_INTERACTIVE_WINDOWS
            automation.serviceInfo = info
            fun clickLabel(node: AccessibilityNodeInfo?): Boolean {
                node ?: return false
                if (node.text?.toString() == label &&
                    (node.performAction(AccessibilityNodeInfo.ACTION_CLICK) || node.parent?.performAction(AccessibilityNodeInfo.ACTION_CLICK) == true)) return true
                return (0 until node.childCount).any { clickLabel(node.getChild(it)) }
            }
            await("toolbar action $label") { automation.windows.any { clickLabel(it.root) } }
        } finally {
            info.flags = originalFlags
            automation.serviceInfo = info
        }
    }

    private fun line(terminal: OrigamiTerminal?, row: Int): String =
        requireNotNull(terminal).row(row.toUShort()).joinToString("") { it.text }

    private fun consoleBytes(machine: OrigamiMachine?, from: ULong): List<Byte> =
        requireNotNull(machine).consoleRead(from, 4096u).bytes.toList()

    private fun await(label: String, condition: () -> Boolean) {
        val deadline = System.nanoTime() + 10_000_000_000L
        var met = condition()
        while (!met && System.nanoTime() < deadline) {
            Thread.sleep(20)
            met = condition()
        }
        assertTrue("timed out waiting for $label", met)
    }
}
