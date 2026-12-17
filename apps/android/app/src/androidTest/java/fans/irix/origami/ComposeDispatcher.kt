package fans.irix.origami

import androidx.activity.ComponentActivity
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.junit4.ComposeContentTestRule
import androidx.compose.ui.test.junit4.ComposeTestRule
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.junit4.createEmptyComposeRule
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.TestDispatcher

// The rules' default UnconfinedTestDispatcher resumes a coroutine that a worker finishes on that worker, frame loop included.
fun composeDispatcher(): TestDispatcher = StandardTestDispatcher()

@OptIn(ExperimentalTestApi::class)
fun composeRule(): ComposeContentTestRule = createComposeRule(composeDispatcher())

@OptIn(ExperimentalTestApi::class)
internal inline fun <reified A : ComponentActivity> activityComposeRule() = createAndroidComposeRule<A>(composeDispatcher())

@OptIn(ExperimentalTestApi::class)
fun emptyComposeRule(): ComposeTestRule = createEmptyComposeRule(composeDispatcher())
