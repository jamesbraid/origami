package fans.irix.origami

import android.content.Context
import android.content.res.Configuration
import android.graphics.Bitmap
import android.graphics.Rect
import android.os.Handler
import android.os.Looper
import android.view.PixelCopy
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.click
import androidx.compose.ui.viewinterop.AndroidView
import androidx.test.core.app.ApplicationProvider
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Rule
import org.junit.Test
import uniffi.origami_ffi.OrigamiCore
import uniffi.origami_ffi.OrigamiCreateRequest
import uniffi.origami_ffi.OrigamiOperationState
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiUiString

class StartingTransitionTest {
    @get:Rule val compose = createComposeRule()

    @Test fun pictureFadeKeepsTheSameNativeGuestSurface() {
        assumeTrue(InstrumentationRegistry.getArguments().getString("fakeRenderer") == "true")
        val context = ApplicationProvider.getApplicationContext<Context>()
        val root = File(context.cacheDir, "startup-transition-${System.nanoTime()}").apply { mkdirs() }
        try {
            val prom = File(root, "prom.bin").apply { writeBytes(ByteArray(16)) }
            openAndroidCore(root.absolutePath, context.applicationInfo.nativeLibraryDir,
                root.absolutePath, "", context.cacheDir.absolutePath, null).use { core ->
                try {
                    val machineKey = core.createMachine(OrigamiCreateRequest("Transition", "fake.1", null, null,
                        prom.absolutePath, null, null, null, null)).use { operation ->
                        assertEquals(OrigamiOperationState.Succeeded, operation.wait(10_000uL))
                        requireNotNull(operation.resultMachine())
                    }
                    core.startMachine(machineKey).use { machine ->
                        val handle = machine.framePlaneHandle().toLong()
                        try {
                            var mount by mutableStateOf(true)
                            var released = 0
                            var contentInstalled = false
                            try {
                                var dark by mutableStateOf(false)
                                var finished by mutableStateOf(false)
                                var showing by mutableStateOf(false)
                                var animated by mutableStateOf(true)
                                var cycle by mutableStateOf(0)
                                val presented = java.util.concurrent.atomic.AtomicBoolean(false)
                                var created = 0
                                lateinit var surface: FrameSurface
                                compose.mainClock.autoAdvance = false
                                compose.setContent {
                                    val configuration = Configuration(LocalConfiguration.current).apply {
                                        uiMode = (uiMode and Configuration.UI_MODE_NIGHT_MASK.inv()) or
                                            if (dark) Configuration.UI_MODE_NIGHT_YES else Configuration.UI_MODE_NIGHT_NO
                                    }
                                    CompositionLocalProvider(LocalConfiguration provides configuration) {
                                        OrigamiTheme {
                                            Box(Modifier.fillMaxSize()) {
                                                if (mount) AndroidView(factory = { activity ->
                                                    created++
                                                    FrameSurface(activity, handle,
                                                        onPresented = { presented.set(true) }) {}.also { surface = it }
                                                }, modifier = Modifier.fillMaxSize(), update = {},
                                                    onRelease = { it.close(); released++ })
                                                if (showing) StartingOverlay("transition-$cycle", null, finished,
                                                    onFinished = { showing = false }, animationsEnabled = { animated })
                                            }
                                        }
                                    }
                                }
                                contentInstalled = true
                                compose.mainClock.advanceTimeByFrame()
                                compose.waitUntil(10_000) { presented.get() }
                                val screenshot = requireNotNull(InstrumentationRegistry.getInstrumentation().uiAutomation.takeScreenshot())
                                val screenX = screenshot.width / 4
                                val screenY = screenshot.height / 2
                                screenshot.recycle()
                                val location = IntArray(2)
                                compose.runOnIdle { surface.getLocationOnScreen(location) }
                                val x = screenX - location[0]
                                val y = screenY - location[1]
                                val guestPixel = guestPixel(surface, x, y)
                                for (motion in listOf(true, false)) {
                                    for (night in listOf(false, true)) {
                                        compose.runOnIdle {
                                            dark = night
                                            animated = motion
                                            finished = false
                                            cycle++
                                            showing = true
                                        }
                                        compose.mainClock.advanceTimeByFrame()
                                        compose.waitForIdle()
                                        if (!motion) {
                                            compose.onNodeWithTag("starting-cube-static").assertIsDisplayed()
                                            assertTrue(compose.onAllNodesWithTag("starting-cube-native").fetchSemanticsNodes().isEmpty())
                                            captureStarting("reduced-motion", night)
                                        }
                                        // The clock is manual, so a frame the one advance above missed is never drawn unless the wait asks for it.
                                        if (motion) compose.waitUntil(30_000) {
                                            compose.mainClock.advanceTimeByFrame()
                                            isOverlayBackdrop(windowPixel(screenX, screenY))
                                        }
                                        compose.runOnIdle {
                                            assertTrue(surface.isAttachedToWindow)
                                            assertEquals(1, created)
                                            assertEquals(0, released)
                                            finished = true
                                        }
                                        compose.mainClock.advanceTimeByFrame()
                                        if (motion) {
                                            compose.waitForIdle()
                                            compose.mainClock.advanceTimeBy(100)
                                            assertTrue(compose.onAllNodesWithTag("starting-screen").fetchSemanticsNodes().isNotEmpty())
                                            compose.waitForIdle()
                                            compose.waitUntil(10_000) {
                                                val pixel = windowPixel(screenX, screenY)
                                                pixel != android.graphics.Color.rgb(40, 42, 48) && pixel != guestPixel
                                            }
                                            captureStarting("handoff-fade", night)
                                            compose.mainClock.advanceTimeBy(300)
                                        }
                                        compose.mainClock.advanceTimeUntil(if (motion) 1_000 else 100) { !showing }
                                        compose.mainClock.advanceTimeByFrame()
                                        compose.waitForIdle()
                                        assertTrue(compose.onAllNodesWithTag("starting-screen").fetchSemanticsNodes().isEmpty())
                                        compose.runOnIdle {
                                            assertTrue(surface.isAttachedToWindow)
                                            assertEquals(1, created)
                                            assertEquals(0, released)
                                        }
                                        compose.waitForIdle()
                                        compose.waitUntil(10_000) { windowPixel(screenX, screenY) == guestPixel }
                                        captureStarting(if (motion) "handoff-complete" else "reduced-motion-cut", night)
                                    }
                                }
                            } finally {
                                compose.mainClock.autoAdvance = true
                                if (contentInstalled) {
                                    compose.runOnIdle { mount = false }
                                    compose.waitUntil(10_000) { released == 1 }
                                }
                            }
                        } finally {
                            NativeDisplay.releaseMachine(handle)
                        }
                    }
                } finally {
                    core.shutdown()
                }
            }
        } finally {
            assertTrue(root.deleteRecursively())
        }
    }
    private fun guestPixel(surface: FrameSurface, x: Int, y: Int): Int {
        val bitmap = Bitmap.createBitmap(1, 1, Bitmap.Config.ARGB_8888)
        try {
            val done = CountDownLatch(1)
            var status = -1
            PixelCopy.request(surface, Rect(x, y, x + 1, y + 1), bitmap,
                { status = it; done.countDown() }, Handler(Looper.getMainLooper()))
            assertTrue("PixelCopy timed out", done.await(3, TimeUnit.SECONDS))
            assertEquals("PixelCopy", PixelCopy.SUCCESS, status)
            return bitmap.getPixel(0, 0)
        } finally {
            bitmap.recycle()
        }
    }

    // The overlay is flat until the cube's first frame, then the cube paints its gradient between these two tones.
    private fun isOverlayBackdrop(pixel: Int): Boolean = intArrayOf(16, 8, 0).all { shift ->
        ((pixel shr shift) and 0xff) in ((0x1f2126 shr shift) and 0xff)..((0x282a30 shr shift) and 0xff)
    }

    private fun windowPixel(x: Int, y: Int): Int {
        val screenshot = requireNotNull(InstrumentationRegistry.getInstrumentation().uiAutomation.takeScreenshot())
        return try {
            screenshot.getPixel(x, y)
        } finally {
            screenshot.recycle()
        }
    }

    @Test fun reducedMotionCutsWithoutWaitingForAnimation() {
        var dark by mutableStateOf(false)
        var finished by mutableStateOf(false)
        var showing by mutableStateOf(true)
        compose.mainClock.autoAdvance = false
        try {
            compose.setContent {
                val configuration = Configuration(LocalConfiguration.current).apply {
                    uiMode = (uiMode and Configuration.UI_MODE_NIGHT_MASK.inv()) or
                        if (dark) Configuration.UI_MODE_NIGHT_YES else Configuration.UI_MODE_NIGHT_NO
                }
                CompositionLocalProvider(LocalConfiguration provides configuration) {
                    OrigamiTheme {
                        if (showing) StartingOverlay("reduced", null, finished,
                            onFinished = { showing = false }, animationsEnabled = { false })
                    }
                }
            }
            compose.mainClock.advanceTimeByFrame()
            for (night in listOf(false, true)) {
                compose.runOnIdle { dark = night }
                compose.mainClock.advanceTimeByFrame()
                compose.onNodeWithTag("starting-cube-static").assertIsDisplayed()
                assertTrue(compose.onAllNodesWithTag("starting-cube-native").fetchSemanticsNodes().isEmpty())
            }
            compose.runOnIdle { finished = true }
            compose.mainClock.advanceTimeByFrame()
            compose.mainClock.advanceTimeUntil(100) { !showing }
            compose.mainClock.advanceTimeByFrame()
            compose.waitForIdle()
            assertTrue(compose.onAllNodesWithTag("starting-screen").fetchSemanticsNodes().isEmpty())
        } finally {
            compose.mainClock.autoAdvance = true
        }
    }

    @Test fun cancelRemainsClickableOnTheOverlay() {
        var cancelled = false
        compose.setContent { StartingOverlay("cancel", null, false, onFinished = {}, onCancel = { cancelled = true }) }
        compose.onNodeWithText(origamiUiString(OrigamiUiString.CANCEL_START)).performTouchInput { click() }
        compose.runOnIdle { assertTrue(cancelled) }
    }

}
