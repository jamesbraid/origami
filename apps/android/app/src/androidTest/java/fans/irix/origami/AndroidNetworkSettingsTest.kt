package fans.irix.origami

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import uniffi.origami_ffi.OrigamiBootConsole
import uniffi.origami_ffi.OrigamiChange
import uniffi.origami_ffi.OrigamiForward
import uniffi.origami_ffi.OrigamiMachineSettings
import uniffi.origami_ffi.OrigamiNetworkSetting
import uniffi.origami_ffi.OrigamiScsiAddress
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.OrigamiNetworkMode

class AndroidNetworkSettingsTest {
    @get:Rule val compose = createComposeRule()

    private fun settings(forwards: List<OrigamiForward>) = OrigamiMachineSettings(
        1u, "r4400", "R4400", 1u, listOf(1u), 128u,
        listOf(128u), emptyList(), emptyList(), OrigamiScsiAddress(0u, 1u), OrigamiScsiAddress(0u, 6u),
        OrigamiNetworkSetting(OrigamiNetworkMode.USER, null, null, null, "", null, "", "", emptyList()),
        forwards, emptyList(), "a", emptyList(), hostGpu = false,
    )

    @Test fun networkDoesNotOfferAddingRulesButKeepsExistingRuleRemoval() {
        val forward = OrigamiForward("ssh", "tcp", 2222u.toUShort(), 22u.toUShort())
        val changes = mutableListOf<OrigamiChange>()
        var locked by mutableStateOf(false)
        compose.setContent {
            AndroidMachineSettings(
                name = "Octane2",
                model = "Octane2",
                settings = settings(listOf(forward)),
                locked = locked,
                busy = false,
                expanded = false,
                networkModes = emptyList(),
                bootConsole = OrigamiBootConsole.SCREEN,
                onChange = changes::add,
                onNetwork = {},
                onPowerOff = {},
                onBack = {},
                initialPane = 4,
            )
        }
        compose.onNodeWithText("ssh").assertIsDisplayed()
        compose.onNodeWithText(settingText(OrigamiUiString.REMOVE)).performClick()
        compose.runOnIdle { assertEquals(listOf(OrigamiChange.RemoveForward("ssh")), changes) }
        compose.onNodeWithText(settingText(OrigamiUiString.ADD_A_PORT_FORWARD)).assertDoesNotExist()

        compose.runOnIdle { locked = true }
        compose.onNodeWithText(settingText(OrigamiUiString.REMOVE)).assertIsNotEnabled()
    }

    @Test fun emptyNetworkHidesPortForwardHeadingAndAddAction() {
        compose.setContent {
            AndroidMachineSettings(
                name = "Octane2",
                model = "Octane2",
                settings = settings(emptyList()),
                locked = false,
                busy = false,
                expanded = false,
                networkModes = emptyList(),
                bootConsole = OrigamiBootConsole.SCREEN,
                onChange = {},
                onNetwork = {},
                onPowerOff = {},
                onBack = {},
                initialPane = 4,
            )
        }
        compose.onNodeWithText(settingText(OrigamiUiString.PORT_FORWARDS)).assertDoesNotExist()
        compose.onNodeWithText(settingText(OrigamiUiString.ADD_A_PORT_FORWARD)).assertDoesNotExist()
    }
}
