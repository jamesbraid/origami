package fans.irix.origami

import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import uniffi.origami_ffi.OrigamiMachineState
import uniffi.origami_ffi.OrigamiMachineSummary
import uniffi.origami_ffi.OrigamiNetworkMode
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiUiString
import uniffi.origami_ffi.origamiHostNetworkModes
import uniffi.origami_ffi.OrigamiAndroidError
import uniffi.origami_ffi.origamiAndroidError

class NetworkSettingsScreenTest {
    @get:Rule val compose = createComposeRule()

    @Test fun startWaitsForNetworkSettingsAndErrorsOfferRetry() {
        val machine = OrigamiMachineSummary(
            "test", "Test machine", "indy", "Indy", null, null, emptyList(),
            true, true, 1u, 128u, OrigamiMachineState.NOT_RUNNING, null, false, null,
        )
        val modes = origamiHostNetworkModes()
        fun label(mode: OrigamiNetworkMode) = modes.first { it.mode == mode }.label
        val setting = mutableStateOf(NetworkSetting("test", null, true, null))
        var retried: String? = null
        var chosen: Pair<String, OrigamiNetworkMode>? = null
        compose.setContent {
            MachineLibrary(listOf(machine), expanded = false, network = setting.value, networkModes = modes,
                onNetworkRetry = { retried = it }, onNetwork = { key, mode -> chosen = key to mode })
        }
        compose.onNodeWithText("Test machine").performClick()
        compose.onNodeWithText(origamiUiString(OrigamiUiString.START)).assertIsNotEnabled()
        compose.runOnIdle { setting.value = NetworkSetting("test", null, false, NetworkProblem.Save) }
        compose.onNodeWithText(origamiAndroidError(OrigamiAndroidError.COULD_NOT_SAVE_NETWORK_SETTINGS)).assertIsDisplayed()
        compose.onNodeWithText(origamiUiString(OrigamiUiString.START)).assertIsNotEnabled()
        compose.onNodeWithText(origamiUiString(OrigamiUiString.CHECK_AGAIN)).performClick()
        compose.runOnIdle {
            assertEquals("test", retried)
            setting.value = NetworkSetting("test", OrigamiNetworkMode.NONE, false, null)
        }
        compose.onNodeWithText(label(OrigamiNetworkMode.NONE)).assertIsDisplayed()
        compose.onNodeWithText(label(OrigamiNetworkMode.USER)).assertIsDisplayed().performClick()
        compose.runOnIdle { assertEquals("test" to OrigamiNetworkMode.USER, chosen) }
        compose.onNodeWithText(origamiUiString(OrigamiUiString.START)).assertIsEnabled()
        compose.runOnIdle { setting.value = NetworkSetting("test", OrigamiNetworkMode.NONE, false, null, false) }
        compose.onNodeWithText(label(OrigamiNetworkMode.USER)).assertIsNotEnabled()
    }

    @Test fun privateModeUsesCoreChoiceAndStaysDisabledUntilBackendIsEnabled() {
        val machine = OrigamiMachineSummary(
            "test", "Test machine", "indy", "Indy", null, null, emptyList(),
            true, true, 1u, 128u, OrigamiMachineState.NOT_RUNNING, null, false, null,
        )
        val privateChoice = origamiHostNetworkModes().first { it.mode == OrigamiNetworkMode.PRIVATE }
        val enabled = mutableStateOf(false)
        val savedMode = mutableStateOf(OrigamiNetworkMode.NONE)
        var chosen: Pair<String, OrigamiNetworkMode>? = null
        compose.setContent {
            MachineLibrary(
                listOf(machine),
                expanded = false,
                network = NetworkSetting(machine.key, savedMode.value, false, null),
                networkModes = listOf(privateChoice),
                privateNetworkEnabled = enabled.value,
                onNetwork = { key, mode -> chosen = key to mode },
            )
        }

        compose.onNodeWithText(machine.name).performClick()
        compose.onNodeWithText(privateChoice.label).assertIsDisplayed().assertIsNotEnabled()
        compose.onNodeWithText(privateChoice.detail).assertIsDisplayed()
        compose.onNodeWithText(origamiUiString(OrigamiUiString.START)).assertIsEnabled()
        compose.runOnIdle { savedMode.value = OrigamiNetworkMode.PRIVATE }
        compose.onNodeWithText(origamiUiString(OrigamiUiString.START)).assertIsNotEnabled()
        compose.runOnIdle { enabled.value = true }
        compose.onNodeWithText(origamiUiString(OrigamiUiString.START)).assertIsEnabled()
        compose.onNodeWithText(privateChoice.label).performClick()
        compose.runOnIdle { assertEquals(machine.key to OrigamiNetworkMode.PRIVATE, chosen) }
    }

}
