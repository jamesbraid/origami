package fans.irix.origami

import android.net.Uri
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import org.junit.Rule
import org.junit.Test
import uniffi.origami_ffi.OrigamiMachineState
import uniffi.origami_ffi.OrigamiMachineSummary
import uniffi.origami_ffi.OrigamiOffering
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiEngineName
import uniffi.origami_ffi.origamiUiString

/** The words Android shows where the desktop shows the core's words. */
class ReviewWordingTest {
    @get:Rule val compose = createComposeRule()

    private val indy = OrigamiOffering("indy.1", "Indy", "iris", "indy", "indy", "Indy", true, true, 1u, 1u, 128u, listOf(128u))
    private val octane = OrigamiOffering("octane2.1", "Octane2", "qemu", "octane2", "octane2", "Octane2", true, true, 1u, 1u, 256u, listOf(256u))

    private fun setup() = compose.setContent {
        MediaSetup(listOf(indy, octane), octane, "", null, null, false, null,
            onSelect = {}, onName = {}, onProm = {}, onDisk = {}, onCreate = {}, onCancel = {})
    }

    @Test fun newMachineNamesEnginesWithTheCoresWords() {
        setup()
        compose.onNodeWithText(origamiEngineName("qemu")).assertIsDisplayed().performClick()
        compose.onNodeWithText(origamiEngineName("iris")).assertIsDisplayed()
        compose.onNodeWithText("qemu").assertDoesNotExist()
    }

    @Test fun newMachineIsDismissedWithCancel() {
        setup()
        compose.onNodeWithContentDescription(origamiUiString(OrigamiUiString.CANCEL)).assertIsDisplayed()
    }

    @Test fun theNewMachineButtonHasASpokenName() {
        val machine = OrigamiMachineSummary("test", "Test machine", "indy", "Indy", null, null, emptyList(),
            true, true, 1u, 128u, OrigamiMachineState.NOT_RUNNING, null, false, null)
        compose.setContent { MachineLibrary(listOf(machine), expanded = false) }
        compose.onNodeWithTag("library-new-fab")
        compose.onNodeWithContentDescription(origamiUiString(OrigamiUiString.NEW_MACHINE)).assertIsDisplayed()
    }
}
