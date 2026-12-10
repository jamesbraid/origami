package fans.irix.origami

import android.content.res.Configuration
import android.text.TextUtils
import android.view.View
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.width
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.text.TextLayoutResult
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasAnyDescendant
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.longClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.printToLog
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import java.io.File
import androidx.test.platform.app.InstrumentationRegistry
import uniffi.origami_ffi.OrigamiErrorFix
import uniffi.origami_ffi.OrigamiErrorInfo
import uniffi.origami_ffi.OrigamiErrorKind
import uniffi.origami_ffi.OrigamiAndroidMemoryAdmission
import uniffi.origami_ffi.OrigamiCommand
import uniffi.origami_ffi.OrigamiEnabledWhen
import uniffi.origami_ffi.OrigamiMachineState
import uniffi.origami_ffi.OrigamiMachineSummary
import uniffi.origami_ffi.OrigamiSummaryCard
import uniffi.origami_ffi.origamiUiString
import uniffi.origami_ffi.origamiHostNetworkModes
import uniffi.origami_ffi.OrigamiAlertText
import uniffi.origami_ffi.OrigamiAndroidError
import uniffi.origami_ffi.OrigamiLibraryLabel
import uniffi.origami_ffi.OrigamiSettingsLabel
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiAlertText
import uniffi.origami_ffi.origamiAndroidError
import uniffi.origami_ffi.origamiFreeLeft
import uniffi.origami_ffi.origamiLibraryLabel
import uniffi.origami_ffi.origamiNotEnoughMemory
import uniffi.origami_ffi.origamiSettingsLabel
import uniffi.origami_ffi.OrigamiNetworkMode

class LibraryDesignTest {
    @get:Rule val compose = createComposeRule()
    private val machine = OrigamiMachineSummary("key", "Indy", "indy", "Indy", null, null,
        listOf(OrigamiSummaryCard("Memory", "128 MiB")), false, true, 1u, 128u,
        OrigamiMachineState.NOT_RUNNING, null, false, null)

    @Test fun tabletShowsEmptyDetailAndRealSummaryInLightTheme() {
        compose.setContent { MaterialTheme(colorScheme = lightColorScheme()) {
            Row(Modifier.horizontalScroll(rememberScrollState())) {
                androidx.compose.foundation.layout.Box(Modifier.width(900.dp)) { MachineLibrary(listOf(machine), expanded = true) }
            }
        } }
        compose.onNodeWithTag("library-empty-detail").assertIsDisplayed()
        compose.onNodeWithText("Indy").performClick()
        compose.onNodeWithText("128 MiB").performScrollTo().assertIsDisplayed()
        compose.onNodeWithTag("machine-details").performScrollTo().assertIsDisplayed()
    }

    @Test fun tabletPlacesSummaryCardsInOneRow() {
        val withCards = machine.copy(cards = listOf(
            OrigamiSummaryCard("Memory", "128 MiB"),
            OrigamiSummaryCard("Model", "Indy"),
            OrigamiSummaryCard("System", "IRIX 5.3"),
        ))
        val navigation = LibraryNavigation().apply { select("key") }
        compose.setContent { MaterialTheme {
            Row(Modifier.horizontalScroll(rememberScrollState())) {
                androidx.compose.foundation.layout.Box(Modifier.width(1000.dp)) {
                    MachineLibrary(listOf(withCards), expanded = true, navigation = navigation)
                }
            }
        } }
        val memory = compose.onNodeWithText("128 MiB").fetchSemanticsNode().positionInRoot
        val system = compose.onNodeWithText("IRIX 5.3").fetchSemanticsNode().positionInRoot
        assertTrue("summary cards should share a row: memory=$memory system=$system", kotlin.math.abs(memory.y - system.y) < 1f)
    }

    @Test fun fullCoreSummarySurvivesCompactAndExpandedLayouts() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val directory = File(instrumentation.targetContext.getExternalFilesDir(null), "screen-captures")
            .apply { mkdirs() }
        val withCards = machine.copy(cards = listOf(
            OrigamiSummaryCard("Memory", "1 GB"),
            OrigamiSummaryCard("Nodes", "2"),
            OrigamiSummaryCard("Model", "Octane2"),
            OrigamiSummaryCard("System", "IRIX 6.5.30"),
        ))
        val darkState = mutableStateOf(false)
        val navigation = LibraryNavigation().apply { select(withCards.key) }
        var directionDetails = ""
        var localeRtl = false
        compose.setContent {
            val configuration = LocalConfiguration.current
            val expanded = configuration.screenWidthDp >= 600
            val direction = LocalLayoutDirection.current
            val view = LocalView.current
            SideEffect {
                val activityConfig = view.context.resources.configuration
                val locale = activityConfig.locales[0]
                localeRtl = TextUtils.getLayoutDirectionFromLocale(locale) == View.LAYOUT_DIRECTION_RTL
                directionDetails = "locale=$locale configDirection=${activityConfig.layoutDirection} " +
                    "composeDirection=$direction viewDirection=${view.layoutDirection} rootDirection=${view.rootView.layoutDirection}"
            }
            MaterialTheme(colorScheme = if (darkState.value) darkColorScheme() else lightColorScheme()) {
                androidx.compose.material3.Surface(Modifier.fillMaxSize().safeDrawingPadding()) {
                    MachineLibrary(listOf(withCards), expanded = expanded, navigation = navigation)
                }
            }
        }
        for (dark in listOf(false, true)) {
            compose.runOnIdle { darkState.value = dark }
            if (instrumentation.targetContext.resources.configuration.screenWidthDp >= 600) {
                val listBounds = compose.onNodeWithTag("machine-list").fetchSemanticsNode().boundsInRoot
                val detailBounds = compose.onNodeWithTag("machine-details").fetchSemanticsNode().boundsInRoot
                val details = "$directionDetails list=$listBounds detail=$detailBounds dark=$dark"
                File(directory, "summary-pane-direction-${if (dark) "dark" else "light"}.txt").writeText(details)
                assertTrue(details, if (localeRtl) listBounds.left >= detailBounds.right else listBounds.right <= detailBounds.left)
            }
            for (value in listOf("1 GB", "2", "Octane2", "IRIX 6.5.30")) {
                try {
                    val node = compose.onNodeWithText(value).performScrollTo().assertIsDisplayed()
                    val layouts = mutableListOf<TextLayoutResult>()
                    node.performSemanticsAction(SemanticsActions.GetTextLayoutResult) { it(layouts) }
                    assertEquals("summary value '$value' should have one text layout", 1, layouts.size)
                    val layout = layouts.single()
                    assertEquals("summary value '$value' should fit on one line", 1, layout.lineCount)
                    val lines = (0 until layout.lineCount).joinToString { line ->
                        "$line:left=${layout.getLineLeft(line)},right=${layout.getLineRight(line)}," +
                            "top=${layout.getLineTop(line)},bottom=${layout.getLineBottom(line)},ellipsized=${layout.isLineEllipsized(line)}"
                    }
                    val input = layout.layoutInput
                    val detail = "summary value '$value' should fit: size=${layout.size}, " +
                        "paragraph=${layout.multiParagraph.width}x${layout.multiParagraph.height}, " +
                        "overflowWidth=${layout.didOverflowWidth}, overflowHeight=${layout.didOverflowHeight}, " +
                        "visualOverflow=${layout.hasVisualOverflow}, " +
                        "lineCount=${layout.lineCount}, lines=[$lines], constraints=${input.constraints}, " +
                        "fontSize=${input.style.fontSize}, lineHeight=${input.style.lineHeight}, " +
                        "density=${input.density.density}, fontScale=${input.density.fontScale}"
                    assertTrue(detail, !layout.isLineEllipsized(0) &&
                        layout.getLineRight(0) - layout.getLineLeft(0) <= layout.size.width &&
                        layout.getLineBottom(0) - layout.getLineTop(0) <= layout.size.height)
                } catch (failure: AssertionError) {
                    val widthDp = InstrumentationRegistry.getInstrumentation().targetContext.resources.configuration.screenWidthDp
                    val layout = if (widthDp >= 600) "expanded" else "compact"
                    throw AssertionError("Core summary value '$value' was not visible in $layout, dark=$dark", failure)
                }
            }
            compose.waitForIdle()
            val screenshot = requireNotNull(instrumentation.uiAutomation.takeScreenshot())
            val widthDp = instrumentation.targetContext.resources.configuration.screenWidthDp
            val layout = if (widthDp >= 600) "expanded" else "compact"
            val theme = if (dark) "dark" else "light"
            screenshot.writePng(File(directory, "summary-cards-$layout-$theme.png"))
        }
    }

    @Test fun rowLongPressUsesTheSelectedMachineForSettings() {
        var settingsKey: String? = null
        compose.setContent { MaterialTheme {
            MachineLibrary(listOf(machine), expanded = false, onSettings = { settingsKey = it })
        } }
        compose.onNodeWithText("Indy").performTouchInput { longClick() }
        compose.onNodeWithText("Settings").performClick()
        compose.runOnIdle { assertEquals("key", settingsKey) }
    }

    @Test fun libraryImportAndMachineExportAreAvailableInBothLayoutsAndThemes() {
        var imports = 0
        val exports = mutableListOf<String>()
        val expandedState = mutableStateOf(false)
        val darkState = mutableStateOf(false)
        compose.setContent {
            MaterialTheme(colorScheme = if (darkState.value) darkColorScheme() else lightColorScheme()) {
                Row(Modifier.horizontalScroll(rememberScrollState())) {
                    androidx.compose.foundation.layout.Box(Modifier.width(if (expandedState.value) 1000.dp else 320.dp)) {
                        MachineLibrary(listOf(machine), expanded = expandedState.value,
                            onImportMachine = { imports++ }, onExportMachine = { exports += it })
                    }
                }
            }
        }
        var expectedActions = 0
        for (expanded in listOf(false, true)) {
            for (dark in listOf(false, true)) {
                compose.runOnIdle {
                    expandedState.value = expanded
                    darkState.value = dark
                }
                compose.onNodeWithContentDescription(origamiLibraryLabel(OrigamiLibraryLabel.MORE_OPTIONS)).performClick()
                compose.onNodeWithText(origamiLibraryLabel(OrigamiLibraryLabel.IMPORT_A_MACHINE)).performClick()
                compose.onNodeWithText("Indy").performTouchInput { longClick() }
                compose.onNodeWithText(origamiLibraryLabel(OrigamiLibraryLabel.EXPORT)).performClick()
                expectedActions += 1
                compose.runOnIdle {
                    assertEquals(expectedActions, imports)
                    assertEquals(List(expectedActions) { machine.key }, exports)
                }
            }
        }
    }

    @Test fun keyboardShortcutsMenuEntryOnlyAppearsWithARealCallback() {
        var opened = 0
        val shortcutsEnabled = mutableStateOf(true)
        compose.setContent {
            MaterialTheme(colorScheme = lightColorScheme()) {
                MachineLibrary(
                    listOf(machine), expanded = false,
                    onKeyboardShortcuts = if (shortcutsEnabled.value) ({ opened++ }) else null,
                )
            }
        }
        val more = compose.onNodeWithContentDescription(origamiLibraryLabel(OrigamiLibraryLabel.MORE_OPTIONS))
        more.performClick()
        val shortcuts = origamiUiString(uniffi.origami_ffi.OrigamiUiString.KEYBOARD_SHORTCUTS)
        compose.onNodeWithText(shortcuts).assertIsDisplayed().performClick()
        compose.runOnIdle { assertEquals(1, opened) }
        compose.runOnIdle { shortcutsEnabled.value = false }
        compose.onNodeWithContentDescription(origamiLibraryLabel(OrigamiLibraryLabel.MORE_OPTIONS)).performClick()
        compose.onNodeWithText(shortcuts).assertDoesNotExist()
    }

    @Test fun coreEnabledRemoveRoutesFromRowAndPageMenusInBothLayoutsAndThemes() {
        val darkState = mutableStateOf(false)
        val deleteKeys = mutableStateOf(setOf(machine.key))
        val navigation = LibraryNavigation()
        val requests = mutableListOf<String>()
        compose.setContent {
            val expanded = LocalConfiguration.current.screenWidthDp >= 600
            MaterialTheme(colorScheme = if (darkState.value) darkColorScheme() else lightColorScheme()) {
                androidx.compose.material3.Surface(Modifier.fillMaxSize()) {
                    MachineLibrary(listOf(machine), expanded = expanded, navigation = navigation,
                            deleteEnabledKeys = deleteKeys.value, onDeleteMachine = { requests += it })
                }
            }
        }
        for (dark in listOf(false, true)) {
            compose.runOnIdle {
                navigation.showLibrary()
                darkState.value = dark
                deleteKeys.value = setOf(machine.key)
                requests.clear()
            }
            compose.onNodeWithText("Indy").performTouchInput { longClick() }
            compose.onNodeWithText(origamiUiString(OrigamiUiString.DELETE)).performClick()
            compose.runOnIdle { assertEquals(listOf(machine.key), requests) }

            compose.runOnIdle {
                requests.clear()
                navigation.select(machine.key)
            }
            val machineMore = hasContentDescription(origamiUiString(uniffi.origami_ffi.OrigamiUiString.MORE)) and
                hasAnyAncestor(hasTestTag("machine-details"))
            compose.onNode(machineMore).performScrollTo().performClick()
            try {
                compose.onNodeWithText(origamiUiString(OrigamiUiString.DELETE)).performClick()
            } catch (failure: AssertionError) {
                val config = InstrumentationRegistry.getInstrumentation().targetContext.resources.configuration
                val deleteNodes = compose.onAllNodesWithText(
                    origamiUiString(OrigamiUiString.DELETE), useUnmergedTree = true,
                ).fetchSemanticsNodes().size
                android.util.Log.e(
                    "MachineDeleteTest",
                    "Page More menu has no Delete; viewport=${config.screenWidthDp}x${config.screenHeightDp}dp dark=$dark deleteNodes=$deleteNodes",
                )
                compose.onNodeWithTag("machine-details").printToLog("MachineDeletePageTree")
                throw AssertionError(
                    "Core-enabled Delete was missing from the page More menu at ${config.screenWidthDp}x${config.screenHeightDp}dp",
                    failure,
                )
            }
            compose.runOnIdle { assertEquals(listOf(machine.key), requests) }

            compose.runOnIdle { deleteKeys.value = emptySet() }
            compose.onNode(machineMore).performScrollTo().performClick()
            compose.onNodeWithText(origamiUiString(OrigamiUiString.DELETE)).assertDoesNotExist()
        }
    }

    @Test fun storageWarningUsesCoreCopyAndManageActionInBothLayoutsAndThemes() {
        var managesStorage = 0
        val expandedState = mutableStateOf(false)
        val darkState = mutableStateOf(false)
        val navigation = LibraryNavigation()
        compose.setContent {
            MaterialTheme(colorScheme = if (darkState.value) darkColorScheme() else lightColorScheme()) {
                Row(Modifier.horizontalScroll(rememberScrollState())) {
                    androidx.compose.foundation.layout.Box(Modifier.width(if (expandedState.value) 1000.dp else 320.dp)) {
                        MachineLibrary(listOf(machine), expanded = expandedState.value, navigation = navigation,
                            storageWarningFreeBytes = 1_500_000_000UL,
                            onManageStorage = { managesStorage++ })
                    }
                }
            }
        }
        for (expanded in listOf(false, true)) {
            for (dark in listOf(false, true)) {
                compose.runOnIdle {
                    navigation.showLibrary()
                    expandedState.value = expanded
                    darkState.value = dark
                }
                compose.onNodeWithText(origamiAlertText(OrigamiAlertText.STORAGE_ALMOST_FULL)).assertIsDisplayed()
                compose.onNodeWithText(origamiFreeLeft(uniffi.origami_ffi.origamiSizeLabel(1_500_000_000UL))).assertIsDisplayed()
                compose.onNodeWithText(origamiSettingsLabel(OrigamiSettingsLabel.MANAGE_STORAGE)).performClick()
                compose.runOnIdle {
                    assertEquals((if (expanded) 2 else 0) + (if (dark) 1 else 0) + 1, managesStorage)
                }
            }
        }
    }

    @Test fun coreMachineMemoryAdmissionDisablesOnlyBlockedStartAcrossLayoutsAndThemes() {
        val blocked = machine
        val available = machine.copy(key = "octane", name = "Octane2", product = "octane", productLabel = "Octane2")
        val reason = origamiNotEnoughMemory(blocked.name)
        val expandedState = mutableStateOf(false)
        val darkState = mutableStateOf(false)
        val selected = LibraryNavigation().apply { select(blocked.key) }
        val allAdmissions = mapOf(
            blocked.key to OrigamiAndroidMemoryAdmission(128u, false, 512uL, 428uL, reason),
            available.key to OrigamiAndroidMemoryAdmission(64u, true, 512uL, 364uL, null),
        )
        val admissions = mutableStateOf(allAdmissions)
        val started = mutableListOf<String>()
        compose.setContent {
            MaterialTheme(colorScheme = if (darkState.value) darkColorScheme() else lightColorScheme()) {
                Row(Modifier.horizontalScroll(rememberScrollState())) {
                    androidx.compose.foundation.layout.Box(Modifier.width(if (expandedState.value) 1000.dp else 320.dp)) {
                        MachineLibrary(
                            listOf(blocked, available),
                            expanded = expandedState.value,
                            navigation = selected,
                            network = NetworkSetting(selected.selectedKey ?: "", OrigamiNetworkMode.NONE, false, null),
                            machineMemoryAdmissions = admissions.value,
                            onStart = { started += it },
                        )
                    }
                }
            }
        }
        for (expanded in listOf(false, true)) {
            for (dark in listOf(false, true)) {
                compose.runOnIdle {
                    expandedState.value = expanded
                    darkState.value = dark
                    selected.select(blocked.key)
                    admissions.value = allAdmissions
                    started.clear()
                }
                compose.onNodeWithText(reason).performScrollTo().assertIsDisplayed()
                compose.onNodeWithText(origamiUiString(uniffi.origami_ffi.OrigamiUiString.START))
                    .performScrollTo().assertIsNotEnabled()
                compose.runOnIdle { assertTrue(started.isEmpty()) }

                compose.runOnIdle { selected.select(available.key) }
                compose.onNodeWithText(origamiUiString(uniffi.origami_ffi.OrigamiUiString.START))
                    .performScrollTo().assertIsEnabled().performClick()
                compose.runOnIdle { assertEquals(listOf(available.key), started) }

                compose.runOnIdle {
                    admissions.value = admissions.value - available.key
                    selected.select(available.key)
                }
                compose.onNodeWithText(origamiAndroidError(OrigamiAndroidError.ORIGAMI_COULDNT_CHECK_THE_MEMORY_AVAILABLE))
                    .performScrollTo().assertIsDisplayed()
                compose.onNodeWithText(origamiUiString(uniffi.origami_ffi.OrigamiUiString.START))
                    .performScrollTo().assertIsNotEnabled()
            }
        }
    }

    @Test fun expandedRowStartUsesCoreCommandAndPerMachineMemoryAdmission() {
        val blocked = machine
        val available = machine.copy(key = "other", name = "Other Indy")
        val queuedOne = machine.copy(key = "queued-one", name = "Queued One")
        val queuedTwo = machine.copy(key = "queued-two", name = "Queued Two")
        val reason = origamiNotEnoughMemory(blocked.name)
        val admissions = mapOf(
            blocked.key to OrigamiAndroidMemoryAdmission(128u, false, 512uL, 428uL, reason),
            available.key to OrigamiAndroidMemoryAdmission(64u, true, 512uL, 364uL, null),
            queuedOne.key to OrigamiAndroidMemoryAdmission(64u, true, 512uL, 364uL, null),
            queuedTwo.key to OrigamiAndroidMemoryAdmission(64u, true, 512uL, 364uL, null),
        )
        val startCommand = OrigamiCommand(
            "machine.start",
            origamiUiString(uniffi.origami_ffi.OrigamiUiString.START),
            "Start the machine",
            OrigamiEnabledWhen.MACHINE_STOPPED,
            emptyList(),
        )
        val dark = mutableStateOf(false)
        val privateKeys = mutableStateOf(emptySet<String>())
        val knownNetworkKeys = mutableStateOf(setOf(blocked.key, available.key, queuedOne.key, queuedTwo.key))
        val pendingStarts = setOf(queuedOne.key, queuedTwo.key)
        val navigation = LibraryNavigation().apply { select(blocked.key) }
        val started = mutableListOf<String>()
        compose.setContent {
            MaterialTheme(colorScheme = if (dark.value) darkColorScheme() else lightColorScheme()) {
                MachineLibrary(
                    listOf(blocked, available, queuedOne, queuedTwo),
                    expanded = true,
                    startCommand = startCommand,
                    machineMemoryAdmissions = admissions,
                    networkModes = origamiHostNetworkModes(),
                    privateNetworkKeys = privateKeys.value,
                    knownNetworkKeys = knownNetworkKeys.value,
                    pendingStartKeys = pendingStarts,
                    navigation = navigation,
                    onStart = { started += it },
                )
            }
        }
        for (isDark in listOf(false, true)) {
            compose.runOnIdle {
                dark.value = isDark
                privateKeys.value = emptySet()
                knownNetworkKeys.value = setOf(blocked.key, available.key, queuedOne.key, queuedTwo.key)
            }
            compose.onNode(hasText(reason) and hasAnyAncestor(hasTestTag("machine-list"))).assertIsDisplayed()
            compose.onNodeWithTag("row-start-${blocked.key}").assertIsNotEnabled()
            compose.onNodeWithTag("row-start-${queuedOne.key}").assertIsNotEnabled()
            compose.onNodeWithTag("row-start-${queuedTwo.key}").assertIsNotEnabled()
            compose.onNodeWithTag("row-start-${available.key}").assertIsEnabled().performClick()
            compose.runOnIdle {
                assertEquals(listOf(available.key), started)
                started.clear()
                navigation.select(queuedOne.key)
            }
            compose.onNodeWithTag("machine-start-${queuedOne.key}").performScrollTo().assertIsNotEnabled()
            compose.runOnIdle { navigation.select(available.key) }
            compose.onNodeWithTag("machine-start-${available.key}").performScrollTo().assertIsEnabled()

            compose.runOnIdle { privateKeys.value = setOf(available.key) }
            val privateChoice = origamiHostNetworkModes().first {
                it.mode == uniffi.origami_ffi.OrigamiNetworkMode.PRIVATE
            }
            compose.onNode(hasText(privateChoice.detail) and
                hasAnyDescendant(hasTestTag("row-start-${available.key}"))).assertIsDisplayed()
            compose.onNodeWithTag("row-start-${available.key}").assertIsNotEnabled()

            compose.runOnIdle {
                privateKeys.value = emptySet()
                knownNetworkKeys.value = setOf(blocked.key)
            }
            compose.onNode(hasText(origamiAndroidError(OrigamiAndroidError.COULD_NOT_LOAD_NETWORK_SETTINGS)) and
                hasAnyDescendant(hasTestTag("row-start-${available.key}"))).assertIsDisplayed()
            compose.onNodeWithTag("row-start-${available.key}").assertIsNotEnabled()
        }
    }

    @Test fun libraryErrorPersistsUntilRetrySucceedsAndShowsCoreDetailsInBothThemesAndWidths() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val directory = File(instrumentation.targetContext.getExternalFilesDir(null), "screen-captures")
            .apply { mkdirs() }
        val coreError = OrigamiErrorInfo(
            OrigamiErrorKind.IO, "The machine library could not be read.", "library index open failed",
            OrigamiErrorFix.NONE,
        )
        val error = mutableStateOf<OrigamiErrorInfo?>(coreError)
        val platformFailure = mutableStateOf<String?>(null)
        val expanded = mutableStateOf(false)
        val dark = mutableStateOf(false)
        val loading = mutableStateOf(false)
        var retries = 0
        compose.setContent {
            val configuration = Configuration(LocalConfiguration.current).apply {
                uiMode = (uiMode and Configuration.UI_MODE_NIGHT_MASK.inv()) or
                    if (dark.value) Configuration.UI_MODE_NIGHT_YES else Configuration.UI_MODE_NIGHT_NO
            }
            CompositionLocalProvider(LocalDensity provides Density(0.5f, 1f), LocalConfiguration provides configuration) {
                MaterialTheme(colorScheme = if (dark.value) darkColorScheme() else lightColorScheme()) {
                    val width = if (expanded.value) 1280.dp else 412.dp
                    val height = if (expanded.value) 800.dp else 915.dp
                    androidx.compose.material3.Surface(Modifier.size(width, height)) {
                        MachineLibrary(listOf(machine), expanded = expanded.value, loading = loading.value,
                            libraryError = error.value, libraryFailureMessage = platformFailure.value,
                            onLibraryRetry = { retries++; loading.value = true })
                    }
                }
            }
        }
        var expectedRetries = 0
        for (isExpanded in listOf(false, true)) {
            for (isDark in listOf(false, true)) {
                compose.runOnIdle {
                    expanded.value = isExpanded
                    dark.value = isDark
                }
                compose.onNodeWithTag("library-error").assertIsDisplayed()
                compose.onNodeWithTag("machine-list").assertDoesNotExist()
                compose.onNodeWithText(origamiAndroidError(OrigamiAndroidError.COULD_NOT_LOAD_THE_MACHINE_LIBRARY)).assertIsDisplayed()
                compose.onNodeWithText(coreError.message).assertIsDisplayed()
                compose.onNodeWithText(origamiUiString(uniffi.origami_ffi.OrigamiUiString.SHOW_DETAILS))
                    .performClick()
                compose.onNodeWithText(coreError.detail!!).assertIsDisplayed()
                val screenshot = requireNotNull(instrumentation.uiAutomation.takeScreenshot())
                val theme = if (isDark) "dark" else "light"
                val layout = if (isExpanded) "expanded" else "compact"
                screenshot.writePng(File(directory, "library-error-$layout-$theme.png"))
                compose.onNodeWithText(origamiUiString(uniffi.origami_ffi.OrigamiUiString.COPY)).performClick()
                compose.onNodeWithText(origamiUiString(uniffi.origami_ffi.OrigamiUiString.DONE)).performClick()
                compose.onNodeWithText(origamiUiString(OrigamiUiString.CHECK_AGAIN)).performClick()
                expectedRetries++
                compose.runOnIdle { assertEquals(expectedRetries, retries) }
                compose.onNodeWithText(origamiUiString(OrigamiUiString.CHECK_AGAIN)).assertIsNotEnabled()
                compose.onNodeWithTag("library-error").assertIsDisplayed()
                compose.runOnIdle { loading.value = false }
            }
        }
        compose.runOnIdle {
            error.value = null
            platformFailure.value = "Android could not reconnect to the core."
        }
        compose.onNodeWithText("Android could not reconnect to the core.").assertIsDisplayed()
        compose.onNodeWithText(origamiUiString(uniffi.origami_ffi.OrigamiUiString.SHOW_DETAILS)).assertDoesNotExist()
        compose.onNodeWithText(origamiUiString(OrigamiUiString.CHECK_AGAIN)).performClick()
        expectedRetries++
        compose.runOnIdle { assertEquals(expectedRetries, retries) }
        compose.onNodeWithText(origamiUiString(OrigamiUiString.CHECK_AGAIN)).assertIsNotEnabled()
        compose.runOnIdle {
            platformFailure.value = null
            loading.value = false
        }
        compose.onNodeWithTag("library-error").assertDoesNotExist()
        compose.onNodeWithTag("machine-list").assertIsDisplayed()
    }

    @Test fun hidingTabletListKeepsTheDetailMounted() {
        val hidden = mutableStateOf(false)
        var mounted = 0
        var disposed = 0
        compose.setContent { MaterialTheme {
            MachineLibrary(listOf(machine), expanded = true, hideList = hidden.value, detailContent = {
                DisposableEffect(Unit) {
                    mounted++
                    onDispose { disposed++ }
                }
            })
        } }
        compose.runOnIdle {
            assertEquals(1, mounted)
            hidden.value = true
        }
        compose.runOnIdle {
            assertEquals(1, mounted)
            assertEquals(0, disposed)
            hidden.value = false
        }
        compose.runOnIdle {
            assertEquals(1, mounted)
            assertEquals(0, disposed)
        }
    }

    @Test fun emptyLibraryOffersCreationInDarkTheme() {
        compose.setContent { MaterialTheme(colorScheme = darkColorScheme()) {
            MachineLibrary(emptyList(), expanded = false)
        } }
        compose.onNodeWithTag("library-empty").assertIsDisplayed()
        compose.onNodeWithText("New machine").assertIsDisplayed()
    }
}
