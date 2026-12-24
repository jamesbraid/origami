package fans.irix.origami

import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotSelected
import androidx.compose.ui.test.assertIsSelected
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import uniffi.origami_ffi.OrigamiMachineState
import uniffi.origami_ffi.OrigamiCdChange
import uniffi.origami_ffi.OrigamiMachineSummary
import uniffi.origami_ffi.OrigamiScsiAddress
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiUiString
import uniffi.origami_ffi.OrigamiNetworkMode

class LibraryScreenTest {
    @get:Rule val compose = createComposeRule()

    private val machine = OrigamiMachineSummary(
        "test", "Test machine", "indy", "Indy", null, null, emptyList(),
        true, true, 1u, 128u, OrigamiMachineState.NOT_RUNNING, null, false, null,
    )

    @Test fun phoneOpensDetailsAndReturnsToLibrary() {
        compose.setContent { MachineLibrary(listOf(machine), expanded = false) }
        compose.onNodeWithText("Test machine").performClick()
        compose.onNodeWithTag("machine-details").assertIsDisplayed()
        compose.onNodeWithContentDescription("Back").performClick()
        compose.onNodeWithText("Machines").assertIsDisplayed()
    }

    @Test fun tabletKeepsLibraryBesideDetails() {
        compose.setContent { MachineLibrary(listOf(machine), expanded = true) }
        compose.onNodeWithText("Test machine").performClick()
        compose.onNodeWithText("Machines").assertIsDisplayed()
        compose.onNodeWithTag("machine-details").assertIsDisplayed()
    }

    @Test fun tabletMarksTheOpenMachineInTheList() {
        compose.setContent { MachineLibrary(listOf(machine), expanded = true) }
        val row = compose.onNode(hasAnyAncestor(hasTestTag("machine-list")) and hasClickAction())
        row.assertIsNotSelected()
        compose.onNodeWithText("Test machine").performClick()
        row.assertIsSelected()
    }

    @Test fun startUsesSelectedMachine() {
        var selected: String? = null
        compose.setContent {
            MachineLibrary(listOf(machine), expanded = false, onStart = { selected = it })
        }
        compose.onNodeWithText("Test machine").performClick()
        compose.onNodeWithText("Start").performClick()
        compose.runOnIdle { assertEquals("test", selected) }
    }


    @Test fun screenRequiresAConfiguredDisplayOrLiveFrameSource() {
        val displays = mutableStateOf(emptySet<String>())
        val running = machine.copy(state = OrigamiMachineState.RUNNING, hasDisplay = false)
        compose.setContent {
            MachineLibrary(listOf(running), expanded = false, displayKeys = displays.value)
        }
        compose.onNodeWithText("Test machine").performClick()
        compose.onNodeWithText("Screen").assertDoesNotExist()
        compose.runOnIdle { displays.value = setOf("test") }
        compose.onNodeWithText("Screen").assertIsDisplayed()
    }

    @Test fun runningMachineOffersPauseAndStop() {
        var command: String? = null
        val running = machine.copy(state = OrigamiMachineState.RUNNING)
        compose.setContent {
            MachineLibrary(listOf(running), expanded = false, onAction = { _, action -> command = action })
        }
        compose.onNodeWithText("Test machine").performClick()
        compose.onNodeWithText("Pause").performClick()
        compose.runOnIdle { assertEquals(SessionService.ACTION_PAUSE, command) }
        compose.onNodeWithText(origamiUiString(OrigamiUiString.POWER_OFF)).performScrollTo().assertIsDisplayed()
    }


    @Test fun runningMachineOpensItsScreen() {
        var selected: String? = null
        val running = machine.copy(state = OrigamiMachineState.RUNNING)
        compose.setContent {
            MachineLibrary(listOf(running), expanded = false, onScreen = { selected = it })
        }
        compose.onNodeWithText("Test machine").performClick()
        compose.onNodeWithText("Screen").performClick()
        compose.runOnIdle { assertEquals("test", selected) }
    }


    @Test fun diagnosticsUsesSelectedMachine() {
        var selected: String? = null
        compose.setContent {
            MachineLibrary(listOf(machine), expanded = false, onDiagnostics = { selected = it })
        }
        compose.onNodeWithText("Test machine").performClick()
        compose.onNodeWithContentDescription(origamiUiString(OrigamiUiString.MORE)).performClick()
        compose.onNodeWithText("Diagnostics").performClick()
        compose.runOnIdle { assertEquals("test", selected) }
    }


    @Test fun runningMachineOpensItsSerialConsole() {
        var selected: String? = null
        val running = machine.copy(state = OrigamiMachineState.RUNNING)
        compose.setContent {
            MachineLibrary(listOf(running), expanded = false, onSerial = { selected = it })
        }
        compose.onNodeWithText("Test machine").performClick()
        compose.onNodeWithText(origamiUiString(OrigamiUiString.CONSOLE)).performClick()
        compose.runOnIdle { assertEquals("test", selected) }
    }

    @Test fun removableMediaUsesSelectedMachine() {
        var chosen: String? = null
        val blockedKey = mutableStateOf<String?>(null)
        val other = machine.copy(key = "other", name = "Other machine")
        compose.setContent {
            MachineLibrary(listOf(machine, other), expanded = false,
                network = NetworkSetting("other", OrigamiNetworkMode.NONE, false, null), startBlockedKey = blockedKey.value,
                removableMedia = { selected ->
                    RemovableMedia(OrigamiCdChange(null, OrigamiScsiAddress(0u, 4u), true, false, null), busy = false,
                        onChoose = { chosen = selected.key }, onDetach = {})
                })
        }
        compose.onNodeWithText("Other machine").performClick()
        compose.onNodeWithText("Start").assertIsEnabled()
        compose.onNodeWithText(origamiUiString(OrigamiUiString.INSERT_A_CD_IMAGE)).performScrollTo().performClick()
        compose.runOnIdle {
            assertEquals("other", chosen)
            blockedKey.value = "other"
        }
        compose.onNodeWithText("Start").performScrollTo().assertIsNotEnabled()
    }

}
