package fans.irix.origami

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.ui.Modifier
import androidx.compose.runtime.getValue
import androidx.compose.runtime.setValue
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.unit.dp
import org.junit.Rule
import org.junit.Test
import uniffi.origami_ffi.OrigamiShownState
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiStateLabel
import uniffi.origami_ffi.origamiUiString

class GuestScreenAccessibilityTest {
    @get:Rule val compose = createComposeRule()

    @Test fun machineAndSurfaceWordsArePoliteLiveRegions() {
        val running = origamiStateLabel(OrigamiShownState.RUNNING).word
        val paused = origamiStateLabel(OrigamiShownState.PAUSED).word
        val showingScreen = origamiUiString(OrigamiUiString.SHOWING_THE_SCREEN)
        val showingConsole = origamiUiString(OrigamiUiString.SHOWING_THE_CONSOLE)
        var machineState by androidx.compose.runtime.mutableStateOf(running)
        var surface by androidx.compose.runtime.mutableStateOf(showingScreen)
        compose.setContent {
            OrigamiTheme { GuestScreenAnnouncements(machineState, surface) }
        }

        val polite = SemanticsMatcher.expectValue(SemanticsProperties.LiveRegion, LiveRegionMode.Polite)
        compose.onNodeWithTag("guest-machine-state-announcement").assertTextEquals(running).assert(polite)
        compose.onNodeWithTag("guest-surface-announcement").assertTextEquals(showingScreen).assert(polite)
        compose.runOnIdle { machineState = paused; surface = showingConsole }
        compose.onNodeWithTag("guest-machine-state-announcement").assertTextEquals(paused)
        compose.onNodeWithTag("guest-surface-announcement").assertTextEquals(showingConsole)
    }

    @Test fun trackpadButtonStripIsHiddenWhenHardwareMouseIsPresent() {
        var hardwareMouse by androidx.compose.runtime.mutableStateOf(true)
        compose.setContent {
            OrigamiTheme {
                Box(Modifier.size(800.dp, 600.dp)) {
                    GuestScreen(
                        input = GuestInput(uniffi.origami_ffi.OrigamiMachine(uniffi.origami_ffi.NoHandle)),
                        pointerMode = AndroidTouchMode.TRACKPAD,
                        onPointerModeChange = {},
                        guestWidth = 640,
                        guestHeight = 480,
                        fullScreen = false,
                        onFullScreenChange = {},
                        onBack = {},
                        onConsole = {},
                        onPower = {},
                        onKeyboard = {},
                        hardwareMousePresent = hardwareMouse,
                    ) { modifier -> Box(modifier) }
                }
            }
        }

        compose.onNodeWithTag("screen_left").assertDoesNotExist()
        compose.runOnIdle { hardwareMouse = false }
        compose.onNodeWithTag("screen_left").assertExists()
    }
}
