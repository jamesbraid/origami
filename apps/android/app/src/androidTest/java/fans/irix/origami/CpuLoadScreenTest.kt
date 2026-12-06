package fans.irix.origami

import android.content.res.Configuration
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import uniffi.origami_ffi.NoHandle
import uniffi.origami_ffi.OrigamiMachine
import uniffi.origami_ffi.OrigamiOsview
import uniffi.origami_ffi.OrigamiOsviewBar
import uniffi.origami_ffi.OrigamiOsviewKey
import uniffi.origami_ffi.OrigamiOsviewSegment
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiUiString

class CpuLoadScreenTest {
    @get:Rule val compose = createComposeRule()

    @Test fun capturesTheSharedCpuPanelInBothThemes() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val arguments = InstrumentationRegistry.getArguments()
        val window = requireNotNull(arguments.getString("window"))
        val expectedWidth = requireNotNull(arguments.getString("width")).toInt()
        val expectedHeight = requireNotNull(arguments.getString("height")).toInt()
        val context = instrumentation.targetContext
        val output = File(requireNotNull(context.getExternalFilesDir(null)), "cpu-load-captures")
        assertTrue(output.isDirectory || output.mkdirs())
        val caption = "Emulated CPU load, measured on the host, not the guest"
        val palette = listOf(
            OrigamiOsviewKey("user", 0x0000ffu),
            OrigamiOsviewKey("sys", 0xff0000u),
            OrigamiOsviewKey("spare", 0x00ff00u),
        )
        fun cpuBar(cpu: Int, shares: List<Float>) = OrigamiOsviewBar(
            "CPU $cpu host time", palette,
            palette.zip(shares) { key, fraction -> OrigamiOsviewSegment(fraction, key.rgb) },
        )
        val sample = OrigamiOsview(
            listOf(cpuBar(0, listOf(0.62f, 0.16f, 0.22f)), cpuBar(1, listOf(0.28f, 0.08f, 0.64f))),
            10u, 0xbfbfbfu, 0u, caption, null,
        )
        val input = GuestInput(OrigamiMachine(NoHandle))
        var dark by mutableStateOf(false)

        compose.setContent {
            val configuration = Configuration(LocalConfiguration.current).apply {
                uiMode = (uiMode and Configuration.UI_MODE_NIGHT_MASK.inv()) or
                    if (dark) Configuration.UI_MODE_NIGHT_YES else Configuration.UI_MODE_NIGHT_NO
            }
            CompositionLocalProvider(LocalConfiguration provides configuration) {
                OrigamiTheme {
                    key(dark) {
                        Box(Modifier.fillMaxSize().safeDrawingPadding()) {
                            GuestScreen(
                                input = input, pointerMode = AndroidTouchMode.TRACKPAD,
                                onPointerModeChange = {}, guestWidth = 640, guestHeight = 480,
                                fullScreen = false, onFullScreenChange = {}, onBack = {}, onConsole = {},
                                onPower = {}, onKeyboard = {}, cpuLoadSample = { sample },
                            ) { modifier ->
                                Box(modifier.fillMaxSize().background(Color(0xff557799)))
                            }
                        }
                    }
                }
            }
        }

        val cpuLoad = origamiUiString(OrigamiUiString.CPU_LOAD)
        val firstRow = "CPU 0 host time: 62% user, 16% sys, 22% spare"
        val secondRow = "CPU 1 host time: 28% user, 8% sys, 64% spare"
        for (night in listOf(false, true)) {
            compose.runOnIdle { dark = night }
            compose.onNodeWithContentDescription(firstRow).assertDoesNotExist()
            compose.openGuestMore()
            compose.onNodeWithText(cpuLoad).performClick()
            compose.waitUntil(4_000) {
                compose.onAllNodesWithContentDescription(firstRow).fetchSemanticsNodes().isNotEmpty()
            }

            val first = compose.onNodeWithContentDescription(firstRow, useUnmergedTree = true).assertIsDisplayed().fetchSemanticsNode().boundsInRoot
            val second = compose.onNodeWithContentDescription(secondRow, useUnmergedTree = true).assertIsDisplayed().fetchSemanticsNode().boundsInRoot
            compose.onNodeWithText(caption).assertIsDisplayed()
            val picture = compose.onNodeWithTag("guest-surface", useUnmergedTree = true).fetchSemanticsNode().boundsInRoot
            assertTrue("CPU rows must be stacked: window=$window first=$first second=$second picture=$picture", first.bottom <= second.top)
            when (window) {
                "compact" -> assertTrue("phone bars should overlay the top of the picture",
                    first.top - picture.top < first.height / 2 && second.bottom < picture.bottom)
                "expanded" -> assertTrue("tablet bars should sit below the picture", first.top >= picture.bottom - 1)
                else -> error("Unknown capture window: $window")
            }
            compose.waitForIdle()
            val image = requireNotNull(instrumentation.uiAutomation.takeScreenshot())
            assertEquals(expectedWidth, image.width)
            assertEquals(expectedHeight, image.height)
            val theme = if (night) "dark" else "light"
            image.writePng(File(output, "cpu-load-$window-$theme.png"))
        }
    }
}
