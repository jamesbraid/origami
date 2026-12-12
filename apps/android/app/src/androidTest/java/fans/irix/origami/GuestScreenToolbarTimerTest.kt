package fans.irix.origami

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import uniffi.origami_ffi.NoHandle
import uniffi.origami_ffi.OrigamiMachine
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiUiString
import uniffi.origami_ffi.OrigamiGuestLabel
import uniffi.origami_ffi.origamiGuestLabel

class GuestScreenToolbarTimerTest {
    @get:Rule val compose = createComposeRule()

    private fun assertToolbarCollapsed() {
        if (compose.onAllNodesWithTag("guest-toolbar-expand").fetchSemanticsNodes().isNotEmpty()) {
            compose.onNodeWithTag("guest-toolbar-expand").assertIsDisplayed()
        } else {
            compose.onNodeWithText("•••").assertIsDisplayed()
        }
    }

    @Test fun consoleInteractionRestartsTheFourSecondHideDeadline() {
        var consoleClicks = 0
        compose.mainClock.autoAdvance = false
        try {
            compose.setContent {
                AccessibilityTheme {
                    Box(Modifier.fillMaxSize()) {
                        GuestScreen(
                            input = GuestInput(OrigamiMachine(NoHandle)),
                            pointerMode = AndroidTouchMode.DIRECT,
                            onPointerModeChange = {},
                            guestWidth = 640,
                            guestHeight = 480,
                            fullScreen = false,
                            onFullScreenChange = {},
                            onBack = {},
                            onConsole = { consoleClicks++ },
                            onPower = {},
                            onKeyboard = {},
                            compactLayout = true,
                        ) { modifier -> Box(modifier) }
                    }
                }
            }
            compose.mainClock.advanceTimeByFrame()
            compose.mainClock.advanceTimeBy(3_500)
            if (compose.onAllNodesWithTag("guest-toolbar-console").fetchSemanticsNodes().isNotEmpty()) {
                compose.onNodeWithTag("guest-toolbar-console").assertIsDisplayed().performClick()
            } else compose.onNodeWithText(origamiUiString(OrigamiUiString.SHOW_CONSOLE)).assertIsDisplayed().performClick()
            compose.runOnIdle { assertEquals(1, consoleClicks) }
            compose.mainClock.advanceTimeBy(3_500)
            if (compose.onAllNodesWithTag("guest-toolbar-console").fetchSemanticsNodes().isNotEmpty()) {
                compose.onNodeWithTag("guest-toolbar-console").assertIsDisplayed()
            } else compose.onNodeWithText(origamiUiString(OrigamiUiString.SHOW_CONSOLE)).assertIsDisplayed()
            compose.mainClock.advanceTimeBy(700)
            assertToolbarCollapsed()
        } finally {
            compose.mainClock.autoAdvance = true
        }
    }

    @Test fun openMoreMenuPreventsTheToolbarFromCollapsing() {
        compose.mainClock.autoAdvance = false
        try {
            compose.setContent {
                CompositionLocalProvider(LocalDensity provides Density(0.5f)) {
                    AccessibilityTheme {
                      Box(Modifier.size(800.dp, 600.dp)) {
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
                            cpuLoadSample = { error("This fixture only needs the More menu.") },
                        ) { modifier -> Box(modifier) }
                      }
                    }
                }
            }
            compose.mainClock.advanceTimeByFrame()
            compose.mainClock.advanceTimeBy(3_500)
            compose.onNodeWithTag("guest-toolbar-more").assertIsDisplayed().performClick()
            compose.mainClock.advanceTimeBy(5_000)
            compose.onNodeWithTag("guest-toolbar-more").assertIsDisplayed()
            compose.onNodeWithText(origamiGuestLabel(OrigamiGuestLabel.TYPE_TEXT)).assertIsDisplayed()
        } finally {
            compose.mainClock.autoAdvance = true
        }
    }

    @Test fun accessibilityKeepsTheToolbarUp() {
        compose.mainClock.autoAdvance = false
        try {
            compose.setContent {
                AccessibilityTheme(enabled = true) {
                    Box(Modifier.fillMaxSize()) {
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
            compose.mainClock.advanceTimeByFrame()
            compose.mainClock.advanceTimeBy(8_000)
            compose.onNodeWithTag("guest-toolbar-more").assertIsDisplayed()
            compose.onNodeWithTag("guest-toolbar-expand").assertDoesNotExist()
        } finally {
            compose.mainClock.autoAdvance = true
        }
    }

    // A wide window carries the controls in a top app bar, which stays put; only the phone bar hides.
    @Test fun expandedControlsStayInTheTopBar() {
        var screenshots = 0
        compose.mainClock.autoAdvance = false
        try {
            compose.setContent {
                CompositionLocalProvider(LocalDensity provides Density(0.5f)) {
                    AccessibilityTheme {
                        Box(Modifier.size(800.dp, 600.dp)) {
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
                                onScreenshot = { screenshots++ },
                            ) { modifier -> Box(modifier) }
                        }
                    }
                }
            }
            val screenshot = origamiUiString(OrigamiUiString.SCREENSHOT)
            val control = hasText(screenshot) or hasContentDescription(screenshot)
            compose.mainClock.advanceTimeByFrame()
            compose.onNode(control).assertIsDisplayed().performClick()
            compose.runOnIdle { assertEquals(1, screenshots) }
            compose.mainClock.advanceTimeBy(8_000)
            compose.onNode(control).assertIsDisplayed()
            compose.onNodeWithTag("guest-toolbar-expand").assertDoesNotExist()
        } finally {
            compose.mainClock.autoAdvance = true
        }
    }
}
