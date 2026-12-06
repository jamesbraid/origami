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
