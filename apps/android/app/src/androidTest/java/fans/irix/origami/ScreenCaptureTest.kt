package fans.irix.origami

import android.net.Uri
import android.content.res.Configuration
import android.view.KeyEvent
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.background
import androidx.compose.ui.graphics.Color
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.key
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.click
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.dp
import androidx.core.graphics.ColorUtils
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import uniffi.origami_ffi.origamiMachineIdCaption
import uniffi.origami_ffi.OrigamiMachineState
import uniffi.origami_ffi.OrigamiMachineSummary
import uniffi.origami_ffi.OrigamiOffering
import uniffi.origami_ffi.OrigamiIdentityField
import uniffi.origami_ffi.OrigamiIdentityPreview
import uniffi.origami_ffi.OrigamiAndroidMemoryAdmission
import uniffi.origami_ffi.OrigamiAndroidOffering
import uniffi.origami_ffi.OrigamiSummaryCard
import uniffi.origami_ffi.OrigamiMachineSettings
import uniffi.origami_ffi.OrigamiNetworkSetting
import uniffi.origami_ffi.OrigamiMachine
import uniffi.origami_ffi.NoHandle
import uniffi.origami_ffi.OrigamiActionKind
import uniffi.origami_ffi.OrigamiAlertKind
import uniffi.origami_ffi.OrigamiButtonRole
import uniffi.origami_ffi.OrigamiPlatform
import uniffi.origami_ffi.OrigamiShownState
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiAlert
import uniffi.origami_ffi.origamiMachineCard
import uniffi.origami_ffi.origamiUiString
import uniffi.origami_ffi.OrigamiLibraryLabel
import uniffi.origami_ffi.OrigamiTransferLabel
import uniffi.origami_ffi.origamiDeviceIsHot
import uniffi.origami_ffi.origamiLibraryLabel
import uniffi.origami_ffi.origamiPausedToCool
import uniffi.origami_ffi.origamiTransferLabel
import uniffi.origami_ffi.OrigamiNetworkMode

class ScreenCaptureTest {
    @get:Rule val compose = createComposeRule()

    private val machine = OrigamiMachineSummary("test", "Test Indy", "indy", "Indy", null, null,
        listOf(OrigamiSummaryCard("Memory", "128 MiB")), true, true, 1u, 128u,
        OrigamiMachineState.NOT_RUNNING, null, false, null)
    private val offering = OrigamiOffering("indy.1", "Indy", "iris", "indy", "indy", "Indy",
        true, true, 1u, 1u, 128u, listOf(128u))
    private val settings = OrigamiMachineSettings(1u, "r4400", "R4400", 1u, listOf(1u), 128u,
        listOf(128u), emptyList(), emptyList(), 1u, 6u,
        OrigamiNetworkSetting(OrigamiNetworkMode.NONE, null, null, null, "", null, "", "", emptyList()),
        emptyList(), emptyList(), "a", emptyList(), hostGpu = false)
    private val fakeGuestInput = GuestInput(OrigamiMachine(NoHandle))
    private var state by mutableStateOf("loading")
    private var dark by mutableStateOf(false)
    private var expanded by mutableStateOf(false)

    @Test fun capturesLibraryAndSetupStates() {
        var toolbarTextColor = android.graphics.Color.BLACK
        var guestAction: OrigamiActionKind? = null
        val noPicture = checkNotNull(origamiMachineCard(OrigamiShownState.NO_PICTURE, null, machine.name, OrigamiPlatform.ANDROID))
        compose.setContent {
            val width = if (expanded) 1280.dp else 412.dp
            val height = if (expanded) 800.dp else 915.dp
            val configuration = Configuration(LocalConfiguration.current).apply {
                uiMode = (uiMode and Configuration.UI_MODE_NIGHT_MASK.inv()) or
                    if (dark) Configuration.UI_MODE_NIGHT_YES else Configuration.UI_MODE_NIGHT_NO
            }
            CompositionLocalProvider(LocalDensity provides Density(0.5f, 1f), LocalConfiguration provides configuration) {
                OrigamiTheme {
                    val primary = MaterialTheme.colorScheme.primary.toArgb()
                    SideEffect { toolbarTextColor = primary }
                    Surface(Modifier.size(width, height).testTag("capture")) {
                      key(state, expanded) {
                        when (state) {
                            "loading" -> MachineLibrary(emptyList(), expanded, loading = true)
                            "empty" -> MachineLibrary(emptyList(), expanded)
                            "list" -> MachineLibrary(listOf(machine), expanded)
                            "stopped", "running", "paused", "interrupted", "interrupted-details", "stop-failed" -> {
                                val selected = LibraryNavigation().apply { select(machine.key) }
                                val shown = when (state) {
                                    "running", "stop-failed" -> machine.copy(state = OrigamiMachineState.RUNNING)
                                    "paused" -> machine.copy(state = OrigamiMachineState.PAUSED)
                                    else -> machine
                                }
                                MachineLibrary(listOf(shown), expanded, navigation = selected,
                                    interruption = if (state == "interrupted" || state == "interrupted-details")
                                        InterruptionWarning.Notice("The previous session was interrupted.", null)
                                    else null,
                                    stopFailure = if (state == "stop-failed") StopFailure("The machine did not stop in time.") else null)
                            }
                            "guest", "guest-direct", "guest-fullscreen", "guest-no-picture", "guest-paused", "guest-saving" -> GuestScreen(
                                input = fakeGuestInput, pointerMode = if (state == "guest-direct") AndroidTouchMode.DIRECT else AndroidTouchMode.TRACKPAD,
                                onPointerModeChange = {},
                                guestWidth = if (state == "guest-no-picture") 0 else 640,
                                guestHeight = if (state == "guest-no-picture") 0 else 480,
                                fullScreen = state == "guest-fullscreen", onFullScreenChange = {}, onBack = {},
                                onConsole = { guestAction = OrigamiActionKind.OPEN_CONSOLE },
                                onPower = { guestAction = OrigamiActionKind.POWER_OFF },
                                onKeyboard = {}, waitingForPicture = state == "guest-no-picture",
                                onResume = if (state == "guest-paused") ({}) else null,
                                saving = state == "guest-saving",
                                surface = { modifier ->
                                    Box(modifier.background(Color(0xff557799)))
                                })
                            "settings", "settings-locked", "settings-memory-limited" -> AndroidMachineSettings(
                                name = "Test Indy", model = "Indy", settings = settings,
                                locked = state == "settings-locked", busy = false, expanded = expanded,
                                networkModes = emptyList(), bootConsole = null,
                                onChange = {}, onNetwork = {}, onPowerOff = {}, onBack = {},
                                memoryAdmissions = if (state == "settings-memory-limited") listOf(
                                    OrigamiAndroidMemoryAdmission(
                                        128u, false, 128uL * 1024uL * 1024uL,
                                        428uL * 1024uL * 1024uL, "Needs more memory than this device has",
                                    ),
                                ) else emptyList(),
                                initialPane = if (state == "settings-memory-limited") 1 else null,
                            )
                            "preferences", "notifications-off" -> AndroidPreferences(
                                preferences = AndroidPreferencesState(), expanded = expanded,
                                onChange = {}, onBack = {}, notificationsEnabled = state != "notifications-off",
                                onNotifications = {})
                            "preferences-input" -> AndroidPreferences(
                                preferences = AndroidPreferencesState(touchMode = AndroidTouchMode.DIRECT), expanded = expanded,
                                onChange = {}, onBack = {}, initialPane = 1)
                            "preferences-storage" -> AndroidPreferences(
                                preferences = AndroidPreferencesState(), expanded = expanded,
                                onChange = {}, onBack = {}, initialPane = 2,
                                storageUsage = AndroidStorageUsage(100uL, 200uL, 300uL),
                                onCheckNow = {})
                            "cd-empty", "cd-inserted", "cd-busy" -> RemovableMedia(
                                cdName = if (state == "cd-inserted") "install.iso" else null,
                                stopped = true, busy = state == "cd-busy", targetAvailable = true,
                                slotPending = false, onChoose = {}, onDetach = {}, onDiscard = {})
                            else -> MediaSetup(
                                if (state == "setup-loading" || state == "setup-catalogue-error") emptyList() else listOf(offering),
                                if (state == "setup-loading" || state == "setup-catalogue-error") null else offering,
                                "Test Indy",
                                if (state == "setup-ready") Uri.parse("content://example/rom.bin") else null,
                                if (state == "setup-ready") Uri.parse("content://example/disk.chd") else null,
                                state == "setup-busy", if (state == "setup-error") "Not enough space." else null,
                                {}, {}, {}, {}, {}, {}, if (state == "setup-busy") 0.5f else null,
                                loading = state == "setup-loading",
                                catalogueError = if (state == "setup-catalogue-error") "Could not load machines." else null,
                                onRetry = {},
                                identityDraft = when (state) {
                                    "setup-identity-invalid" -> AndroidIdentityDraft(AndroidIdentityMode.MANUAL, "7")
                                    "setup-identity-custom" -> AndroidIdentityDraft(
                                        AndroidIdentityMode.MANUAL, "42", AndroidAddressMode.CUSTOM, "08:00:69:00:00:2A",
                                    )
                                    else -> AndroidIdentityDraft()
                                },
                                identityPreview = when (state) {
                                    "setup-identity-invalid" -> OrigamiIdentityPreview(
                                        7u, "08:00:69:00:00:07", true,
                                        "machine ID 7 is already the machine ID of the machine in machines/indy. Machines need different machine IDs; choose another",
                                        OrigamiIdentityField.ID,
                                    )
                                    "setup-identity-custom" -> OrigamiIdentityPreview(
                                        42u, "08:00:69:00:00:2A", false, null, null,
                                    )
                                    else -> OrigamiIdentityPreview(7u, "08:00:69:00:00:07", true, null, null)
                                }.takeIf { state.startsWith("setup-identity") },
                                identityCaption = if (state.startsWith("setup-identity")) origamiMachineIdCaption(8u) else null,
                                onPreviewIdentity = if (state.startsWith("setup-identity")) ({}) else null,
                                offeringAdmissions = if (state.startsWith("setup-identity")) listOf(
                                    OrigamiAndroidOffering(
                                        offering,
                                        listOf(OrigamiAndroidMemoryAdmission(128u, true, 1024uL * 1024uL * 1024uL,
                                            428uL * 1024uL * 1024uL, null)),
                                    ),
                                ) else null,
                                memoryPerNodeMib = if (state.startsWith("setup-identity")) offering.memoryDefaultMib else null,
                            )
                        }
                      }
                    }
                }
            }
        }
        val cases = listOf("loading", "empty", "list", "stopped", "running", "paused", "interrupted", "interrupted-details",
            "setup-empty", "setup-ready", "setup-error", "setup-busy", "setup-loading", "setup-catalogue-error",
            "setup-identity", "setup-identity-invalid", "setup-identity-custom", "stop-failed", "settings", "settings-locked", "settings-memory-limited",
            "preferences", "preferences-input", "preferences-storage", "notifications-off", "cd-empty", "cd-inserted", "cd-busy", "guest", "guest-direct", "guest-fullscreen", "guest-no-picture", "guest-paused", "guest-saving")
        val arguments = InstrumentationRegistry.getArguments()
        val startCase = arguments.getString("startCase")
        val startIndex = startCase?.let { cases.indexOf(it).also { index -> require(index >= 0) } } ?: 0
        val startVariant = arguments.getString("startVariant")?.toInt() ?: 0
        require(startVariant in 0..3)
        var advancedCase: String? = null
        for (wide in listOf(false, true)) for (night in listOf(false, true)) for ((index, case) in cases.withIndex()) {
            val variant = (if (wide) 2 else 0) + (if (night) 1 else 0)
            if (variant < startVariant || (variant == startVariant && index < startIndex)) continue
            compose.runOnIdle { expanded = wide; dark = night; state = case }
            if (case.startsWith("setup-identity")) {
                if (advancedCase != case) compose.onNodeWithTag("setup-advanced").performScrollTo().performClick()
                advancedCase = case
            } else {
                advancedCase = null
            }
            when (case) {
                "loading" -> compose.onNodeWithText(origamiLibraryLabel(OrigamiLibraryLabel.LOADING_MACHINES)).assertIsDisplayed()
                "empty" -> compose.onNodeWithTag("library-empty").assertIsDisplayed()
                "list" -> compose.onNodeWithTag("machine-list").assertIsDisplayed()
                "stopped" -> compose.onNodeWithText("Start").assertIsDisplayed()
                "running" -> compose.onNodeWithText("Pause").assertIsDisplayed()
                "paused" -> compose.onNodeWithText("Resume").assertIsDisplayed()
                "interrupted" -> {
                    compose.onNodeWithTag("machine-interruption-card").performScrollTo().assertIsDisplayed()
                    compose.onNodeWithText("The previous session was interrupted.").assertDoesNotExist()
                    compose.onNodeWithText(origamiUiString(OrigamiUiString.SHOW_DETAILS)).performScrollTo().assertIsDisplayed()
                }
                "interrupted-details" -> {
                    compose.onNodeWithText(origamiUiString(OrigamiUiString.SHOW_DETAILS)).performScrollTo().performClick()
                    compose.onNodeWithText("The previous session was interrupted.").performScrollTo().assertIsDisplayed()
                }
                "stop-failed" -> {
                    val alert = origamiAlert(OrigamiAlertKind.PowerOffFailed(listOf(machine.name)), OrigamiPlatform.ANDROID)
                    compose.onNodeWithText(alert.title).assertIsDisplayed()
                    compose.onNodeWithText(origamiUiString(OrigamiUiString.FORCE_QUIT_INSTEAD)).assertIsDisplayed()
                }
                "setup-empty", "setup-error" -> compose.onNodeWithTag("setup-create").assertIsNotEnabled()
                "setup-identity" -> compose.onAllNodesWithText(settingText(OrigamiUiString.MACHINE_ID))[0].performScrollTo().assertIsDisplayed()
                "setup-identity-invalid" -> {
                    compose.onNodeWithText("machine ID 7 is already the machine ID of the machine in machines/indy. Machines need different machine IDs; choose another").performScrollTo().assertIsDisplayed()
                    compose.onNodeWithTag("setup-create").assertIsNotEnabled()
                }
                "setup-identity-custom" -> compose.onNodeWithTag("setup-ethernet-address").performScrollTo().assertIsDisplayed()
                "setup-ready" -> compose.onNodeWithTag("setup-create").assertIsEnabled()
                "setup-busy" -> compose.onNodeWithTag("setup-progress").assertDoesNotExist()
                "setup-loading" -> {
                    compose.onNodeWithText(origamiLibraryLabel(OrigamiLibraryLabel.LOADING_MACHINES)).assertIsDisplayed()
                    compose.onNodeWithTag("setup-create").assertIsNotEnabled()
                }
                "setup-catalogue-error" -> {
                    compose.onNodeWithText("Could not load machines.").assertIsDisplayed()
                    compose.onNodeWithText(origamiUiString(OrigamiUiString.CHECK_AGAIN)).assertIsDisplayed()
                    compose.onNodeWithTag("setup-create").assertIsNotEnabled()
                }
                "settings", "settings-locked" -> assertTrue(compose.onAllNodesWithText("Test Indy").fetchSemanticsNodes().isNotEmpty())
                "settings-memory-limited" -> compose.onNodeWithText("Needs more memory than this device has").assertIsDisplayed()
                "preferences", "notifications-off" -> compose.onNodeWithText("Preferences").assertIsDisplayed()
                "cd-empty", "cd-inserted", "cd-busy" -> compose.onNodeWithText(origamiTransferLabel(OrigamiTransferLabel.CD)).assertIsDisplayed()
                "guest-saving" -> {
                    val card = checkNotNull(origamiMachineCard(
                        OrigamiShownState.SAVING, null, machine.name, OrigamiPlatform.ANDROID,
                    ))
                    compose.onNodeWithText(card.title).assertIsDisplayed()
                    compose.onNodeWithText(card.body).assertIsDisplayed()
                }
                "guest-paused" -> {
                    compose.onNodeWithText(origamiUiString(OrigamiUiString.RESUME)).assertIsDisplayed()
                    compose.onNodeWithTag("guest-surface", useUnmergedTree = true).assertIsDisplayed()
                }
                "guest-no-picture" -> {
                    compose.onNodeWithText(noPicture.title).assertIsDisplayed()
                    compose.onNodeWithText(noPicture.body).assertIsDisplayed()
                    for (action in noPicture.actions) {
                        compose.onNode(hasText(action.label) and hasAnyAncestor(hasTestTag("no-picture-card")))
                            .assertIsDisplayed().performClick()
                        compose.runOnIdle { assertTrue(guestAction == action.kind) }
                    }
                    compose.onNodeWithTag("guest-surface", useUnmergedTree = true).assertIsDisplayed()
                }
                "guest", "guest-direct", "guest-fullscreen" -> {
                    compose.onNodeWithTag("no-picture-card").assertDoesNotExist()
                    compose.onNodeWithTag("guest-surface", useUnmergedTree = true).assertIsDisplayed()
                    if (case == "guest-direct") compose.onNodeWithTag("screen_left").assertDoesNotExist()
                    else compose.onNodeWithTag("screen_left").assertIsDisplayed()
                }
            }
            val image = compose.onNodeWithTag("capture").captureToImage().asAndroidBitmap()
            if (case == "guest") {
                val captureBounds = compose.onNodeWithTag("capture").fetchSemanticsNode().boundsInRoot
                val toolbarBounds = compose.onNodeWithTag("guest-toolbar-more", useUnmergedTree = true).fetchSemanticsNode().boundsInRoot
                val toolbarY = (toolbarBounds.center.y - captureBounds.top).toInt().coerceIn(0, image.height - 1)
                val background = image.getPixel(0, toolbarY)
                val contrast = ColorUtils.calculateContrast(toolbarTextColor, background)
                assertTrue("Guest toolbar contrast is $contrast", contrast >= 4.5)
            }
            val context = InstrumentationRegistry.getInstrumentation().targetContext
            val directory = File(context.getExternalFilesDir(null), "screen-captures").apply { mkdirs() }
            val file = File(directory, "${case}-${if (wide) "expanded" else "compact"}-${if (night) "dark" else "light"}.png")
            image.writePng(file)
        }
    }
    @Test fun guestFullscreenShortcutsConsumeTheirOwnKeySequence() {
        val shortcuts = GuestFullscreenKeys()
        var toggles = 0
        val f11 = KeyEvent.KEYCODE_F11
        val enter = KeyEvent.KEYCODE_ENTER
        val chord = KeyEvent.META_CTRL_ON or KeyEvent.META_ALT_ON
        fun key(action: Int, code: Int, active: Boolean = true, repeat: Int = 0, meta: Int = 0): Boolean =
            shortcuts.handle(KeyEvent(0, 0, action, code, repeat, meta), active) { toggles++ }

        assertTrue(!key(KeyEvent.ACTION_DOWN, f11, active = false))
        assertTrue(key(KeyEvent.ACTION_DOWN, f11))
        assertTrue(key(KeyEvent.ACTION_DOWN, f11, repeat = 1))
        assertTrue(key(KeyEvent.ACTION_UP, f11, active = false))
        assertTrue(!key(KeyEvent.ACTION_DOWN, enter))
        assertTrue(!key(KeyEvent.ACTION_DOWN, enter, active = false, meta = chord))
        assertTrue(key(KeyEvent.ACTION_DOWN, enter, meta = chord))
        assertTrue(key(KeyEvent.ACTION_UP, enter))
        assertTrue(toggles == 2)
    }

    @Test fun runningThermalNoticeOffersPauseAndShowsPausedCopy() {
        var running by mutableStateOf(true)
        val hot = origamiDeviceIsHot(machine.name)
        val paused = origamiPausedToCool(machine.name)
        compose.setContent {
            OrigamiTheme {
                GuestThermalNotice(
                    if (running) hot else paused,
                    onPause = if (running) ({ running = false }) else null,
                )
            }
        }

        val pause = origamiUiString(OrigamiUiString.PAUSE)
        compose.onNodeWithText(hot).assertIsDisplayed()
        compose.onNodeWithText(pause).assertIsDisplayed().performClick()
        compose.onNodeWithText(paused).assertIsDisplayed()
        compose.onNodeWithText(pause).assertDoesNotExist()
    }

    @Test fun savingShowsSharedProgressWithoutDetachingThePicture() {
        var saving by mutableStateOf(false)
        var attachments = 0
        var backClicks = 0
        val card = checkNotNull(origamiMachineCard(
            OrigamiShownState.SAVING, null, machine.name, OrigamiPlatform.ANDROID,
        ))

        compose.setContent {
            OrigamiTheme {
                GuestScreen(
                    input = fakeGuestInput, pointerMode = AndroidTouchMode.DIRECT,
                    onPointerModeChange = {}, guestWidth = 640, guestHeight = 480,
                    fullScreen = false, onFullScreenChange = {}, onBack = { backClicks++ }, onConsole = {},
                    onPower = {}, onKeyboard = {}, saving = saving,
                ) { modifier ->
                    DisposableEffect(Unit) {
                        attachments++
                        onDispose { }
                    }
                    Box(modifier.background(Color.White))
                }
            }
        }

        compose.onNodeWithTag("guest-surface", useUnmergedTree = true).assertIsDisplayed()
        compose.revealGuestToolbar()
        val toolbarButton = compose.onNodeWithTag("guest-toolbar-more")
            .fetchSemanticsNode().boundsInRoot.center
        compose.runOnIdle { saving = true }
        compose.onNodeWithText(card.title).assertIsDisplayed()
        compose.onNodeWithText(card.body).assertIsDisplayed()
        compose.onNode(SemanticsMatcher.keyIsDefined(SemanticsProperties.ProgressBarRangeInfo))
            .assertIsDisplayed()
        assertTrue(compose.onAllNodes(hasClickAction()).fetchSemanticsNodes().isEmpty())
        val cover = compose.onNodeWithTag("guest-saving-overlay")
        val origin = cover.fetchSemanticsNode().boundsInRoot.topLeft
        cover.performTouchInput { click(toolbarButton - origin) }
        compose.runOnIdle {
            assertTrue(backClicks == 0)
            assertTrue(attachments == 1)
            saving = false
        }
        compose.onNodeWithText(card.title).assertDoesNotExist()
        compose.onNodeWithTag("guest-surface", useUnmergedTree = true).assertIsDisplayed()
        compose.runOnIdle { assertTrue(attachments == 1) }
    }

    @Test fun savingAnnouncesItsProgressCardOnce() {
        val card = checkNotNull(origamiMachineCard(
            OrigamiShownState.SAVING, null, machine.name, OrigamiPlatform.ANDROID,
        ))
        compose.setContent {
            OrigamiTheme {
                GuestScreen(
                    input = fakeGuestInput, pointerMode = AndroidTouchMode.DIRECT,
                    onPointerModeChange = {}, guestWidth = 640, guestHeight = 480,
                    fullScreen = false, onFullScreenChange = {}, onBack = {}, onConsole = {},
                    onPower = {}, onKeyboard = {}, saving = true,
                ) { modifier -> Box(modifier.background(Color.White)) }
            }
        }
        compose.onNode(hasText(card.title) and hasText(card.body) and
            SemanticsMatcher.expectValue(SemanticsProperties.LiveRegion, androidx.compose.ui.semantics.LiveRegionMode.Polite))
            .assertIsDisplayed()
    }

    @Test fun pausedGuestDimsThePictureAndCanResume() {
        var paused by mutableStateOf(true)
        val resume = checkNotNull(origamiMachineCard(
            OrigamiShownState.PAUSED, null, machine.name, OrigamiPlatform.ANDROID,
        )).actions.single().label

        compose.setContent {
            OrigamiTheme {
                Box(Modifier.testTag("pause-fixture")) {
                    GuestScreen(
                        input = fakeGuestInput, pointerMode = AndroidTouchMode.DIRECT,
                        onPointerModeChange = {}, guestWidth = 640, guestHeight = 480,
                        fullScreen = false, onFullScreenChange = {}, onBack = {}, onConsole = {},
                        onPower = {}, onKeyboard = {}, onResume = if (paused) ({ paused = false }) else null,
                    ) { modifier -> Box(modifier.background(Color.White)) }
                }
            }
        }

        val picture = compose.onNodeWithTag("guest-surface", useUnmergedTree = true).fetchSemanticsNode().boundsInRoot
        val action = compose.onNodeWithText(resume).assertIsDisplayed()
        assertTrue(picture.contains(action.fetchSemanticsNode().boundsInRoot.center))
        fun picturePixel() = android.graphics.Color.red(
            compose.onNodeWithTag("pause-fixture").captureToImage().asAndroidBitmap()
                .getPixel(picture.left.toInt() + 8, picture.top.toInt() + 8),
        )
        assertTrue("Paused picture should retain 40% brightness", picturePixel() in 100..104)
        action.performClick()
        compose.onNodeWithText(resume).assertDoesNotExist()
        assertTrue("Resume should restore the picture", picturePixel() == 255)
    }

    @Test fun capturesLibraryRowMenuFromLongPress() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val context = instrumentation.targetContext
        val directory = File(context.getExternalFilesDir(null), "screen-captures").apply { mkdirs() }
        var night by mutableStateOf(false)
        var selectedKey: String? = null
        compose.setContent {
            val window = LocalConfiguration.current
            val configuration = Configuration(window).apply {
                uiMode = (uiMode and Configuration.UI_MODE_NIGHT_MASK.inv()) or
                    if (night) Configuration.UI_MODE_NIGHT_YES else Configuration.UI_MODE_NIGHT_NO
            }
            CompositionLocalProvider(LocalConfiguration provides configuration) {
                OrigamiTheme {
                    Surface {
                        key(night) {
                            MachineLibrary(listOf(machine), expanded = window.screenWidthDp >= 600,
                                onSelect = { selectedKey = it })
                        }
                    }
                }
            }
        }

        val show = origamiLibraryLabel(OrigamiLibraryLabel.SHOW)
        val settings = origamiUiString(OrigamiUiString.SETTINGS)
        val diagnostics = origamiUiString(OrigamiUiString.DIAGNOSTICS)
        val window = if (context.resources.configuration.screenWidthDp >= 600) "expanded" else "compact"
        for (dark in listOf(false, true)) {
            compose.runOnIdle { night = dark; selectedKey = null }
            compose.onNodeWithText(show).assertDoesNotExist()
            compose.onNodeWithText(machine.name).performTouchInput {
                down(center)
                advanceEventTime(700)
                up()
            }
            for (label in listOf(show, settings, diagnostics)) {
                compose.onNodeWithText(label).assertIsDisplayed()
            }
            compose.runOnIdle { assertTrue("Long press selected the machine", selectedKey == null) }
            compose.waitForIdle()
            val screenshot = requireNotNull(instrumentation.uiAutomation.takeScreenshot())
            val theme = if (dark) "dark" else "light"
            screenshot.writePng(File(directory, "library-row-menu-$window-$theme.png"))
            compose.onNodeWithText(show).performClick()
            compose.runOnIdle { assertTrue("Show did not select the machine", selectedKey == machine.key) }
        }
    }

    @OptIn(androidx.compose.ui.test.ExperimentalTestApi::class)
    @Test fun forceQuitConfirmationUsesCoreAlert() {
        var confirmed = false
        val alert = origamiAlert(OrigamiAlertKind.ForceQuit(machine.name), OrigamiPlatform.ANDROID)
        var dark by mutableStateOf(false)
        compose.setContent {
            val configuration = Configuration(LocalConfiguration.current).apply {
                uiMode = (uiMode and Configuration.UI_MODE_NIGHT_MASK.inv()) or
                    if (dark) Configuration.UI_MODE_NIGHT_YES else Configuration.UI_MODE_NIGHT_NO
            }
            CompositionLocalProvider(LocalConfiguration provides configuration) {
                OrigamiTheme {
                    ForceQuitDialog(machine.name, onDismiss = {}, onConfirm = { confirmed = true })
                }
            }
        }
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val directory = File(context.getExternalFilesDir(null), "screen-captures").apply { mkdirs() }
        val window = InstrumentationRegistry.getArguments().getString("window") ?: "unknown"
        for (night in listOf(false, true)) {
            compose.runOnIdle { dark = night }
            compose.onNodeWithText(alert.title).assertIsDisplayed()
            compose.onNodeWithText(alert.body).assertIsDisplayed()
            compose.waitForIdle()
            Thread.sleep(600)
            val image = InstrumentationRegistry.getInstrumentation().uiAutomation.takeScreenshot()
                ?: error("Could not capture the confirmation dialog")
            val file = File(directory, "force-confirm-window-$window-${if (night) "dark" else "light"}.png")
            image.writePng(file)
        }
        compose.onNodeWithText(alert.buttons.first { it.role == OrigamiButtonRole.DESTRUCTIVE }.label).performClick()
        compose.runOnIdle { assertTrue("force quit confirmation did not invoke its callback", confirmed) }
    }

}
