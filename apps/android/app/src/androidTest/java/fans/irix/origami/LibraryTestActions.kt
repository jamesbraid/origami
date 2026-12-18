package fans.irix.origami

import androidx.compose.runtime.State
import androidx.compose.ui.test.junit4.AndroidComposeTestRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.test.ext.junit.rules.ActivityScenarioRule
import uniffi.origami_ffi.OrigamiMachineSummary

/** Waits until the activity's library holds `key` and the list shows. A list drawn before a machine was made
 *  stays on screen until the refresh for it lands, and scrolling to the machine's row earlier finds nothing. */
internal fun AndroidComposeTestRule<ActivityScenarioRule<MainActivity>, MainActivity>.awaitMachineInLibrary(key: String) {
    waitUntil(10_000) {
        var present = false
        activityRule.scenario.onActivity { activity ->
            @Suppress("UNCHECKED_CAST")
            val state = MainActivity::class.java.getDeclaredField("machines\$delegate")
                .apply { isAccessible = true }.get(activity) as State<List<OrigamiMachineSummary>>
            present = state.value.any { it.key == key }
        }
        present && onAllNodesWithTag("machine-list").fetchSemanticsNodes().isNotEmpty()
    }
}
