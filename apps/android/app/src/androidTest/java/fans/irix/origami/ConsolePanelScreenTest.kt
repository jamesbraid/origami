package fans.irix.origami

import android.view.SurfaceView
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Text
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.Density
import androidx.compose.ui.semantics.SemanticsActions
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.hasAnyDescendant
import androidx.compose.ui.test.hasScrollAction
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.isDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onAllNodesWithContentDescription
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performSemanticsAction
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import uniffi.origami_ffi.NoHandle
import uniffi.origami_ffi.OrigamiMachine
import uniffi.origami_ffi.OrigamiOsview
import uniffi.origami_ffi.OrigamiOsviewBar
import uniffi.origami_ffi.OrigamiOsviewKey
import uniffi.origami_ffi.OrigamiOsviewSegment
import uniffi.origami_ffi.OrigamiPlatform
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiConsolePanelTitle
import uniffi.origami_ffi.origamiUiString

class ConsolePanelScreenTest {
    @get:Rule val compose = createComposeRule()
    private var unrotate: (() -> Unit)? = null

    @After fun freeRotation() { unrotate?.invoke() }

    @Test fun panelKeepsSurfaceAndDisablesConsoleToggle() {
        var shown by mutableStateOf(false)
        var height by mutableStateOf(240f)
        val commits = mutableListOf<Float>()
        var created = 0
        var released = 0
        val input = GuestInput(OrigamiMachine(NoHandle))
        compose.setContent {
            CompositionLocalProvider(LocalDensity provides Density(0.5f)) {
                OrigamiTheme {
                  Box(Modifier.size(800.dp, 500.dp)) {
                    GuestScreen(
                        input = input, pointerMode = AndroidTouchMode.DIRECT,
                        onPointerModeChange = {}, guestWidth = 640, guestHeight = 480,
                        fullScreen = false, onFullScreenChange = {}, onBack = {}, onConsole = {},
                        onPower = {}, onKeyboard = {}, consoleToggleLabel = "Switch console",
                        panelShown = shown, onPanelToggle = { shown = !shown },
                        panelHeight = height, onPanelHeightChange = { height = it },
                        onPanelHeightCommit = { commits += it },
                        panel = { Text("Terminal fixture") },
                    ) { modifier ->
                        AndroidView(factory = { context -> created++; SurfaceView(context) },
                            modifier = modifier, update = {}, onRelease = { released++ })
                    }
                }
                }
            }
        }
        compose.openGuestMore()
        compose.onNodeWithText(origamiConsolePanelTitle(false, OrigamiPlatform.ANDROID)).performClick()
        compose.onNodeWithTag("console-panel").assertIsDisplayed()
        compose.onNodeWithTag("console-panel-handle").assertIsDisplayed().performTouchInput {
            down(center)
            moveBy(Offset(0f, -12f))
            moveBy(Offset(0f, -12f))
            up()
        }
        compose.runOnIdle {
            assertEquals(1, commits.size)
            assertEquals(height, commits.single(), 0.01f)
        }
        compose.onNodeWithContentDescription("Switch console").assertIsNotEnabled()
        compose.openGuestMore()
        compose.onNodeWithText(origamiConsolePanelTitle(true, OrigamiPlatform.ANDROID)).performClick()
        compose.onNodeWithTag("console-panel").assertDoesNotExist()
        compose.runOnIdle {
            assertEquals(1, created)
            assertEquals(0, released)
        }
    }

    @Test fun panelAtMaximumHeightKeepsToolbarInSafeAreaAndRetainsGuestSurface() {
        var shown by mutableStateOf(false)
        var height by mutableStateOf(240f)
        val commits = mutableListOf<Float>()
        var created = 0
        var released = 0
        var windowWidthDp = 0f
        var windowHeightDp = 0f
        var densityScale = 1f
        var safeBottomPx = 0
        unrotate = forceLandscape()
        val input = GuestInput(OrigamiMachine(NoHandle))
        val cpuKeys = listOf(OrigamiOsviewKey("user", 0x0000ffu), OrigamiOsviewKey("system", 0xff0000u))
        val cpuSample = OrigamiOsview(
            listOf(OrigamiOsviewBar(
                "CPU 0", cpuKeys,
                listOf(OrigamiOsviewSegment(0.6f, 0x0000ffu), OrigamiOsviewSegment(0.4f, 0xff0000u)),
            )),
            10u, 0xbfbfbfu, 0u, "Host CPU", null,
        )

        compose.setContent {
            OrigamiTheme {
                BoxWithConstraints(Modifier.fillMaxSize()) {
                    val density = LocalDensity.current
                    val safeBottom = WindowInsets.safeDrawing.getBottom(density)
                    SideEffect {
                        windowWidthDp = maxWidth.value
                        windowHeightDp = maxHeight.value
                        densityScale = density.density
                        safeBottomPx = safeBottom
                    }
                    GuestScreen(
                        input = input, pointerMode = AndroidTouchMode.TRACKPAD,
                        onPointerModeChange = {}, guestWidth = 640, guestHeight = 480,
                        fullScreen = false, onFullScreenChange = {}, onBack = {}, onConsole = {},
                        onPower = {}, onKeyboard = {}, consoleToggleLabel = "Switch console",
                        panelShown = shown, onPanelToggle = { shown = !shown },
                        panelHeight = height, onPanelHeightChange = { height = it },
                        onPanelHeightCommit = { commits += it }, extraKeysEnabled = true,
                        pictureStatus = "Screen ready", pointerStatus = "Trackpad",
                        cpuLoadSample = { cpuSample },
                        panel = { Text("Terminal fixture") },
                    ) { modifier ->
                        AndroidView(factory = { context -> created++; SurfaceView(context) },
                            modifier = modifier, update = {}, onRelease = { released++ })
                    }
                }
            }
        }

        compose.runOnIdle {
            assertTrue("test requires the actual landscape window", windowWidthDp >= 600f)
            assertTrue("test requires landscape orientation", windowHeightDp < windowWidthDp)
        }
        compose.openGuestMore()
        compose.onNodeWithText(origamiUiString(OrigamiUiString.CPU_LOAD)).assertIsDisplayed().performClick()
        compose.waitUntil(5_000) {
            compose.onAllNodesWithContentDescription("CPU 0: 60% user, 40% system")
                .fetchSemanticsNodes().isNotEmpty()
        }
        compose.openGuestMore()
        compose.onNodeWithText(origamiConsolePanelTitle(false, OrigamiPlatform.ANDROID)).performClick()
        compose.onNodeWithTag("console-panel").apply { if (!isDisplayed()) performScrollTo() }.assertIsDisplayed()
        val resizeHandle = compose.onNodeWithTag("console-panel-handle").apply { if (!isDisplayed()) performScrollTo() }.assertIsDisplayed()
        val maximumHeight = resizeHandle.fetchSemanticsNode()
            .config[SemanticsProperties.ProgressBarRangeInfo].range.endInclusive
        resizeHandle.performSemanticsAction(SemanticsActions.SetProgress) { setProgress ->
            assertTrue(setProgress(maximumHeight))
        }
        compose.runOnIdle {
            assertEquals(1, commits.size)
            assertEquals(maximumHeight, height, 0.01f)
            assertEquals(maximumHeight, commits.single(), 0.01f)
        }

        val toolbarNodes = compose.onAllNodesWithTag("guest-toolbar-more").fetchSemanticsNodes()
        val pictureNodes = compose.onAllNodesWithTag("guest-surface", useUnmergedTree = true).fetchSemanticsNodes()
        val rootBounds = compose.onRoot(useUnmergedTree = true).fetchSemanticsNode().boundsInRoot
        val toolbarBounds = toolbarNodes.singleOrNull()?.boundsInRoot
        val pictureBounds = pictureNodes.singleOrNull()?.boundsInRoot
        val geometry = "window=${windowWidthDp}x$windowHeightDp dp density=$densityScale safeBottom=$safeBottomPx px " +
            "maxPanelHeight=$maximumHeight root=$rootBounds toolbar=$toolbarBounds picture=$pictureBounds"
        compose.onNodeWithContentDescription("Switch console").assertIsNotEnabled()
        compose.onNodeWithTag("console-panel-handle").apply { if (!isDisplayed()) performScrollTo() }.assertIsDisplayed()
        compose.onNodeWithTag("console-panel").apply { if (!isDisplayed()) performScrollTo() }.assertIsDisplayed()
        assertTrue("More target is 48 dp and clears the safe bottom inset: $geometry", toolbarBounds != null &&
            kotlin.math.abs(toolbarBounds.height - 48f * densityScale) <= 1f &&
            toolbarBounds.bottom <= rootBounds.bottom - safeBottomPx + 1f)
        assertTrue("Guest surface retains 48 dp: $geometry", pictureBounds != null && pictureBounds.height >= 48f * densityScale - 1f)
        compose.onNodeWithTag("guest-toolbar-more").assertIsDisplayed()
        compose.onNodeWithTag("guest-surface", useUnmergedTree = true).assertIsDisplayed()

        compose.openGuestMore()
        compose.onNodeWithText(origamiConsolePanelTitle(true, OrigamiPlatform.ANDROID)).performClick()
        compose.onNodeWithTag("console-panel").assertDoesNotExist()
        compose.onNodeWithTag("guest-surface", useUnmergedTree = true).assertIsDisplayed()
        compose.runOnIdle {
            assertEquals(1, created)
            assertEquals(0, released)
        }
    }

    @Test fun shortWindowKeepsToolbarReachableAndScrollsBodyControls() {
        var shown by mutableStateOf(false)
        var height by mutableStateOf(240f)
        var created = 0
        var released = 0
        var densityScale = 1f
        var safeBottomPx = 0
        val input = GuestInput(OrigamiMachine(NoHandle))

        compose.setContent {
            OrigamiTheme {
                Box(Modifier.fillMaxSize()) {
                    BoxWithConstraints(Modifier.size(400.dp, 240.dp).testTag("short-window-fixture")) {
                        val density = LocalDensity.current
                        val safeBottom = WindowInsets.safeDrawing.getBottom(density)
                        SideEffect {
                            densityScale = density.density
                            safeBottomPx = safeBottom
                        }
                        GuestScreen(
                            input = input, pointerMode = AndroidTouchMode.TRACKPAD,
                            onPointerModeChange = {}, guestWidth = 640, guestHeight = 480,
                            fullScreen = false, onFullScreenChange = {}, onBack = {}, onConsole = {},
                            onPower = {}, onKeyboard = {}, consoleToggleLabel = "Switch console",
                            panelShown = shown, onPanelToggle = { shown = !shown },
                            panelHeight = height, onPanelHeightChange = { height = it },
                            onPanelHeightCommit = {}, extraKeysEnabled = true, compactLayout = false,
                            pictureStatus = "Screen ready", pointerStatus = "Trackpad",
                        ) { modifier ->
                            AndroidView(factory = { context -> created++; SurfaceView(context) },
                                modifier = modifier, update = {}, onRelease = { released++ })
                        }
                    }
                }
            }
        }

        val fixture = compose.onNodeWithTag("short-window-fixture").fetchSemanticsNode().boundsInRoot
        val toolbar = compose.onNodeWithTag("guest-toolbar-more").assertIsDisplayed()
            .fetchSemanticsNode().boundsInRoot
        assertEquals("More target height", 48f * densityScale, toolbar.height, 1f)
        assertTrue("More target clears the safe bottom inset", toolbar.bottom <= fixture.bottom - safeBottomPx + 1f)
        compose.onNodeWithTag("guest-surface", useUnmergedTree = true).assertIsDisplayed()

        compose.openGuestMore()
        compose.onNodeWithText(origamiConsolePanelTitle(false, OrigamiPlatform.ANDROID)).performClick()
        compose.onNodeWithTag("console-panel-handle").performScrollTo().assertIsDisplayed()
        compose.onNodeWithTag("console-panel").performScrollTo().assertIsDisplayed()
        compose.onNode(hasScrollAction() and hasAnyDescendant(hasTestTag("console-panel")))
            .performScrollToNode(hasScrollAction() and hasAnyDescendant(hasTestTag("guest-key-more")))
        compose.onNodeWithTag("guest-key-more").performScrollTo().assertIsDisplayed()
        compose.onNodeWithTag("guest-toolbar-more").assertIsDisplayed()

        compose.openGuestMore()
        compose.onNodeWithText(origamiConsolePanelTitle(true, OrigamiPlatform.ANDROID)).performClick()
        compose.onNodeWithTag("console-panel").assertDoesNotExist()
        compose.runOnIdle {
            assertEquals(1, created)
            assertEquals(0, released)
        }
    }

    @Test fun shortPortraitWindowKeepsPanelBelowThePictureAndScrollable() {
        var created = 0
        var released = 0
        val input = GuestInput(OrigamiMachine(NoHandle))
        compose.setContent {
            OrigamiTheme {
                Box(Modifier.fillMaxSize()) {
                    BoxWithConstraints(Modifier.size(240.dp, 320.dp).testTag("short-portrait-fixture")) {
                        GuestScreen(
                            input = input, pointerMode = AndroidTouchMode.TRACKPAD,
                            onPointerModeChange = {}, guestWidth = 640, guestHeight = 480,
                            fullScreen = false, onFullScreenChange = {}, onBack = {}, onConsole = {},
                            onPower = {}, onKeyboard = {}, panelShown = true, panelHeight = 240f,
                            onPanelToggle = {}, panel = { Text("Terminal fixture") },
                        ) { modifier ->
                            AndroidView(factory = { context -> created++; SurfaceView(context) },
                                modifier = modifier, update = {}, onRelease = { released++ })
                        }
                    }
                }
            }
        }

        compose.onNodeWithTag("guest-surface", useUnmergedTree = true).assertIsDisplayed()
        val picture = compose.onNodeWithTag("guest-surface", useUnmergedTree = true)
            .fetchSemanticsNode().boundsInRoot
        val panel = compose.onNodeWithTag("console-panel", useUnmergedTree = true)
            .fetchSemanticsNode().boundsInRoot
        assertTrue("portrait console panel follows the guest picture", picture.bottom <= panel.top)
        compose.onNodeWithTag("console-panel").performScrollTo().assertIsDisplayed()
        compose.onNodeWithTag("guest-toolbar-more").assertIsDisplayed()
        compose.runOnIdle {
            assertEquals(1, created)
            assertEquals(0, released)
        }
    }
}
