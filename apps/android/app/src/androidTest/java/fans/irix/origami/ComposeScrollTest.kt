package fans.irix.origami

import androidx.compose.foundation.layout.height
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.Text
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.unit.dp
import java.util.concurrent.TimeUnit
import org.junit.Rule
import org.junit.Test
import org.junit.rules.Timeout

// The scroll must finish on the standard test dispatcher; unbounded, it looped for the whole run.
class ComposeScrollTest {
    @get:Rule(order = 0) val timeout = Timeout(30, TimeUnit.SECONDS)
    @get:Rule(order = 1) val compose = composeRule()

    @Test fun scrollingToAnItemBelowTheFoldFinishes() {
        compose.setContent {
            LazyColumn(Modifier.testTag("list")) { items(100) { Text("Item $it", Modifier.height(48.dp)) } }
        }
        compose.onNodeWithTag("list").performScrollToNode(hasText("Item 90"))
        compose.onNodeWithText("Item 90").assertIsDisplayed()
    }
}
