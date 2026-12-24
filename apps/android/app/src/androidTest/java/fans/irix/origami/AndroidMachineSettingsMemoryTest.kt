package fans.irix.origami

import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import uniffi.origami_ffi.OrigamiMemoryChoice
import uniffi.origami_ffi.OrigamiBootConsole
import uniffi.origami_ffi.OrigamiChange
import uniffi.origami_ffi.OrigamiMachineSettings
import uniffi.origami_ffi.OrigamiNetworkSetting
import uniffi.origami_ffi.OrigamiScsiAddress
import uniffi.origami_ffi.OrigamiSettingsLabel
import uniffi.origami_ffi.origamiSettingsLabel
import uniffi.origami_ffi.OrigamiNetworkMode

class AndroidMachineSettingsMemoryTest {
    @get:Rule val compose = createComposeRule()

    @Test fun processorOptionsUseCoreAdmissionAndKeepTheAllowedChoiceUsable() {
        val settings = OrigamiMachineSettings(
            1u, "r4400", "R4400", 1u, listOf(1u), 128u,
            listOf(64u, 128u), emptyList(), emptyList(), OrigamiScsiAddress(0u, 1u), OrigamiScsiAddress(0u, 6u),
            OrigamiNetworkSetting(OrigamiNetworkMode.NONE, null, null, null, "", null, "", "", emptyList()),
            emptyList(), emptyList(), "a", emptyList(), hostGpu = false,
        )
        val reason = "Needs more memory than this device has"
        val admissions = listOf(
            OrigamiMemoryChoice(64u, true, null),
            OrigamiMemoryChoice(128u, false, reason),
        )
        var change: OrigamiChange? = null
        compose.setContent {
            AndroidMachineSettings(
                name = "Indy",
                model = "Indy",
                settings = settings,
                locked = false,
                busy = false,
                expanded = false,
                networkModes = emptyList(),
                bootConsole = OrigamiBootConsole.SCREEN,
                onChange = { change = it },
                onNetwork = {},
                onPowerOff = {},
                onBack = {},
                memoryChoices = admissions,
                initialPane = 1,
            )
        }

        compose.onNodeWithText(reason).assertIsDisplayed()
        compose.onNodeWithText("128 MiB").performClick()
        compose.onNodeWithText("64 MiB").performClick()
        compose.runOnIdle { assertEquals(OrigamiChange.SetMemory(64u), change) }
    }

    @Test fun sharedNetworkShowsAllowOnlyWhenCoreReportsAccessIsOff() {
        val settings = OrigamiMachineSettings(
            1u, "r4400", "R4400", 1u, listOf(1u), 128u,
            listOf(128u), emptyList(), emptyList(), OrigamiScsiAddress(0u, 1u), OrigamiScsiAddress(0u, 6u),
            OrigamiNetworkSetting(OrigamiNetworkMode.USER, null, null, null, "", null, "", "", emptyList()),
            emptyList(), emptyList(), "a", emptyList(), hostGpu = false,
        )
        var allows = 0
        var available by mutableStateOf(false)
        compose.setContent {
            AndroidMachineSettings(
                name = "Indy",
                model = "Indy",
                settings = settings,
                locked = false,
                busy = false,
                expanded = false,
                networkModes = emptyList(),
                bootConsole = OrigamiBootConsole.SCREEN,
                onChange = {},
                onNetwork = {},
                onPowerOff = {},
                onBack = {},
                onAllowLocalNetwork = { allows++; available = true },
                localNetworkAvailable = available,
                initialPane = 4,
            )
        }
        compose.onNodeWithText(origamiSettingsLabel(OrigamiSettingsLabel.LOCAL_NETWORK_ACCESS_IS_OFF_IRIX)).assertIsDisplayed()
        compose.onNodeWithText(origamiSettingsLabel(OrigamiSettingsLabel.ALLOW)).performClick()
        compose.runOnIdle { assertEquals(1, allows) }
        compose.onNodeWithText(origamiSettingsLabel(OrigamiSettingsLabel.LOCAL_NETWORK_ACCESS_IS_OFF_IRIX)).assertDoesNotExist()
        compose.onNodeWithText(origamiSettingsLabel(OrigamiSettingsLabel.ALLOW)).assertDoesNotExist()
    }
}
