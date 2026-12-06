package fans.irix.origami

import androidx.activity.BackEventCompat
import androidx.activity.ComponentActivity
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithTag
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test

class PredictivePaneBackInstrumentedTest {
    @get:Rule val compose = createAndroidComposeRule<ComponentActivity>()

    @Test fun progressCancelsWithoutNavigatingAndCommitNavigatesOnce() {
        var backs = 0
        val preview = PredictiveLibraryPreview()
        compose.setContent {
            CompositionLocalProvider(LocalPredictiveLibraryPreview provides preview) {
                val motion = predictivePaneBack(previewLibrary = true) { backs++ }
                Box(Modifier.fillMaxSize().then(motion).testTag("predictive-pane"))
            }
        }
        val initial = compose.onNodeWithTag("predictive-pane").fetchSemanticsNode().boundsInRoot
        val event = BackEventCompat(0f, 0f, 0.6f, BackEventCompat.EDGE_LEFT)
        compose.activityRule.scenario.onActivity { it.onBackPressedDispatcher.dispatchOnBackStarted(event) }
        compose.activityRule.scenario.onActivity { it.onBackPressedDispatcher.dispatchOnBackProgressed(event) }
        compose.waitUntil(10_000) {
            compose.onNodeWithTag("predictive-pane").fetchSemanticsNode().boundsInRoot.left > initial.left
        }
        assertEquals(true, preview.visible)
        compose.activityRule.scenario.onActivity { it.onBackPressedDispatcher.dispatchOnBackCancelled() }
        compose.waitUntil(10_000) {
            compose.onNodeWithTag("predictive-pane").fetchSemanticsNode().boundsInRoot.left == initial.left
        }
        assertEquals(false, preview.visible)
        assertEquals(0, backs)
        compose.activityRule.scenario.onActivity { it.onBackPressedDispatcher.onBackPressed() }
        compose.waitUntil(10_000) { backs == 1 }
        assertEquals(1, backs)
    }
}
