package fans.irix.origami

import android.content.ComponentName
import android.content.ServiceConnection
import android.os.Bundle

import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.performClick
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import uniffi.origami_ffi.OrigamiAndroidError
import uniffi.origami_ffi.OrigamiLibraryLabel
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiUiString
import uniffi.origami_ffi.origamiAndroidError
import uniffi.origami_ffi.origamiLibraryLabel

class MainActivityTest {
    @get:Rule val compose = createAndroidComposeRule<MainActivity>()

    @Test fun opensTheMachineLibrary() {
        compose.onNodeWithText("Machines").assertIsDisplayed()
    }

    @Test fun diagnosticsOpensWithoutMachineAndSurvivesRecreation() {
        fun assertReport() {
            // Each group is its own text node, so the two titles are matched apart.
            val versions = origamiUiString(OrigamiUiString.VERSIONS)
            val computer = origamiUiString(OrigamiUiString.THIS_COMPUTER)
            val copy = origamiUiString(OrigamiUiString.COPY_REPORT)
            compose.waitUntil(10_000) {
                listOf(versions, computer, copy).all { compose.onAllNodesWithText(it).fetchSemanticsNodes().isNotEmpty() }
            }
            listOf(versions, computer, copy).forEach { compose.onNodeWithText(it).assertIsDisplayed() }
        }
        compose.onNodeWithContentDescription(origamiLibraryLabel(OrigamiLibraryLabel.MORE_OPTIONS)).performClick()
        compose.onNodeWithText("Diagnostics").performClick()
        assertReport()
        compose.activityRule.scenario.recreate()
        assertReport()
        val close = if (compose.activity.resources.configuration.screenWidthDp >= 600) "Close" else "Back"
        compose.onNodeWithContentDescription(close).performClick()
        compose.onNodeWithText("Machines").assertIsDisplayed()
        compose.onNodeWithContentDescription(origamiLibraryLabel(OrigamiLibraryLabel.MORE_OPTIONS)).performClick()
        compose.onNodeWithText("Diagnostics").performClick()
        assertReport()
    }
    @Test fun restoresDiagnosticsWhenServiceIsUnavailable() {
        compose.onNodeWithContentDescription(origamiLibraryLabel(OrigamiLibraryLabel.MORE_OPTIONS)).performClick()
        compose.onNodeWithText("Diagnostics").performClick()
        compose.activityRule.scenario.onActivity { activity ->
            val saved = Bundle().apply { putBoolean("diagnostics-open", true) }
            MainActivity::class.java.getDeclaredMethod("closeDetail")
                .apply { isAccessible = true }.invoke(activity)
            MainActivity::class.java.getDeclaredMethod("restoreDiagnostics", Bundle::class.java)
                .apply { isAccessible = true }.invoke(activity, saved)
            val connection = MainActivity::class.java.getDeclaredField("connection")
                .apply { isAccessible = true }.get(activity) as ServiceConnection
            connection.onServiceDisconnected(ComponentName(activity, SessionService::class.java))
        }
        compose.onNodeWithText("Diagnostics").assertIsDisplayed()
        assertTrue(compose.onAllNodesWithText(origamiAndroidError(OrigamiAndroidError.COULD_NOT_OPEN_THE_MACHINE_SERVICE)).fetchSemanticsNodes().isNotEmpty())
        compose.onNodeWithText("Copy report").assertDoesNotExist()
    }

}
