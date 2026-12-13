package fans.irix.origami

import android.content.res.Configuration
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.Density
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import uniffi.origami_ffi.OrigamiActionKind
import uniffi.origami_ffi.OrigamiConsoleView
import uniffi.origami_ffi.OrigamiErrorFix
import uniffi.origami_ffi.OrigamiErrorInfo
import uniffi.origami_ffi.OrigamiErrorKind
import uniffi.origami_ffi.OrigamiExitReason
import uniffi.origami_ffi.OrigamiMachineState
import uniffi.origami_ffi.OrigamiMachineSummary
import uniffi.origami_ffi.OrigamiMachineView
import uniffi.origami_ffi.OrigamiPlatform
import uniffi.origami_ffi.OrigamiRunProblem
import uniffi.origami_ffi.OrigamiShownState
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiMachineCard
import uniffi.origami_ffi.origamiStateLabel
import uniffi.origami_ffi.origamiUiString
import uniffi.origami_ffi.origamiAndroidClosedOrigami
import uniffi.origami_ffi.origamiCloseOtherApps
import uniffi.origami_ffi.origamiStoppedByAndroid
import uniffi.origami_ffi.OrigamiNetworkMode

class MachineFailureTest {
    @get:Rule val compose = createComposeRule()

    private val machine = OrigamiMachineSummary(
        "indy", "Indy", "indy", "Indy", null, null, emptyList(), false, true,
        1u, 128u, OrigamiMachineState.NOT_RUNNING, null, false, null,
    )
    private val view = OrigamiMachineView(
        "indy", "Indy", "indy", "iris", false, OrigamiMachineState.NOT_RUNNING, OrigamiShownState.STOPPED, null, null,
        null, null, null, null, "", null, emptyList(), OrigamiConsoleView(false, null, 0uL), false, null,
    )
    private val navigation = LibraryNavigation().apply { select(machine.key) }

    @Test fun diskWriteBannerShowsCoreMessageAndPowersOffOnlyItsMachine() {
        val message = origamiUiString(OrigamiUiString.THE_MACHINE_PAUSED_BECAUSE_THERES_NO)
        val failed = view.copy(
            key = "octane",
            state = OrigamiMachineState.PAUSED,
            problem = OrigamiRunProblem.DISK_WRITE_NO_SPACE,
            lastError = message,
        )
        val shown = mutableStateOf(failed)
        val stopped = mutableListOf<String>()
        compose.setContent {
            MaterialTheme {
                GuestStorageNotice(shown.value, onPowerOff = { stopped += it })
            }
        }
        compose.onNodeWithText(message).assertIsDisplayed()
        val button = origamiUiString(OrigamiUiString.POWER_OFF)
        compose.onNodeWithText(button).performClick()
        compose.runOnIdle {
            assertEquals(listOf(failed.key), stopped)
            shown.value = failed.copy(key = "other", problem = null)
        }
        compose.onNodeWithText(message).assertDoesNotExist()
        compose.onNodeWithText(button).assertDoesNotExist()
        compose.runOnIdle {
            shown.value = failed.copy(state = OrigamiMachineState.RUNNING)
        }
        compose.onNodeWithText(message).assertDoesNotExist()
    }

    @Test fun phoneShowsCoreFailureAndRoutesItsFixAndRetry() {
        val failed = view.copy(startError = OrigamiErrorInfo(
            OrigamiErrorKind.IO, "Origami couldn't read the firmware.", "firmware open failed", OrigamiErrorFix.CHOOSE_FIRMWARE,
        ))
        val actions = mutableListOf<Pair<String, OrigamiActionKind>>()
        val started = mutableListOf<String>()
        compose.setContent {
            MaterialTheme(colorScheme = darkColorScheme()) {
                Box(Modifier.width(320.dp)) {
                    MachineLibrary(listOf(machine), expanded = false, navigation = navigation,
                        machineView = failed, onFailureFix = { key, action -> actions += key to action },
                        supportedFailureFixes = setOf(OrigamiActionKind.CHOOSE_FIRMWARE),
                        onStart = { started += it })
                }
            }
        }
        compose.onNodeWithText("Indy couldn't start").performScrollTo().assertIsDisplayed()
        compose.onNodeWithText("Origami couldn't read the firmware.").performScrollTo().assertIsDisplayed()
        compose.onNodeWithText("firmware open failed").assertDoesNotExist()
        compose.onNodeWithText("Show details").performScrollTo().performClick()
        compose.onNodeWithText("firmware open failed").performScrollTo().assertIsDisplayed()
        compose.onNodeWithText("Copy").performScrollTo().assertIsDisplayed()
        compose.onNodeWithText("Choose firmware files…").performScrollTo().performClick()
        compose.onNodeWithText("Try again").performScrollTo().performClick()
        compose.runOnIdle {
            assertEquals(listOf(machine.key to OrigamiActionKind.CHOOSE_FIRMWARE), actions)
            assertEquals(listOf(machine.key), started)
        }
    }

    @Test fun interruptionNoticeUsesCoreMemoryWordsAndDetailsActionWithoutLeakingUnmatchedExitText() {
        val coreDetail = "The previous run ended without reporting why."
        val exitDescription = "MemoryLimiter:AnonSwap " + "x".repeat(1500)
        val evidence = AndroidProcessExitEvidence(
            machine.key, "session", 1234, 1000L, AndroidExitCause.LOW_MEMORY, exitDescription,
        )
        val notice = mutableStateOf(InterruptionWarning.Notice(coreDetail, evidence))
        val started = mutableListOf<String>()
        compose.setContent {
            MaterialTheme {
                Box(Modifier.width(412.dp)) {
                    MachineLibrary(
                        listOf(machine), expanded = false, navigation = navigation,
                        network = NetworkSetting(machine.key, OrigamiNetworkMode.NONE, false, null),
                        interruption = notice.value,
                        onStart = { started += it },
                    )
                }
            }
        }
        val title = origamiStoppedByAndroid(machine.name)
        val body = origamiAndroidClosedOrigami(machine.name)
        val advice = origamiCloseOtherApps(machine.name)
        compose.onNodeWithText(title).performScrollTo().assertIsDisplayed()
        compose.onNodeWithText(body).performScrollTo().assertIsDisplayed()
        compose.onNodeWithText(advice).performScrollTo().assertIsDisplayed()
        compose.onNodeWithText(coreDetail, substring = true).assertDoesNotExist()
        compose.onNodeWithText("Show details").performScrollTo().performClick()
        assertTrue(compose.onAllNodesWithText(coreDetail, substring = true).fetchSemanticsNodes().isNotEmpty())
        assertTrue(compose.onAllNodesWithText(exitDescription.take(1024), substring = true).fetchSemanticsNodes().isNotEmpty())
        assertTrue(compose.onAllNodesWithText(exitDescription.take(1025), substring = true).fetchSemanticsNodes().isEmpty())
        compose.onNodeWithText(origamiUiString(OrigamiUiString.START_AGAIN))
            .performScrollTo().performClick()
        compose.runOnIdle { assertEquals(listOf(machine.key), started) }

        compose.runOnIdle { notice.value = InterruptionWarning.Notice(coreDetail, null) }
        compose.onNodeWithText(coreDetail).assertDoesNotExist()
        compose.onNodeWithText("Show details").performScrollTo().performClick()
        compose.onNodeWithText(coreDetail).performScrollTo().assertIsDisplayed()
        assertTrue(compose.onAllNodesWithText(advice).fetchSemanticsNodes().isEmpty())
    }

    @Test fun coreStateCardsKeepOnlyWorkingAndroidActionsAcrossLayoutsAndThemes() {
        val cases = listOf(
            Triple(machine.copy(needsUpgrade = true), "upgrade", "Made by an older Origami" to "Upgrade"),
            Triple(machine.copy(problem = "The machine configuration could not be read."), "cant-open", "Indy can't be opened" to "Show details"),
            Triple(machine.copy(state = OrigamiMachineState.LEFT_RUNNING), "left-running", "Running without Origami" to "Reconnect"),
        )
        val summaryState = mutableStateOf(machine)
        val expandedState = mutableStateOf(false)
        val darkState = mutableStateOf(false)
        val selected = LibraryNavigation()
        var upgraded: String? = null
        var reconnected: String? = null
        compose.setContent {
            MaterialTheme(colorScheme = if (darkState.value) darkColorScheme() else lightColorScheme()) {
                Row(Modifier.horizontalScroll(rememberScrollState())) {
                    Box(Modifier.width(if (expandedState.value) 1000.dp else 320.dp)) {
                        MachineLibrary(listOf(summaryState.value), expanded = expandedState.value, navigation = selected,
                            network = NetworkSetting(summaryState.value.key, OrigamiNetworkMode.NONE, false, null),
                            onUpgradeMachine = { upgraded = it },
                            onReconnectMachine = { reconnected = it })
                    }
                }
            }
        }
        for (expanded in listOf(false, true)) {
            for (dark in listOf(false, true)) {
                for ((summary, state, expected) in cases) {
                    upgraded = null
                    reconnected = null
                    compose.runOnIdle {
                        expandedState.value = expanded
                        darkState.value = dark
                        summaryState.value = summary
                        selected.select(summary.key)
                    }
                    compose.onNodeWithText(expected.first).performScrollTo().assertIsDisplayed()
                    compose.onNodeWithTag("machine-state-card").assertIsDisplayed()
                    compose.onNodeWithText(expected.second).performScrollTo().performClick()
                    when (state) {
                        "left-running" ->
                            compose.runOnIdle { assertEquals(summary.key, reconnected) }
                        "upgrade" -> compose.runOnIdle { assertEquals(summary.key, upgraded) }
                        else -> summary.problem?.let { problem ->
                            compose.onNodeWithText(problem).performScrollTo().assertIsDisplayed()
                            compose.onNodeWithText("Copy").performScrollTo().assertIsDisplayed()
                        }
                    }
                    compose.onNodeWithText("Power off").assertDoesNotExist()
                }
            }
        }
    }

    @Test fun tabletOffersRestartAfterCrashAndOrdinaryStartAfterCleanExit() {
        val exit = view.copy(state = OrigamiMachineState.EXITED, shown = OrigamiShownState.EXITED,
            exitReason = OrigamiExitReason.CRASHED,
            exitDetail = "signal 9", reason = "The machine ended: signal 9.")
        val active = mutableStateOf<OrigamiMachineView?>(null)
        val started = mutableListOf<String>()
        compose.setContent {
            MaterialTheme(colorScheme = lightColorScheme()) {
                Row(Modifier.horizontalScroll(rememberScrollState())) {
                    Box(Modifier.width(850.dp)) {
                        val summary = if (active.value?.exitReason == OrigamiExitReason.GUEST_POWERED_OFF) {
                            machine
                        } else machine.copy(state = OrigamiMachineState.EXITED)
                        MachineLibrary(listOf(summary), expanded = true, hideList = true, navigation = navigation,
                            machineView = active.value, onStart = { started += it })
                    }
                }
            }
        }
        compose.onNodeWithText("Start again").assertDoesNotExist()
        compose.runOnIdle { active.value = exit }
        compose.onNodeWithText("Stopped unexpectedly").performScrollTo().assertIsDisplayed()
        compose.onNodeWithText("Start again").performScrollTo().performClick()
        compose.onNodeWithText("Show details").performScrollTo().performClick()
        compose.onNodeWithText("signal 9").performScrollTo().assertIsDisplayed()
        compose.runOnIdle {
            assertEquals(listOf(machine.key), started)
            active.value = exit.copy(shown = OrigamiShownState.STOPPED, exitReason = OrigamiExitReason.GUEST_POWERED_OFF)
        }
        compose.onNodeWithText("Start again").assertDoesNotExist()
        compose.onNodeWithText("Start").performScrollTo().assertIsDisplayed()
    }

    @Test fun unavailableRepairActionsDoNotLeadToUnrelatedSettings() {
        val error = OrigamiErrorInfo(
            OrigamiErrorKind.IO, "Could not open the file.", "media open failed", OrigamiErrorFix.CHOOSE_DISK,
        )
        val failure = mutableStateOf(error)
        compose.setContent {
            MaterialTheme {
                MachineLibrary(listOf(machine), expanded = false, navigation = navigation,
                    machineView = view.copy(startError = failure.value))
            }
        }
        compose.onNodeWithText("Choose a disk…").assertDoesNotExist()
        compose.runOnIdle { failure.value = error.copy(fix = OrigamiErrorFix.CHOOSE_FIRMWARE) }
        compose.onNodeWithText("Choose firmware files…").assertDoesNotExist()
        compose.onNodeWithText("Try again").performScrollTo().assertIsDisplayed()
        compose.onNodeWithText("Show details").performScrollTo().assertIsDisplayed()
        compose.runOnIdle { failure.value = error.copy(fix = OrigamiErrorFix.OPEN_SETTINGS) }
        compose.onNodeWithText("Open settings").performScrollTo().assertIsDisplayed()
    }

    @Test fun capturesUnreadableUpgradeAndLeftRunningCardsInBothThemesAndWidths() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val directory = File(instrumentation.targetContext.getExternalFilesDir(null), "screen-captures")
            .apply { mkdirs() }
        val states = listOf(
            Triple(machine.copy(needsUpgrade = true), "upgrade", "Made by an older Origami"),
            Triple(machine.copy(problem = "The machine configuration could not be read."), "cant-open", "Indy can't be opened"),
            Triple(machine.copy(state = OrigamiMachineState.LEFT_RUNNING), "left-running", "Running without Origami"),
        )
        val current = mutableStateOf(machine)
        val expanded = mutableStateOf(false)
        val dark = mutableStateOf(false)
        val selected = LibraryNavigation()
        val callbacks = mutableListOf<String>()
        compose.setContent {
            val configuration = Configuration(LocalConfiguration.current).apply {
                uiMode = (uiMode and Configuration.UI_MODE_NIGHT_MASK.inv()) or
                    if (dark.value) Configuration.UI_MODE_NIGHT_YES else Configuration.UI_MODE_NIGHT_NO
            }
            CompositionLocalProvider(LocalDensity provides Density(0.5f, 1f), LocalConfiguration provides configuration) {
                MaterialTheme(colorScheme = if (dark.value) darkColorScheme() else lightColorScheme()) {
                    val width = if (expanded.value) 1280.dp else 412.dp
                    val height = if (expanded.value) 800.dp else 915.dp
                    Surface(Modifier.size(width, height)) {
                        MachineLibrary(listOf(current.value), expanded = expanded.value, navigation = selected,
                            onUpgradeMachine = { callbacks += "upgrade:$it" },
                            onReconnectMachine = { callbacks += "reconnect:$it" })
                    }
                }
            }
        }
        for ((summary, state, title) in states) {
            for (isExpanded in listOf(false, true)) {
                for (isDark in listOf(false, true)) {
                    compose.runOnIdle {
                        current.value = summary
                        expanded.value = isExpanded
                        dark.value = isDark
                        selected.select(summary.key)
                    }
                    compose.onNodeWithTag("machine-state-card").performScrollTo().assertIsDisplayed()
                    compose.onNodeWithText(title).performScrollTo().assertIsDisplayed()
                    val action = when (state) {
                        "upgrade" -> "Upgrade"
                        "cant-open" -> "Show details"
                        else -> "Reconnect"
                    }
                    compose.onNodeWithText(action).performScrollTo().assertIsDisplayed()
                    val theme = if (isDark) "dark" else "light"
                    val window = if (isExpanded) "expanded" else "compact"
                    val screenshot = requireNotNull(instrumentation.uiAutomation.takeScreenshot())
                    screenshot.writePng(File(directory, "machine-$state-$window-$theme.png"))
                }
            }
        }
        compose.runOnIdle { assertTrue(callbacks.isEmpty()) }
    }

    @Test fun capturesStartupFailureAndUnexpectedExit() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val context = instrumentation.targetContext
        val directory = File(context.getExternalFilesDir(null), "screen-captures").apply { mkdirs() }
        val error = OrigamiErrorInfo(
            OrigamiErrorKind.IO, "Origami couldn't read the firmware.", "firmware open failed", OrigamiErrorFix.CHOOSE_FIRMWARE,
        )
        val startup = view.copy(startError = error)
        val exit = view.copy(state = OrigamiMachineState.EXITED, shown = OrigamiShownState.EXITED,
            exitReason = OrigamiExitReason.CRASHED,
            exitDetail = "signal 9", reason = "The machine ended: signal 9.")
        val startupCard = requireNotNull(origamiMachineCard(OrigamiShownState.STOPPED, error, machine.name, OrigamiPlatform.ANDROID))
        val selection = mutableStateOf(startup to false)
        compose.setContent {
            val (current, dark) = selection.value
            val config = Configuration(LocalConfiguration.current).apply {
                uiMode = (uiMode and Configuration.UI_MODE_NIGHT_MASK.inv()) or
                    if (dark) Configuration.UI_MODE_NIGHT_YES else Configuration.UI_MODE_NIGHT_NO
            }
            CompositionLocalProvider(LocalConfiguration provides config) {
                OrigamiTheme {
                    Surface(Modifier.safeDrawingPadding()) {
                        key(current.state, dark) {
                            MachineLibrary(listOf(machine.copy(state = current.state)),
                                expanded = config.screenWidthDp >= 600,
                                navigation = navigation, machineView = current,
                                supportedFailureFixes = setOf(OrigamiActionKind.CHOOSE_FIRMWARE))
                        }
                    }
                }
            }
        }

        val window = if (context.resources.configuration.screenWidthDp >= 600) "expanded" else "compact"
        for ((state, current) in listOf("startup-failure" to startup, "unexpected-exit" to exit)) {
            for (dark in listOf(false, true)) {
                compose.runOnIdle { selection.value = current to dark }
                val expected = if (current === startup) {
                    listOf(startupCard.title, startupCard.body,
                        startupCard.actions.first { it.kind == OrigamiActionKind.TRY_AGAIN }.label)
                } else {
                    listOf(origamiStateLabel(OrigamiShownState.EXITED).word, current.reason,
                        origamiUiString(OrigamiUiString.START_AGAIN))
                }
                if (current === startup) {
                    compose.onNodeWithText(expected[1]).performScrollTo().assertIsDisplayed()
                }
                for (label in expected) {
                    compose.onNode(hasText(label) and hasAnyAncestor(hasTestTag("machine-details"))).assertIsDisplayed()
                }
                compose.waitForIdle()
                val screenshot = requireNotNull(instrumentation.uiAutomation.takeScreenshot())
                val theme = if (dark) "dark" else "light"
                screenshot.writePng(File(directory, "machine-$state-$window-$theme.png"))
            }
        }
    }
}
