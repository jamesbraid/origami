package fans.irix.origami

import androidx.compose.ui.test.junit4.ComposeContentTestRule
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick

internal fun ComposeContentTestRule.revealGuestToolbar() {
    if (onAllNodesWithTag("guest-toolbar-more").fetchSemanticsNodes().isEmpty()) {
        onNodeWithTag("guest-toolbar-expand").assertIsDisplayed().performClick()
    }
}

internal fun ComposeContentTestRule.openGuestMore() {
    revealGuestToolbar()
    onNodeWithTag("guest-toolbar-more").assertIsDisplayed().performClick()
}

/** Presses Show screen when the guest still offers it: the picture can mount between the check and the press. */
internal fun ComposeContentTestRule.showScreenIfOffered() {
    runCatching { onNodeWithText(uniffi.origami_ffi.origamiUiString(uniffi.origami_ffi.OrigamiUiString.SHOW_SCREEN)).performClick() }
}
