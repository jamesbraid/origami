package fans.irix.origami

import androidx.compose.ui.test.junit4.ComposeContentTestRule
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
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

/** Waits for a started machine to show the console's Show screen button or the picture, presses the
 *  button once unless the picture already mounted, and waits for `guest-surface`. */
internal fun ComposeContentTestRule.openGuestScreen(startTimeoutMillis: Long = 60_000, mountTimeoutMillis: Long = 10_000) {
    fun mounted() = onAllNodesWithTag("guest-surface", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty()
    waitUntil(startTimeoutMillis) { mounted() || onAllNodesWithTag("show-screen").fetchSemanticsNodes().isNotEmpty() }
    if (!mounted()) {
        // The console can switch to the picture by itself between the check and the press.
        try { onNodeWithTag("show-screen").performClick() } catch (failure: AssertionError) { if (!mounted()) throw failure }
    }
    waitUntil(mountTimeoutMillis) { mounted() }
}
