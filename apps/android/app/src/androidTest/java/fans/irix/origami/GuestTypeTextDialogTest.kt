package fans.irix.origami

import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextInput
import androidx.compose.runtime.getValue
import androidx.compose.runtime.setValue
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiUiString
import uniffi.origami_ffi.OrigamiAndroidError
import uniffi.origami_ffi.origamiAndroidError

class GuestTypeTextDialogTest {
    @get:Rule val compose = createComposeRule()

    @Test fun asyncInputFailureKeepsTheEnteredTextAndDialogOpen() {
        val request = GuestTextRequestState().apply { open("octane") }
        var completion: ((Boolean) -> Unit)? = null
        var dismissed = false
        compose.setContent {
            OrigamiTheme {
                GuestTypeTextDialog(
                    request = request,
                    guestKey = "octane",
                    onTypeText = {
                        val id = checkNotNull(request.begin("octane"))
                        completion = { success -> request.complete("octane", id, success) }
                    },
                    onDismiss = { request.dismiss("octane"); dismissed = true },
                )
            }
        }

        compose.onNodeWithTag("guest-type-text-field").performTextInput("guest text")
        compose.onNodeWithText(origamiUiString(OrigamiUiString.TYPE_IT)).performClick()
        compose.onNodeWithText(origamiUiString(OrigamiUiString.CANCEL)).assertIsNotEnabled()
        compose.runOnIdle { completion?.invoke(false) }

        compose.onNodeWithTag("guest-type-text-field").assertIsDisplayed()
        compose.onNodeWithText("guest text").assertIsDisplayed()
        compose.onNodeWithText(origamiAndroidError(OrigamiAndroidError.COULD_NOT_SEND_INPUT_TO_THE_MACHINE)).assertIsDisplayed()
        compose.runOnIdle { assertFalse(dismissed) }
    }

    @Test fun asyncInputSuccessClosesTheDialog() {
        val request = GuestTextRequestState().apply { open("octane") }
        var completion: ((Boolean) -> Unit)? = null
        var dismissed = false
        compose.setContent {
            OrigamiTheme {
                GuestTypeTextDialog(
                    request = request,
                    guestKey = "octane",
                    onTypeText = {
                        val id = checkNotNull(request.begin("octane"))
                        completion = { success -> request.complete("octane", id, success) }
                    },
                    onDismiss = { request.dismiss("octane"); dismissed = true },
                )
            }
        }

        compose.onNodeWithTag("guest-type-text-field").performTextInput("guest text")
        compose.onNodeWithText(origamiUiString(OrigamiUiString.TYPE_IT)).performClick()
        compose.runOnIdle { completion?.invoke(true) }

        compose.runOnIdle { assertTrue(dismissed) }
    }

    @Test fun staleCompletionDoesNotDismissANewDialog() {
        val request = GuestTextRequestState().apply { open("octane") }
        var shown by androidx.compose.runtime.mutableStateOf(true)
        val completions = mutableListOf<(Boolean) -> Unit>()
        var dismissals = 0
        compose.setContent {
            OrigamiTheme {
                if (shown) GuestTypeTextDialog(
                    request = request,
                    guestKey = "octane",
                    onTypeText = {
                        val id = checkNotNull(request.begin("octane"))
                        completions += { success -> request.complete("octane", id, success) }
                    },
                    onDismiss = { request.dismiss("octane"); dismissals++ },
                )
            }
        }

        compose.onNodeWithTag("guest-type-text-field").performTextInput("guest text")
        compose.onNodeWithText(origamiUiString(OrigamiUiString.TYPE_IT)).performClick()
        compose.runOnIdle { shown = false }
        compose.runOnIdle { shown = true }
        compose.runOnIdle { completions.first()(false) }

        compose.onNodeWithTag("guest-type-text-field").assertIsDisplayed()
        compose.onNodeWithText("guest text").assertIsDisplayed()
        compose.onNodeWithText(origamiAndroidError(OrigamiAndroidError.COULD_NOT_SEND_INPUT_TO_THE_MACHINE)).assertIsDisplayed()
        compose.runOnIdle { assertEquals(0, dismissals) }
    }

    @Test fun oldCompletionCannotChangeAReplacementRequest() {
        val request = GuestTextRequestState().apply { open("octane") }
        var shown by androidx.compose.runtime.mutableStateOf(true)
        val completions = mutableListOf<(Boolean) -> Unit>()
        var dismissals = 0
        compose.setContent {
            OrigamiTheme {
                if (shown) GuestTypeTextDialog(
                    request = request,
                    guestKey = "octane",
                    onTypeText = {
                        val id = checkNotNull(request.begin("octane"))
                        completions += { success -> request.complete("octane", id, success) }
                    },
                    onDismiss = { request.dismiss("octane"); shown = false; dismissals++ },
                )
            }
        }

        compose.onNodeWithTag("guest-type-text-field").performTextInput("first")
        compose.onNodeWithText(origamiUiString(OrigamiUiString.TYPE_IT)).performClick()
        compose.runOnIdle { completions[0](false) }
        compose.onNodeWithText(origamiUiString(OrigamiUiString.CANCEL)).performClick()
        compose.runOnIdle { shown = true }
        compose.onNodeWithTag("guest-type-text-field").performTextInput("second")
        compose.onNodeWithText(origamiUiString(OrigamiUiString.TYPE_IT)).performClick()
        compose.runOnIdle { completions[0](true) }

        compose.onNodeWithTag("guest-type-text-field").assertIsDisplayed()
        compose.onNodeWithText("second").assertIsDisplayed()
        compose.onNodeWithText(origamiUiString(OrigamiUiString.CANCEL)).assertIsNotEnabled()
        compose.runOnIdle { assertEquals(1, dismissals) }
    }
}
