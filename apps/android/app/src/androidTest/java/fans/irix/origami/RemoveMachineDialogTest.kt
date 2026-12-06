package fans.irix.origami

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import uniffi.origami_ffi.OrigamiAlertKind
import uniffi.origami_ffi.OrigamiButtonRole
import uniffi.origami_ffi.OrigamiPlatform
import uniffi.origami_ffi.OrigamiRemoved
import uniffi.origami_ffi.origamiAlert

class RemoveMachineDialogTest {
    @get:Rule val compose = createComposeRule()

    @Test fun cancelLeavesTheMachineAndShowsExternalDiskPreservation() {
        val plan = OrigamiRemoved("Indy", listOf("/external/irix.chd"))
        val alert = origamiAlert(OrigamiAlertKind.Remove(plan.name, plan.diskLeft), OrigamiPlatform.ANDROID)
        var showing by mutableStateOf(true)
        var removals = 0
        compose.setContent {
            if (showing) RemoveMachineDialog(plan, onDismiss = { showing = false }, onConfirm = { removals++ })
        }
        compose.onNodeWithText(alert.body).assertIsDisplayed()
        assertTrue(alert.body.contains("/external/irix.chd"))
        val cancel = alert.buttons.first { it.role == OrigamiButtonRole.CANCEL }
        compose.onNodeWithText(cancel.label).performClick()
        compose.runOnIdle { assertEquals(0, removals) }
    }
}
