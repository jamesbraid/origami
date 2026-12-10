package fans.irix.origami

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.widthIn
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isPopup
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.printToLog
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import uniffi.origami_ffi.NoHandle
import uniffi.origami_ffi.OrigamiMachine
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiUiString

class GuestPictureCommandsTest {
    @get:Rule val compose = createComposeRule()

    @Test fun compactToolbarKeepsMoreVisibleAndForwardsPictureCommands() {
        assertPictureCommands(compactLayout = true)
    }

    @Test fun narrowExpandedToolbarKeepsMoreVisibleAndForwardsPictureCommands() {
        assertPictureCommands(compactLayout = false)
    }

    @Test fun compactPowerMenuForwardsCoreNamedActions() {
        val actions = mutableListOf<String>()
        val paused = androidx.compose.runtime.mutableStateOf(false)
        compose.setContent {
            OrigamiTheme {
                Box(Modifier.fillMaxSize()) {
                    GuestScreen(
                        input = GuestInput(OrigamiMachine(NoHandle)),
                        pointerMode = AndroidTouchMode.TRACKPAD,
                        onPointerModeChange = {},
                        guestWidth = 640,
                        guestHeight = 480,
                        fullScreen = false,
                        onFullScreenChange = {},
                        onBack = {},
                        onConsole = {},
                        onPower = { actions += "power" },
                        onKeyboard = {},
                        compactLayout = true,
                        onPause = if (paused.value) null else ({ actions += "pause" }),
                        onResume = if (paused.value) ({ actions += "resume" }) else null,
                        onReset = { actions += "reset" },
                        onForceQuit = { actions += "force-quit" },
                        forceQuitLabel = "Force quit",
                    ) { modifier -> Box(modifier) }
                }
            }
        }

        compose.onNodeWithTag("guest-toolbar-power").assertIsDisplayed().performClick()
        compose.onNodeWithText(origamiUiString(OrigamiUiString.PAUSE)).performClick()
        compose.runOnIdle { assertEquals("pause", actions.last()) }
        compose.onNodeWithTag("guest-toolbar-power").performClick()
        compose.onNodeWithText(origamiUiString(OrigamiUiString.RESET)).performClick()
        compose.runOnIdle { assertEquals("reset", actions.last()) }
        compose.onNodeWithTag("guest-toolbar-power").performClick()
        compose.onNodeWithText(origamiUiString(OrigamiUiString.POWER_OFF)).performClick()
        compose.runOnIdle { assertEquals("power", actions.last()) }
        compose.onNodeWithTag("guest-toolbar-power").performClick()
        compose.onNodeWithText("Force quit").performClick()
        compose.runOnIdle { assertEquals("force-quit", actions.last()) }
        compose.runOnIdle { paused.value = true }
        compose.onNodeWithTag("guest-toolbar-power").performClick()
        compose.onNode(
            hasText(origamiUiString(OrigamiUiString.RESUME)) and hasAnyAncestor(isPopup()),
        ).performClick()
        compose.runOnIdle { assertEquals("resume", actions.last()) }
    }

    private fun assertPictureCommands(compactLayout: Boolean) {
        val commands = mutableListOf<PictureCommand>()
        compose.setContent {
            OrigamiTheme {
                val detailWidth = if (compactLayout) Modifier.fillMaxSize() else Modifier.widthIn(max = 480.dp).fillMaxWidth().height(600.dp)
                Box(detailWidth) {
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
                        compactLayout = compactLayout,
                        onPictureCommand = { command -> commands.add(command); Unit },
                    ) { modifier -> Box(modifier) }
                }
            }
        }

        listOf(
            OrigamiUiString.FIT to PictureCommand.FIT,
            OrigamiUiString.ACTUAL_SIZE to PictureCommand.ACTUAL_SIZE,
            OrigamiUiString.TWO_TIMES to PictureCommand.DOUBLE_SIZE,
        ).forEach { (label, command) ->
            compose.onNodeWithTag("guest-toolbar-more").assertIsDisplayed()
            try {
                compose.onNodeWithTag("guest-toolbar-more").performClick()
                val item = compose.onNodeWithText(origamiUiString(label))
                item.performClick()
            } catch (failure: Throwable) {
                compose.onRoot(useUnmergedTree = true).printToLog("GuestPictureCommandsTest")
                val viewport = runCatching { compose.onRoot(useUnmergedTree = true).fetchSemanticsNode().boundsInRoot }.getOrNull()
                val moreBounds = runCatching { compose.onNodeWithTag("guest-toolbar-more", useUnmergedTree = true).fetchSemanticsNode().boundsInRoot }.getOrNull()
                val itemBounds = runCatching { compose.onNodeWithText(origamiUiString(label), useUnmergedTree = true).fetchSemanticsNode().boundsInRoot }.getOrNull()
                failure.addSuppressed(AssertionError("viewport=$viewport More=$moreBounds item=$itemBounds label=${origamiUiString(label)}"))
                throw failure
            }
            compose.runOnIdle { assertEquals(command, commands.last()) }
        }

        compose.runOnIdle {
            assertEquals(listOf(PictureCommand.FIT, PictureCommand.ACTUAL_SIZE, PictureCommand.DOUBLE_SIZE), commands)
        }
    }
}
