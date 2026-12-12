package fans.irix.origami

import android.content.res.Configuration
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.unit.dp
import androidx.core.graphics.ColorUtils
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import uniffi.origami_ffi.NoHandle
import uniffi.origami_ffi.OrigamiMachine

class GuestScreenCollapsedToolbarTest {
    @get:Rule val compose = createComposeRule()

    @Test fun collapsedMoreHandleIsCenteredAndReadableInLightAndDarkThemes() {
        val dark = mutableStateOf(false)
        var toolbarColor = 0
        var toolbarContentColor = 0
        var density = 1f
        compose.mainClock.autoAdvance = false
        try {
            compose.setContent {
                val configuration = Configuration(LocalConfiguration.current).apply {
                    uiMode = (uiMode and Configuration.UI_MODE_NIGHT_MASK.inv()) or
                        (if (dark.value) Configuration.UI_MODE_NIGHT_YES else Configuration.UI_MODE_NIGHT_NO)
                }
                CompositionLocalProvider(LocalConfiguration provides configuration) {
                    AccessibilityTheme {
                        val colors = MaterialTheme.colorScheme
                        val currentDensity = LocalDensity.current.density
                        SideEffect {
                            toolbarColor = colors.surfaceContainerHigh.toArgb()
                            toolbarContentColor = colors.onSurface.toArgb()
                            density = currentDensity
                        }
                        Box(Modifier.fillMaxSize().testTag("guest-screen-test-root")) {
                            GuestScreen(
                                input = GuestInput(OrigamiMachine(NoHandle)),
                                pointerMode = AndroidTouchMode.DIRECT,
                                onPointerModeChange = {},
                                guestWidth = 640,
                                guestHeight = 480,
                                fullScreen = false,
                                onFullScreenChange = {},
                                onBack = {},
                                onConsole = {},
                                onPower = {},
                                onKeyboard = {},
                                compactLayout = true,
                            ) { modifier -> Box(modifier) }
                        }
                    }
                }
            }

            compose.mainClock.advanceTimeByFrame()
            compose.mainClock.advanceTimeBy(4_000)
            compose.waitForIdle()

            repeat(2) { theme ->
                if (theme == 1) {
                    compose.runOnIdle { dark.value = true }
                    compose.mainClock.advanceTimeByFrame()
                    compose.waitForIdle()
                }
                val host = compose.onNodeWithTag("guest-screen-test-root").fetchSemanticsNode().boundsInRoot
                val handle = compose.onNodeWithTag("guest-toolbar-expand")
                    .assertIsDisplayed().fetchSemanticsNode().boundsInRoot
                assertEquals("collapsed handle width", 48f * density, handle.width, 1f)
                assertEquals("collapsed handle height", 48f * density, handle.height, 1f)
                assertEquals("collapsed handle center", host.center.x, handle.center.x, 1f)

                val image = compose.onNodeWithTag("guest-screen-test-root").captureToImage().asAndroidBitmap()
                val handleLeft = handle.left - host.left
                val handleTop = handle.top - host.top
                val surfaceX = (handleLeft + 44f * density).toInt().coerceIn(0, image.width - 1)
                val surfaceY = (handle.center.y - host.top).toInt().coerceIn(0, image.height - 1)
                val glyphX = (handle.center.x - host.left).toInt().coerceIn(0, image.width - 1)
                val glyphY = (handleTop + 17f * density).toInt().coerceIn(0, image.height - 1)
                val actualBackground = image.getPixel(surfaceX, surfaceY)
                val actualGlyph = image.getPixel(glyphX, glyphY)

                assertEquals("painted handle background", toolbarColor, actualBackground)
                assertEquals("painted More glyph", toolbarContentColor, actualGlyph)
                val contrast = ColorUtils.calculateContrast(actualGlyph, actualBackground)
                assertTrue("collapsed handle contrast is $contrast", contrast >= 4.5)
            }
        } finally {
            compose.mainClock.autoAdvance = true
        }
    }
}
