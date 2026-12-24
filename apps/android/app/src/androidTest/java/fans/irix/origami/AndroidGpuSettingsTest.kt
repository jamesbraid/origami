package fans.irix.origami

import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Rule
import org.junit.Test
import uniffi.origami_ffi.OrigamiBootConsole
import uniffi.origami_ffi.OrigamiChange
import uniffi.origami_ffi.OrigamiMachineSettings
import uniffi.origami_ffi.OrigamiNetworkMode
import uniffi.origami_ffi.OrigamiNetworkSetting
import uniffi.origami_ffi.OrigamiScsiAddress
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiUiString

/** The Graphics pane's GPU-accelerated graphics switch, in the core's words, only where the core offers it. */
class AndroidGpuSettingsTest {
    @get:Rule val compose = createComposeRule()

    private val title get() = origamiUiString(OrigamiUiString.GPU_ACCELERATED_GRAPHICS)
    private val detail get() = origamiUiString(OrigamiUiString.DRAWS_THIS_MACHINES_GRAPHICS_ON_YOUR_GPU)

    private fun settings(hostGpu: Boolean?) = OrigamiMachineSettings(
        1u, "r12000", "R12000", 1u, listOf(1u), 256u,
        listOf(256u), emptyList(), emptyList(), OrigamiScsiAddress(0u, 1u), OrigamiScsiAddress(0u, 6u),
        OrigamiNetworkSetting(OrigamiNetworkMode.NONE, null, null, null, "", null, "", "", emptyList()),
        emptyList(), emptyList(), "a", emptyList(), hostGpu = hostGpu,
    )

    private fun show(hostGpu: Boolean?, locked: Boolean = false, onChange: (OrigamiChange) -> Unit = {}) =
        compose.setContent {
            AndroidMachineSettings(
                name = "Octane2", model = "Octane2", settings = settings(hostGpu), locked = locked, busy = false,
                expanded = false, networkModes = emptyList(), bootConsole = OrigamiBootConsole.SCREEN,
                onChange = onChange, onNetwork = {}, onPowerOff = {}, onBack = {}, initialPane = 2,
            )
        }

    @Test fun theSwitchSaysWhatItDoesAndTurnsTheSettingOn() {
        var change: OrigamiChange? = null
        show(false) { change = it }
        compose.onNodeWithText(title).assertIsDisplayed()
        compose.onNodeWithText(detail).assertIsDisplayed()
        compose.onNodeWithText(title).performClick()
        compose.runOnIdle { assertEquals(OrigamiChange.SetHostGpu(true), change) }
    }

    @Test fun anOnSwitchTurnsTheSettingOff() {
        var change: OrigamiChange? = null
        show(true) { change = it }
        compose.onNodeWithText(title).performClick()
        compose.runOnIdle { assertEquals(OrigamiChange.SetHostGpu(false), change) }
    }

    @Test fun nothingIsShownWhereNoBoardCanDrawOnTheHostGpu() {
        show(null)
        compose.onNodeWithText(title).assertDoesNotExist()
        compose.onNodeWithText(detail).assertDoesNotExist()
    }

    @Test fun aRunningMachineKeepsTheSwitchAsItIs() {
        var change: OrigamiChange? = null
        show(false, locked = true) { change = it }
        compose.onNodeWithText(title).performClick()
        compose.runOnIdle { assertNull(change) }
    }
}
