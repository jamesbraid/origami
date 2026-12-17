package fans.irix.origami

import android.content.res.Configuration
import android.view.Surface
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.platform.LocalConfiguration
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.LifecycleRegistry
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.util.concurrent.atomic.AtomicInteger
import androidx.compose.runtime.getValue
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.performClick
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiUiString

class StartingScreenTest {
    @get:Rule val compose = createComposeRule()

    @Test fun cancelStartUsesTheSharedAction() {
        var cancelled = 0
        compose.setContent {
            MaterialTheme { StartingScreen(onCancel = { cancelled++ }) }
        }
        compose.onNodeWithText(origamiUiString(OrigamiUiString.CANCEL_START))
            .assertIsDisplayed().performClick()
        compose.runOnIdle { assertEquals(1, cancelled) }
    }

    @Test fun startingShowsSharedCaptionAndLatestLine() {
        compose.setContent { MaterialTheme { StartingScreen("Booting IRIX") } }
        compose.onNodeWithTag("starting-screen").assertIsDisplayed()
        compose.onNodeWithText(origamiUiString(OrigamiUiString.STARTING_UP_THE_SYSTEM)).assertIsDisplayed()
        compose.onNodeWithText("Booting IRIX").assertIsDisplayed()
    }

    @Test fun liveConsoleChangesAreShownAndPollingStopsWhenRemoved() {
        var visible by mutableStateOf(true)
        val reads = AtomicInteger()
        compose.setContent {
            if (visible) MaterialTheme {
                StartingScreen(machineKey = "indy", readConsole = {
                    if (reads.incrementAndGet() == 1) "PROM ready\r\n".toByteArray()
                    else "PROM ready\r\nBooting IRIX\r\n".toByteArray()
                })
            }
        }
        compose.waitUntil(5_000) { reads.get() >= 1 }
        // The poll waits 500 ms on the test clock, which a wait advances only a frame per check.
        compose.mainClock.advanceTimeBy(500)
        compose.waitUntil(5_000) { compose.onAllNodesWithText("Booting IRIX").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithText("Booting IRIX").assertIsDisplayed()
        compose.runOnIdle { visible = false }
        compose.waitForIdle()
        val stopped = reads.get()
        compose.mainClock.advanceTimeBy(1_000)
        compose.runOnIdle { assertEquals(stopped, reads.get()) }
    }

    @Test fun ignoresControlOnlyTrailingLines() {
        assertEquals("Booting IRIX", newestStartingLine("Booting IRIX\r\n\u0007\n".toByteArray()))
    }

    @Test fun pollingStopsWhileLifecycleIsNotStarted() {
        val owner = object : LifecycleOwner {
            val registry = LifecycleRegistry(this)
            override val lifecycle: Lifecycle get() = registry
        }
        compose.runOnIdle { owner.registry.currentState = Lifecycle.State.CREATED }
        val reads = AtomicInteger()
        compose.setContent {
            CompositionLocalProvider(LocalLifecycleOwner provides owner) {
                MaterialTheme {
                    StartingScreen(machineKey = "indy", readConsole = {
                        reads.incrementAndGet()
                        "boot".toByteArray()
                    })
                }
            }
        }
        compose.mainClock.advanceTimeBy(1_000)
        assertEquals(0, reads.get())
        compose.runOnIdle { owner.registry.currentState = Lifecycle.State.STARTED }
        compose.waitUntil(5_000) { reads.get() > 0 }
        compose.runOnIdle { owner.registry.currentState = Lifecycle.State.CREATED }
        val stopped = reads.get()
        compose.mainClock.advanceTimeBy(1_000)
        assertEquals(stopped, reads.get())
    }

    @Test fun switchingMachinesReplacesTheDisplayedConsole() {
        var key by mutableStateOf("indy")
        compose.setContent {
            MaterialTheme { StartingScreen(machineKey = key, readConsole = { "$it boot".toByteArray() }) }
        }
        compose.waitUntil(5_000) { compose.onAllNodesWithText("indy boot").fetchSemanticsNodes().isNotEmpty() }
        compose.runOnIdle { key = "octane" }
        compose.waitUntil(5_000) { compose.onAllNodesWithText("octane boot").fetchSemanticsNodes().isNotEmpty() }
        compose.onNodeWithText("octane boot").assertIsDisplayed()
        compose.onNodeWithText("indy boot").assertDoesNotExist()
    }

    @Test fun capturesFailedRendererStillInBothThemes() {
        val attempts = AtomicInteger()
        val renderer = object : CubeRenderer {
            override fun attach(surface: Surface, width: Int, height: Int, density: Double, chassis: Int): Long {
                attempts.incrementAndGet()
                return 0L
            }
            override fun attachAbout(surface: Surface, width: Int, height: Int, density: Double, scene: Int) = 0L
            override fun resize(handle: Long, width: Int, height: Int, density: Double) = 0
            override fun present(handle: Long) = 0
            override fun selectScene(handle: Long, scene: Int) = 0
            override fun detach(handle: Long) {}
        }
        var dark by mutableStateOf(false)
        compose.setContent {
            val configuration = Configuration(LocalConfiguration.current).apply {
                uiMode = (uiMode and Configuration.UI_MODE_NIGHT_MASK.inv()) or
                    if (dark) Configuration.UI_MODE_NIGHT_YES else Configuration.UI_MODE_NIGHT_NO
            }
            CompositionLocalProvider(LocalConfiguration provides configuration) {
                OrigamiTheme { StartingScreen(renderer = { renderer }, animationsEnabled = { true }) }
            }
        }
        compose.waitUntil(10_000) {
            attempts.get() > 0 && compose.onAllNodesWithTag("starting-cube-native").fetchSemanticsNodes().isEmpty()
        }
        for (night in listOf(false, true)) {
            compose.runOnIdle { dark = night }
            compose.onNodeWithTag("starting-cube-static").assertIsDisplayed()
            captureStarting("renderer-fallback", night)
        }
    }

    @Test fun capturesStartingWithConsoleInBothThemes() {
        var dark by mutableStateOf(false)
        compose.setContent {
            val configuration = Configuration(LocalConfiguration.current).apply {
                uiMode = (uiMode and Configuration.UI_MODE_NIGHT_MASK.inv()) or
                    if (dark) Configuration.UI_MODE_NIGHT_YES else Configuration.UI_MODE_NIGHT_NO
            }
            CompositionLocalProvider(LocalConfiguration provides configuration) {
                OrigamiTheme { StartingScreen("Booting IRIX") }
            }
        }
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val directory = File(context.getExternalFilesDir(null), "starting-captures").apply { mkdirs() }
        val window = InstrumentationRegistry.getArguments().getString("window") ?: "unknown"
        for (night in listOf(false, true)) {
            compose.runOnIdle { dark = night }
            compose.onNodeWithText("Booting IRIX").assertIsDisplayed()
            compose.waitForIdle()
            Thread.sleep(600)
            val image = InstrumentationRegistry.getInstrumentation().uiAutomation.takeScreenshot()
                ?: error("Could not capture Starting")
            val file = File(directory, "starting-$window-${if (night) "dark" else "light"}.png")
            image.writePng(file)
        }
    }
}

internal fun captureStarting(state: String, dark: Boolean) {
    val instrumentation = InstrumentationRegistry.getInstrumentation()
    val directory = File(instrumentation.targetContext.getExternalFilesDir(null), "starting-captures").apply { mkdirs() }
    val window = InstrumentationRegistry.getArguments().getString("window") ?: "unknown"
    val image = requireNotNull(instrumentation.uiAutomation.takeScreenshot())
    image.writePng(File(directory, "$state-$window-${if (dark) "dark" else "light"}.png"))
}
