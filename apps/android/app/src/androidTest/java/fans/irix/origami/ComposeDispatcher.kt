package fans.irix.origami

import android.os.Looper
import androidx.activity.ComponentActivity
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.IdlingResource
import androidx.compose.ui.test.junit4.ComposeContentTestRule
import androidx.compose.ui.test.junit4.ComposeTestRule
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.junit4.createEmptyComposeRule
import kotlinx.coroutines.test.StandardTestDispatcher
import kotlinx.coroutines.test.TestDispatcher

// The rules' default UnconfinedTestDispatcher resumes a coroutine that a worker finishes on that worker, frame loop included.
fun composeDispatcher(): TestDispatcher = StandardTestDispatcher()

// Compose's idling does not count a task waiting on the scheduler as work, so a scroll action's coroutine never ran
// while the screen was quiet and performScrollToNode looped for good. Idle checks run on main, so this runs it there.
internal class RunDueTasks(private val dispatcher: TestDispatcher) : IdlingResource {
    override val isIdleNow: Boolean
        get() {
            if (Looper.myLooper() == Looper.getMainLooper()) dispatcher.scheduler.runCurrent()
            return true
        }
}

@OptIn(ExperimentalTestApi::class)
fun composeRule(): ComposeContentTestRule = composeDispatcher().let { dispatcher ->
    createComposeRule(dispatcher).apply { registerIdlingResource(RunDueTasks(dispatcher)) }
}

@OptIn(ExperimentalTestApi::class)
internal inline fun <reified A : ComponentActivity> activityComposeRule() = composeDispatcher().let { dispatcher ->
    createAndroidComposeRule<A>(dispatcher).apply { registerIdlingResource(RunDueTasks(dispatcher)) }
}

@OptIn(ExperimentalTestApi::class)
fun emptyComposeRule(): ComposeTestRule = composeDispatcher().let { dispatcher ->
    createEmptyComposeRule(dispatcher).apply { registerIdlingResource(RunDueTasks(dispatcher)) }
}
