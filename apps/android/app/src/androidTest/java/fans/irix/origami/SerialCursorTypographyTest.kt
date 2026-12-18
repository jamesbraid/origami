package fans.irix.origami

import android.content.Context
import android.graphics.Paint
import android.graphics.Color as AndroidColor
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import java.io.File
import kotlin.math.ceil
import kotlin.math.floor
import uniffi.origami_ffi.OrigamiCore
import uniffi.origami_ffi.OrigamiCreateRequest
import uniffi.origami_ffi.OrigamiMachine
import uniffi.origami_ffi.OrigamiMachineState
import uniffi.origami_ffi.OrigamiOperationState
import uniffi.origami_ffi.OrigamiStopKind
import androidx.compose.material3.Text
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.onNodeWithText
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.LifecycleRegistry
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.test.core.app.ApplicationProvider
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.channels.Channel
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test

class SerialCursorTypographyTest {
    @get:Rule val compose = composeRule()

    // The effect runs when the test clock advances, so waiting means advancing it.
    private fun nextWait(waits: LinkedBlockingQueue<Long>): Long {
        compose.waitUntil(5_000) { waits.isNotEmpty() }
        return waits.poll() ?: -1L
    }

    private fun change(block: () -> Unit) {
        compose.runOnIdle(block)
        compose.mainClock.advanceTimeByFrame()
    }

    private fun assertNoWait(waits: LinkedBlockingQueue<Long>) {
        compose.mainClock.advanceTimeByFrame()
        assertNull(waits.poll(200, TimeUnit.MILLISECONDS))
    }

    @Test fun cursorStopsWithLifecycleAndStaysVisibleWithReducedMotion() {
        val owner = object : LifecycleOwner {
            val registry = LifecycleRegistry(this)
            override val lifecycle: Lifecycle get() = registry
        }
        val ticks = Channel<Unit>(Channel.UNLIMITED)
        val waits = LinkedBlockingQueue<Long>()
        val active = mutableStateOf(true)
        val animations = mutableStateOf(true)
        compose.runOnIdle { owner.registry.currentState = Lifecycle.State.STARTED }
        compose.setContent {
            CompositionLocalProvider(LocalLifecycleOwner provides owner) {
                val visible = rememberSerialCursorVisible(active.value, animations.value) { millis ->
                    waits.offer(millis)
                    ticks.receive()
                }
                Text(if (visible) "cursor on" else "cursor off")
            }
        }
        assertEquals(530L, nextWait(waits))
        compose.onNodeWithText("cursor on").assertIsDisplayed()
        ticks.trySend(Unit)
        compose.mainClock.advanceTimeByFrame()
        compose.onNodeWithText("cursor off").assertIsDisplayed()
        assertEquals(530L, nextWait(waits))
        change { owner.registry.currentState = Lifecycle.State.CREATED }
        compose.onNodeWithText("cursor on").assertIsDisplayed()
        assertNoWait(waits)
        change { owner.registry.currentState = Lifecycle.State.STARTED }
        assertEquals(530L, nextWait(waits))
        change { animations.value = false }
        compose.onNodeWithText("cursor on").assertIsDisplayed()
        assertNoWait(waits)
        change { active.value = false }
        assertNoWait(waits)
    }

    @Test fun underlineCoversBothCellsOfWideGlyph() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val root = File(context.cacheDir, "serial-wide-${System.nanoTime()}").apply { mkdirs() }
        val prom = File(root, "prom.bin").apply { writeBytes(ByteArray(16)) }
        val core = openAndroidCore(root.absolutePath, context.applicationInfo.nativeLibraryDir,
            root.absolutePath, "", context.cacheDir.absolutePath, null)
        val selected = mutableStateOf<OrigamiMachine?>(null)
        var machine: OrigamiMachine? = null
        context.getSharedPreferences(PreferenceKeys.FILE, Context.MODE_PRIVATE).edit().putFloat(PreferenceKeys.CONSOLE_FONT_SIZE, 14f).commit()
        compose.setContent { OrigamiTheme { selected.value?.let { SerialConsole(it) } } }
        try {
            assertTrue(core.engines().any { it.id == "fake" })
            val operation = core.createMachine(OrigamiCreateRequest("Wide glyph", "fake.1", null, null,
                prom.absolutePath, null, null, null, null))
            assertEquals(OrigamiOperationState.Succeeded, operation.wait(10_000uL))
            val started = core.startMachine(requireNotNull(operation.resultMachine()))
            machine = started
            compose.runOnIdle { selected.value = started }
            val terminal = compose.onNodeWithTag("serial-terminal", useUnmergedTree = true)
            fun terminalText() = compose.onAllNodesWithTag("serial-terminal", useUnmergedTree = true).fetchSemanticsNodes().firstOrNull()?.config
                ?.getOrNull(SemanticsProperties.ContentDescription).orEmpty().joinToString("")
            compose.waitUntil(10_000) { terminalText().contains("fake console") }
            started.consoleSend("\u001b[2J\u001b[H\u001b[4m界\u001b[0m\r\n".toByteArray())
            compose.waitUntil(10_000) { terminalText().contains("界") }
            val face = context.resources.getFont(R.font.jetbrains_mono_regular)
            val metrics = serialFontMetrics(face, 14f * context.resources.displayMetrics.scaledDensity)
            val bitmap = terminal.captureToImage().asAndroidBitmap()
            val x = (metrics.cellWidth * 1.5f).toInt()
            val startY = floor(metrics.cellHeight - 2f).toInt().coerceAtLeast(0)
            val endY = ceil(metrics.cellHeight).toInt().coerceAtMost(bitmap.height - 1)
            assertTrue("underline missing from second cell", (startY..endY).any { y ->
                val pixel = bitmap.getPixel(x, y)
                AndroidColor.red(pixel) > 100 && AndroidColor.green(pixel) > 100 && AndroidColor.blue(pixel) > 100
            })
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

    @Test fun gridMetricsUseTheBundledFontsMeasuredAdvanceAndLineHeight() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val face = context.resources.getFont(R.font.jetbrains_mono_regular)
        val paint = Paint(Paint.ANTI_ALIAS_FLAG).apply { typeface = face; textSize = 28f }
        val metrics = serialFontMetrics(face, 28f)
        assertEquals(paint.measureText("M"), metrics.cellWidth, 0.01f)
        assertTrue(metrics.cellHeight >= paint.fontMetrics.descent - paint.fontMetrics.ascent)
        assertTrue(metrics.baseline > 0f && metrics.baseline < metrics.cellHeight)
        val scaled = serialFontMetrics(face, 56f)
        assertEquals(metrics.cellWidth * 2, scaled.cellWidth, 0.02f)
        assertEquals(metrics.cellHeight * 2, scaled.cellHeight, 0.02f)
    }
}
