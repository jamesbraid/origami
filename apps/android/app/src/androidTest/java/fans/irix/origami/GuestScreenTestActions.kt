package fans.irix.origami

import androidx.compose.ui.test.junit4.ComposeContentTestRule
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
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

/** Presses Show screen until the surface mounts: the offer can be a button and a snackbar at once, or gone mid-press. */
internal fun ComposeContentTestRule.showScreenUntilSurfaceMounts(timeoutMillis: Long = 60_000) {
    waitUntil(timeoutMillis) {
        if (onAllNodesWithTag("guest-surface", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty()) return@waitUntil true
        runCatching {
            onAllNodesWithText(uniffi.origami_ffi.origamiUiString(uniffi.origami_ffi.OrigamiUiString.SHOW_SCREEN)).onFirst().performClick()
        }
        false
    }
}
