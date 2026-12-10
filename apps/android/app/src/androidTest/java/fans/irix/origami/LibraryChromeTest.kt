package fans.irix.origami

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.width
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.performScrollToIndex
import androidx.compose.ui.test.swipeUp
import androidx.compose.ui.test.swipeDown
import androidx.compose.ui.unit.dp
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalView
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import uniffi.origami_ffi.OrigamiMachineState
import uniffi.origami_ffi.OrigamiMachineSummary
import uniffi.origami_ffi.OrigamiCommand
import uniffi.origami_ffi.OrigamiEnabledWhen
import uniffi.origami_ffi.OrigamiLibraryLabel
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiLibraryLabel
import uniffi.origami_ffi.origamiUiString

class LibraryChromeTest {
    @get:Rule val compose = createComposeRule()
    private val machines = (0 until 30).map { n ->
        OrigamiMachineSummary("key$n", if (n == 29) "A very long workstation name with important ending" else "Indy $n", "indy", "Indy", null, null,
            emptyList(), false, true, 1u, 128u, OrigamiMachineState.NOT_RUNNING, null, false, null)
    }

    @Test fun phoneBarCollapsesAndNewMachineRemainsReachableInBothThemes() {
        val dark = mutableStateOf(false)
        var created = 0
        compose.setContent {
            MaterialTheme(colorScheme = if (dark.value) darkColorScheme() else lightColorScheme()) {
                Box(Modifier.width(360.dp)) {
                    MachineLibrary(machines, expanded = false, onNew = { created++ })
                }
            }
        }
        for (night in listOf(false, true)) {
            compose.runOnIdle { dark.value = night }
            if (night) {
                repeat(5) { compose.onNodeWithTag("machine-list").performTouchInput { swipeDown() } }
                compose.waitForIdle()
            }
            val before = compose.onNodeWithTag("library-app-bar").fetchSemanticsNode().size.height
            compose.onNodeWithTag("machine-list").performTouchInput { swipeUp() }
            compose.waitForIdle()
            val after = compose.onNodeWithTag("library-app-bar").fetchSemanticsNode().size.height
            assertTrue("app bar did not collapse: $before -> $after", after < before)
            compose.onNodeWithTag("library-new-fab").assertIsDisplayed().performClick()
        }
        compose.runOnIdle { assertTrue(created == 2) }
    }

    @Test fun emptyAndLoadingDoNotShowTheFloatingAction() {
        val loading = mutableStateOf(true)
        compose.setContent { MaterialTheme { MachineLibrary(emptyList(), expanded = false, loading = loading.value) } }
        compose.onNodeWithTag("library-new-fab").assertDoesNotExist()
        compose.runOnIdle { loading.value = false }
        compose.onNodeWithTag("library-empty").assertIsDisplayed()
        compose.onNodeWithTag("library-new-fab").assertDoesNotExist()
    }

    @Test fun expandedRowKeepsStartAtTrailingEdgeOfLongName() {
        val longName = machines.first().copy(name = "A very long workstation name with important ending")
        val command = OrigamiCommand("machine.start", "Start", "Start the machine", OrigamiEnabledWhen.MACHINE_STOPPED, emptyList())
        compose.setContent { MaterialTheme { MachineLibrary(listOf(longName), expanded = true, startCommand = command) } }
        val name = compose.onNodeWithTag("row-name-${longName.key}", useUnmergedTree = true).fetchSemanticsNode().boundsInRoot
        val start = compose.onNodeWithTag("row-start-${longName.key}", useUnmergedTree = true).fetchSemanticsNode().boundsInRoot
        assertTrue("Start overlaps the machine name", start.left >= name.right)
        assertTrue("Start is not aligned with the row", start.top < name.bottom)
    }

    @Test fun actualWindowKeepsChromeAndLastRowReachable() {
        val dark = mutableStateOf(false)
        val expanded = mutableStateOf(false)
        var view: android.view.View? = null
        compose.setContent {
            expanded.value = LocalConfiguration.current.screenWidthDp >= 600
            view = LocalView.current
            MaterialTheme(colorScheme = if (dark.value) darkColorScheme() else lightColorScheme()) {
                androidx.compose.material3.Surface {
                    MachineLibrary(machines, expanded = expanded.value)
                }
            }
        }
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val output = File(instrumentation.targetContext.getExternalFilesDir(null), "library-chrome-captures").apply { mkdirs() }
        for (night in listOf(false, true)) {
            compose.runOnIdle { dark.value = night }
            compose.onNodeWithTag("machine-list").performScrollToIndex(machines.lastIndex)
            compose.waitForIdle()
            val bar = compose.onNodeWithTag("library-app-bar").fetchSemanticsNode().boundsInRoot
            val title = compose.onNodeWithText(origamiUiString(OrigamiUiString.MACHINES)).fetchSemanticsNode().boundsInRoot
            val more = compose.onNodeWithContentDescription(origamiLibraryLabel(OrigamiLibraryLabel.MORE_OPTIONS)).fetchSemanticsNode().boundsInRoot
            val fab = compose.onNodeWithTag("library-new-fab").fetchSemanticsNode().boundsInRoot
            val last = compose.onNodeWithTag("row-name-key29", useUnmergedTree = true).fetchSemanticsNode().boundsInRoot
            val image = requireNotNull(instrumentation.uiAutomation.takeScreenshot())
            val host = requireNotNull(view)
            val location = IntArray(2).also(host::getLocationOnScreen)
            val insets = requireNotNull(ViewCompat.getRootWindowInsets(host)).getInsets(
                WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout(),
            )
            assertTrue("bar=$bar title=$title more=$more fab=$fab origin=${location.toList()} insets=$insets screen=${image.width}x${image.height}",
                title.top + location[1] >= insets.top && more.top + location[1] >= insets.top &&
                more.right + location[0] <= image.width - insets.right &&
                fab.left + location[0] >= insets.left && fab.right + location[0] <= image.width - insets.right &&
                fab.bottom + location[1] <= image.height - insets.bottom)
            assertTrue("last row is hidden by FAB", last.bottom <= fab.top)
            val file = File(output, "library-${if (expanded.value) "expanded" else "compact"}-${if (night) "dark" else "light"}.png")
            image.writePng(file)
        }
    }
}
