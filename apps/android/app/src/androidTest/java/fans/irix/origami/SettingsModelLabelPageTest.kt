package fans.irix.origami

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import org.junit.Rule
import org.junit.Test
import uniffi.origami_ffi.OrigamiBootConsole
import uniffi.origami_ffi.OrigamiMachineSettings
import uniffi.origami_ffi.OrigamiMachineState
import uniffi.origami_ffi.OrigamiMachineSummary
import uniffi.origami_ffi.OrigamiNetworkMode
import uniffi.origami_ffi.OrigamiNetworkSetting
import uniffi.origami_ffi.OrigamiScsiAddress

/** Settings' General pane names the model the way loadSettings labels it. */
class SettingsModelLabelPageTest {
    @get:Rule val compose = createComposeRule()

    private val settings = OrigamiMachineSettings(
        1u, "r12000", "R12000", 1u, listOf(1u), 256u,
        listOf(256u), emptyList(), emptyList(), OrigamiScsiAddress(0u, 1u), OrigamiScsiAddress(0u, 6u),
        OrigamiNetworkSetting(OrigamiNetworkMode.NONE, null, null, null, "", null, "", "", emptyList()),
        emptyList(), emptyList(), "a", emptyList(), hostGpu = false,
    )
    private val octane = OrigamiMachineSummary("Octane", "Octane", "octane2", "Octane2", null, null, emptyList(),
        true, true, 1u, 256u, OrigamiMachineState.NOT_RUNNING, null, false, null)

    @Test fun generalShowsTheCoresProductLabelAndFallsBackToTheProduct() {
        var machines by mutableStateOf(listOf(octane))
        compose.setContent {
            AndroidMachineSettings(
                name = "Octane", model = settingsModelLabel(machines, "Octane", "octane2"), settings = settings,
                locked = false, busy = false, expanded = false, networkModes = emptyList(),
                bootConsole = OrigamiBootConsole.SCREEN, onChange = {}, onNetwork = {}, onPowerOff = {}, onBack = {},
                initialPane = 0,
            )
        }
        compose.onNodeWithText("Octane2").assertIsDisplayed()
        compose.onNodeWithText("octane2").assertDoesNotExist()

        machines = emptyList()
        compose.onNodeWithText("octane2").assertIsDisplayed()
    }
}
