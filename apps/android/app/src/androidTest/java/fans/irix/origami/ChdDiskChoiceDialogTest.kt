package fans.irix.origami

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiDiskLabels
import uniffi.origami_ffi.origamiUiString

class ChdDiskChoiceDialogTest {
    @get:Rule val compose = createComposeRule()

    @Test fun defaultKeepsChangesApart() {
        var choice: Pair<String, Boolean>? = null
        compose.setContent { ChdDiskChoiceDialog("run-1", { id, apart -> choice = id to apart }, {}) }
        compose.onNodeWithText(origamiUiString(OrigamiUiString.HOW_SHOULD_CHANGES_BE_KEPT)).assertIsDisplayed()
        compose.onNodeWithText(origamiUiString(OrigamiUiString.CONTINUE)).performClick()
        compose.runOnIdle { assertEquals("run-1" to true, choice) }
    }

    @Test fun alternateSavesIntoTheCopiedImage() {
        var choice: Pair<String, Boolean>? = null
        compose.setContent { ChdDiskChoiceDialog("run-2", { id, apart -> choice = id to apart }, {}) }
        compose.onNodeWithText(origamiDiskLabels().keep[1]).performClick()
        compose.onNodeWithText(origamiUiString(OrigamiUiString.CONTINUE)).performClick()
        compose.runOnIdle { assertEquals("run-2" to false, choice) }
    }

    @Test fun cancelDoesNotChooseAnOverlay() {
        var cancelled = false
        var choice: Pair<String, Boolean>? = null
        compose.setContent { ChdDiskChoiceDialog("run-3", { id, apart -> choice = id to apart }, { cancelled = true }) }
        compose.onNodeWithText(origamiUiString(OrigamiUiString.CANCEL)).performClick()
        compose.runOnIdle {
            assertTrue(cancelled)
            assertNull(choice)
        }
    }

    @Test fun restorationKeepsChoiceButNewRunResetsIt() {
        val restoration = StateRestorationTester(compose)
        var runId by mutableStateOf("old-run")
        var choice: Pair<String, Boolean>? = null
        restoration.setContent { ChdDiskChoiceDialog(runId, { id, apart -> choice = id to apart }, {}) }
        compose.onNodeWithText(origamiDiskLabels().keep[1]).performClick()
        restoration.emulateSavedInstanceStateRestore()
        compose.onNodeWithText(origamiUiString(OrigamiUiString.CONTINUE)).performClick()
        compose.runOnIdle {
            assertEquals("old-run" to false, choice)
            runId = "new-run"
        }
        compose.onNodeWithText(origamiUiString(OrigamiUiString.CONTINUE)).performClick()
        compose.runOnIdle { assertEquals("new-run" to true, choice) }
    }
}
