package fans.irix.origami

import android.Manifest
import android.content.Context
import android.content.Intent
import android.net.Uri
import androidx.test.core.app.ActivityScenario
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.view.KeyEvent
import android.view.SurfaceHolder
import android.view.View
import android.view.ViewGroup
import androidx.compose.runtime.State
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsOff
import androidx.compose.ui.test.assertIsOn
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.printToLog
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.isDisplayed
import androidx.compose.ui.test.hasText
import androidx.test.core.app.ApplicationProvider
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.rule.ServiceTestRule
import java.io.File
import java.util.concurrent.CompletableFuture
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Rule
import org.junit.rules.ExternalResource
import org.junit.Test
import uniffi.origami_ffi.*
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiUiString
import uniffi.origami_ffi.OrigamiAndroidError
import uniffi.origami_ffi.OrigamiGuestLabel
import uniffi.origami_ffi.OrigamiLibraryLabel
import uniffi.origami_ffi.OrigamiSettingsLabel
import uniffi.origami_ffi.origamiAndroidError
import uniffi.origami_ffi.origamiGuestLabel
import uniffi.origami_ffi.origamiLibraryLabel
import uniffi.origami_ffi.origamiSettingsLabel

class ActivityScreenTest {
    @get:Rule(order = 0) val preferences = object : ExternalResource() {
        override fun before() {
            ApplicationProvider.getApplicationContext<Context>()
                .getSharedPreferences(SessionService.PREFERENCES, Context.MODE_PRIVATE).edit()
                .clear().putBoolean("power-note-seen", true).commit()
        }
    }
    @get:Rule(order = 1) val service = ServiceTestRule()
    @get:Rule(order = 2) val compose = createAndroidComposeRule<MainActivity>()

    @Test fun startsMachineAndOpensItsScreen() {
        assumeTrue(InstrumentationRegistry.getArguments().getString("fakeRenderer") == "true")
        val context = ApplicationProvider.getApplicationContext<Context>()
        grantNotifications(context)
        val binder = service.bindService(Intent(context, SessionService::class.java)) as SessionService.LocalBinder
        val created = CountDownLatch(1)
        val name = "Screen ${System.nanoTime()}"
        var key: String? = null
        binder.withCore { core ->
            val prom = File(context.cacheDir, "screen-prom.bin").apply { writeBytes(ByteArray(16)) }
            val operation = core.createMachine(OrigamiCreateRequest(name, "fake.1", null, null,
                prom.absolutePath, null, null, null, null))
            assertEquals(OrigamiOperationState.Succeeded, operation.wait(10_000uL))
            key = operation.resultMachine()
            created.countDown()
        }
        assertTrue("machine creation timed out", created.await(10, TimeUnit.SECONDS))
        try {
            compose.waitUntil(10_000) {
                compose.onAllNodesWithText(origamiUiString(OrigamiUiString.MACHINES)).fetchSemanticsNodes().isNotEmpty()
            }
            setCopyMode(enabled = true)
            compose.onNodeWithTag("machine-list").performScrollToNode(hasText(name))
            compose.onNodeWithText(name).performClick()
            compose.activityRule.scenario.recreate()
            compose.waitUntil(10_000) {
                compose.onAllNodesWithText(origamiLibraryLabel(OrigamiLibraryLabel.MACHINE_DETAILS)).fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNodeWithText(origamiLibraryLabel(OrigamiLibraryLabel.MACHINE_DETAILS)).assertIsDisplayed()
            val startTime = android.os.SystemClock.elapsedRealtime()
            startMachine(requireNotNull(key))
            try {
                compose.waitUntil(60_000) {
                    compose.onAllNodesWithTag("guest-surface", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty() ||
                        compose.onAllNodesWithText(origamiUiString(OrigamiUiString.SHOW_SCREEN)).fetchSemanticsNodes().isNotEmpty()
                }
                android.util.Log.i("OrigamiUiTest", "First mount after ${android.os.SystemClock.elapsedRealtime() - startTime} ms")
                if (compose.onAllNodesWithTag("guest-surface", useUnmergedTree = true).fetchSemanticsNodes().isEmpty()) {
                    compose.onNodeWithText(origamiUiString(OrigamiUiString.SHOW_SCREEN)).performClick()
                    compose.waitUntil(10_000) {
                        compose.onAllNodesWithTag("guest-surface", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty()
                    }
                }
            } catch (failure: Throwable) {
                compose.onRoot(useUnmergedTree = true).printToLog("OrigamiUiTest")
                logDisplayState()
                val checked = CountDownLatch(1)
                binder.withCore { core ->
                    android.util.Log.e("OrigamiUiTest", "machine view: ${core.openMachine(requireNotNull(key)).view()}")
                    checked.countDown()
                }
                checked.await(2, TimeUnit.SECONDS)
                throw failure
            }
            val ready = origamiGuestLabel(OrigamiGuestLabel.SCREEN_READY)
            try {
                compose.waitUntil(10_000) {
                    compose.onAllNodesWithTag("guest-surface", useUnmergedTree = true).fetchSemanticsNodes().any {
                        it.config.getOrNull(SemanticsProperties.StateDescription) == ready
                    }
                }
            } catch (failure: Throwable) {
                compose.onRoot(useUnmergedTree = true).printToLog("OrigamiUiTest")
                logDisplayState()
                throw failure
            }
            compose.onNodeWithTag("guest-surface", useUnmergedTree = true)
                .assertIsDisplayed()
                .assert(SemanticsMatcher.expectValue(SemanticsProperties.StateDescription, ready))
            compose.onNodeWithText(origamiSettingsLabel(OrigamiSettingsLabel.COPY_DISPLAY_MODE)).assertIsDisplayed()
            fun findSurface(view: View): FrameSurface? {
                if (view is FrameSurface) return view
                if (view is ViewGroup) {
                    for (i in 0 until view.childCount) findSurface(view.getChildAt(i))?.let { return it }
                }
                return null
            }

            val destroyed = CountDownLatch(1)
            val surfaceCallback = object : SurfaceHolder.Callback {
                override fun surfaceCreated(holder: SurfaceHolder) = Unit
                override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) = Unit
                override fun surfaceDestroyed(holder: SurfaceHolder) { destroyed.countDown() }
            }
            lateinit var recreatedSurface: FrameSurface
            compose.activityRule.scenario.onActivity { activity ->
                recreatedSurface = requireNotNull(findSurface(activity.window.decorView))
                recreatedSurface.holder.addCallback(surfaceCallback)
                recreatedSurface.visibility = View.INVISIBLE
            }
            assertTrue("surface destruction timed out", destroyed.await(10, TimeUnit.SECONDS))
            compose.onNodeWithTag("guest-surface", useUnmergedTree = true).assert(
                SemanticsMatcher.expectValue(SemanticsProperties.StateDescription, origamiGuestLabel(OrigamiGuestLabel.CONNECTING_TO_THE_SCREEN)),
            )
            compose.activityRule.scenario.onActivity { activity ->
                assertTrue("the same view must host the recreated surface", findSurface(activity.window.decorView) === recreatedSurface)
                recreatedSurface.holder.removeCallback(surfaceCallback)
                recreatedSurface.visibility = View.VISIBLE
            }
            compose.waitUntil(10_000) {
                compose.onAllNodesWithTag("guest-surface", useUnmergedTree = true).fetchSemanticsNodes().any {
                    it.config.getOrNull(SemanticsProperties.StateDescription) == ready
                }
            }

            val machineKey = requireNotNull(key)
            var mainTask = -1
            compose.activityRule.scenario.onActivity { mainTask = it.taskId }
            val consoleIntent = Intent(context, MainActivity::class.java).apply {
                action = "fans.irix.origami.CONSOLE_WINDOW"
                data = Uri.Builder().scheme("origami-console").authority(context.packageName).appendPath(machineKey).build()
                putExtra(SessionService.EXTRA_MACHINE, machineKey)
                addFlags(Intent.FLAG_ACTIVITY_LAUNCH_ADJACENT or Intent.FLAG_ACTIVITY_NEW_TASK or
                    Intent.FLAG_ACTIVITY_NEW_DOCUMENT or Intent.FLAG_ACTIVITY_MULTIPLE_TASK)
            }
            ActivityScenario.launch<MainActivity>(consoleIntent).use { consoleWindow ->
                var consoleTask = -1
                consoleWindow.onActivity { consoleTask = it.taskId }
                assertTrue("console must open in a separate task", consoleTask != mainTask)
                consoleWindow.recreate()
                consoleWindow.onActivity { assertEquals(consoleTask, it.taskId) }
            }
            compose.waitUntil(10_000) {
                compose.onAllNodesWithTag("guest-surface", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty()
            }
            val stillRunning = CountDownLatch(1)
            var stateAfterConsole: OrigamiMachineState? = null
            binder.withCore { core ->
                core.openMachine(machineKey).use { stateAfterConsole = it.view().state }
                stillRunning.countDown()
            }
            assertTrue("machine state check timed out", stillRunning.await(2, TimeUnit.SECONDS))
            assertEquals(OrigamiMachineState.RUNNING, stateAfterConsole)
            compose.activityRule.scenario.onActivity { activity ->
                val surface = requireNotNull(findSurface(activity.window.decorView))
                surface.requestFocus()
                surface.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_A))
                surface.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_UP, KeyEvent.KEYCODE_A))
            }
            val inputDeadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(10)
            var keySeen = false
            while (!keySeen && System.nanoTime() < inputDeadline) {
                val checked = CountDownLatch(1)
                binder.withCore { core ->
                    val events = core.javaClass.getMethod("fakeInput", String::class.java)
                        .invoke(core, requireNotNull(key)) as List<*>
                    keySeen = events.any { it.toString().contains("key: A, down: true") } &&
                        events.any { it.toString().contains("key: A, down: false") }
                    checked.countDown()
                }
                assertTrue("input check timed out", checked.await(2, TimeUnit.SECONDS))
                if (!keySeen) Thread.sleep(50)
            }
            assertTrue("guest did not receive the A key press and release", keySeen)
            fun toggleConsoleShortcut() {
                try {
                    compose.waitUntil(15_000) {
                        if (compose.activity.hasWindowFocus()) true else {
                            val root = InstrumentationRegistry.getInstrumentation().uiAutomation.rootInActiveWindow
                            if (root?.findAccessibilityNodeInfosByText("Viewing full screen")?.isNotEmpty() == true) {
                                root.findAccessibilityNodeInfosByText("Got it").firstOrNull()?.performAction(
                                    android.view.accessibility.AccessibilityNodeInfo.ACTION_CLICK,
                                )
                            }
                            false
                        }
                    }
                } catch (failure: Throwable) {
                    val pfd = InstrumentationRegistry.getInstrumentation().uiAutomation.executeShellCommand("dumpsys window")
                    val windows = android.os.ParcelFileDescriptor.AutoCloseInputStream(pfd).bufferedReader().useLines { lines ->
                        lines.filter { it.contains("mCurrentFocus") || it.contains("mFocusedApp") }.take(2).toList()
                    }
                    android.util.Log.e("OrigamiPanelTest", "focus timeout state=${compose.activityRule.scenario.state} " +
                        "task=${compose.activity.taskId} focus=${compose.activity.hasWindowFocus()} windows=$windows")
                    throw failure
                }
                compose.activityRule.scenario.onActivity { activity ->
                    val now = android.os.SystemClock.uptimeMillis()
                    val meta = KeyEvent.META_CTRL_ON or KeyEvent.META_SHIFT_ON
                    val down = KeyEvent(now, now, KeyEvent.ACTION_DOWN,
                        KeyEvent.KEYCODE_O, 0, meta, 1, 0, 0, android.view.InputDevice.SOURCE_KEYBOARD)
                    val field = MainActivity::class.java.getDeclaredField("commands\$delegate").apply { isAccessible = true }
                    @Suppress("UNCHECKED_CAST")
                    val commands = (field.get(activity) as androidx.compose.runtime.State<List<OrigamiCommand>>).value
                    val blocked = MainActivity::class.java.getDeclaredMethod("appShortcutBlocked").apply { isAccessible = true }.invoke(activity)
                    android.util.Log.e("OrigamiPanelTest", "shortcut focus=${activity.hasWindowFocus()} blocked=$blocked " +
                        "candidates=${androidShortcutCommandIds(down, commands)}")
                    assertTrue(activity.dispatchKeyEvent(down))
                    assertTrue(activity.dispatchKeyEvent(KeyEvent(now, now, KeyEvent.ACTION_UP,
                        KeyEvent.KEYCODE_O, 0, meta, 1, 0, 0, android.view.InputDevice.SOURCE_KEYBOARD)))
                }
            }
            toggleConsoleShortcut()
            try {
                compose.waitUntil(10_000) {
                    compose.onAllNodesWithTag("serial-terminal", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty()
                }
            } catch (failure: Throwable) {
                logPanelState()
                throw failure
            }
            toggleConsoleShortcut()
            compose.waitUntil(10_000) {
                compose.onAllNodesWithTag("guest-surface", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty()
            }
            compose.activityRule.scenario.recreate()
            compose.waitUntil(10_000) {
                compose.onAllNodesWithText(origamiSettingsLabel(OrigamiSettingsLabel.COPY_DISPLAY_MODE)).fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNodeWithTag("guest-surface", useUnmergedTree = true).assertIsDisplayed()
            var originalSurface: FrameSurface? = null
            compose.activityRule.scenario.onActivity { originalSurface = findSurface(it.window.decorView) }
            compose.onNodeWithTag("guest-toolbar-more").assertIsDisplayed().performClick()
            compose.onNodeWithText(origamiConsolePanelTitle(false, OrigamiPlatform.ANDROID)).performClick()
            try {
                compose.waitUntil(10_000) {
                    compose.onAllNodesWithTag("serial-terminal", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty()
                }
            } catch (failure: Throwable) {
                logPanelState()
                throw failure
            }
            compose.activityRule.scenario.onActivity {
                assertTrue("panel replaced the native guest surface", originalSurface === findSurface(it.window.decorView))
            }
            fun toggleFullscreen(emptyMachineList: Boolean = false) {
                compose.activityRule.scenario.onActivity { activity ->
                    val now = android.os.SystemClock.uptimeMillis()
                    @Suppress("UNCHECKED_CAST")
                    val machines = MainActivity::class.java.getDeclaredField("machines\$delegate")
                        .apply { isAccessible = true }.get(activity) as androidx.compose.runtime.MutableState<List<OrigamiMachineSummary>>
                    val saved = machines.value
                    if (emptyMachineList) {
                        assertTrue("fullscreen check needs window focus", activity.hasWindowFocus())
                        assertTrue("fullscreen check needs a running guest", saved.any {
                            it.key == machineKey && (it.state == OrigamiMachineState.RUNNING || it.state == OrigamiMachineState.PAUSED)
                        })
                        machines.value = emptyList()
                    }
                    val consumed = try {
                        activity.dispatchKeyEvent(KeyEvent(now, now, KeyEvent.ACTION_DOWN,
                            KeyEvent.KEYCODE_F11, 0, 0, 1, 0, 0, android.view.InputDevice.SOURCE_KEYBOARD))
                    } finally {
                        if (emptyMachineList) machines.value = saved
                    }
                    assertTrue("fullscreen must work while the list refreshes", consumed)
                    assertTrue(activity.dispatchKeyEvent(KeyEvent(now, now, KeyEvent.ACTION_UP,
                        KeyEvent.KEYCODE_F11, 0, 0, 1, 0, 0, android.view.InputDevice.SOURCE_KEYBOARD)))
                }
            }
            fun assertFullscreenRestored() {
                compose.activityRule.scenario.onActivity { activity ->
                    val state = MainActivity::class.java.getDeclaredField("fullScreen\$delegate")
                        .apply { isAccessible = true }.get(activity) as androidx.compose.runtime.State<*>
                    assertEquals(true, state.value)
                }
            }
            fun returnToPanelFrom(label: String) {
                compose.onNodeWithTag("guest-toolbar-more").assertIsDisplayed().performClick()
                compose.onNodeWithText(label).performClick()
                compose.waitUntil(10_000) { compose.onAllNodesWithText(label).fetchSemanticsNodes().isNotEmpty() }
                compose.activityRule.scenario.recreate()
                compose.waitUntil(10_000) { compose.onAllNodesWithText(label).fetchSemanticsNodes().isNotEmpty() }
                var savedReturn: Any? = null
                var beforeBack: String? = null
                compose.activityRule.scenario.onActivity { activity ->
                    fun field(name: String) = MainActivity::class.java.getDeclaredField(name)
                        .apply { isAccessible = true }.get(activity)
                    fun state(name: String) = (field(name + "\$delegate") as androidx.compose.runtime.State<*>).value
                    val navigation = field("navigation") as LibraryNavigation
                    val machines = state("machines") as List<*>
                    savedReturn = field("guestReturn")
                    beforeBack = "selected=${navigation.selectedKey} machines=$machines loading=${state("libraryLoading")} guestReturn=$savedReturn"
                }
                InstrumentationRegistry.getInstrumentation().sendKeyDownUpSync(KeyEvent.KEYCODE_BACK)
                try {
                    compose.waitUntil(10_000) {
                        compose.onAllNodesWithTag("guest-surface", useUnmergedTree = true).fetchSemanticsNodes().any {
                            it.config.getOrNull(SemanticsProperties.StateDescription) == ready
                        } && compose.onNodeWithTag("guest-surface", useUnmergedTree = true).isDisplayed() &&
                            compose.onAllNodesWithTag("serial-terminal", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty()
                    }
                } catch (failure: Throwable) {
                    try {
                        val surface = compose.onAllNodesWithTag("guest-surface", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty()
                        val terminal = compose.onAllNodesWithTag("serial-terminal", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty()
                        compose.onRoot(useUnmergedTree = true).printToLog("OrigamiPanelTest")
                        compose.activityRule.scenario.onActivity { activity ->
                            fun field(name: String) = MainActivity::class.java.getDeclaredField(name)
                                .apply { isAccessible = true }.get(activity)
                            fun state(name: String) = (field(name + "\$delegate") as androidx.compose.runtime.State<*>).value
                            val navigation = field("navigation") as LibraryNavigation
                            android.util.Log.e("OrigamiPanelTest", "return from $label: requested=$machineKey " +
                                "selected=${navigation.selectedKey} surface=$surface terminal=$terminal beforeBack=$beforeBack " +
                                "guestReturn=${field("guestReturn")} serialKey=${state("serialKey")} " +
                                "serialLoading=${state("serialLoading")} serialPendingKey=${field("serialPendingKey")} " +
                                "panel=${state("consolePanelShown")} restorePanelKey=${field("restorePanelKey")} " +
                                "fullScreen=${state("fullScreen")}")
                        }
                    } catch (diagnostic: Throwable) {
                        failure.addSuppressed(diagnostic)
                    }
                    throw failure
                }
                compose.onNodeWithTag("guest-surface", useUnmergedTree = true)
                    .assertIsDisplayed()
                    .assert(SemanticsMatcher.expectValue(SemanticsProperties.StateDescription, ready))
                assertFullscreenRestored()
            }
            toggleFullscreen(emptyMachineList = true)
            compose.activityRule.scenario.recreate()
            compose.waitUntil(10_000) {
                compose.onAllNodesWithTag("guest-surface", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty() &&
                    compose.onAllNodesWithTag("serial-terminal", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty()
            }
            assertFullscreenRestored()
            returnToPanelFrom(origamiUiString(OrigamiUiString.SETTINGS))
            returnToPanelFrom(origamiUiString(OrigamiUiString.DIAGNOSTICS))
            toggleFullscreen()
            val arguments = InstrumentationRegistry.getArguments()
            if (arguments.getString("panelCapture") == "true") {
                val window = requireNotNull(arguments.getString("window"))
                val theme = requireNotNull(arguments.getString("theme"))
                val directory = File(context.getExternalFilesDir(null), "console-panel-captures").apply { mkdirs() }
                val screenshot = requireNotNull(InstrumentationRegistry.getInstrumentation().uiAutomation.takeScreenshot())
                screenshot.writePng(File(directory, "panel-$window-$theme.png"))
            }
            try {
                compose.onNodeWithTag("guest-toolbar-more").assertIsDisplayed().performClick()
                compose.onNodeWithText(origamiConsolePanelTitle(true, OrigamiPlatform.ANDROID)).performClick()
                if (compose.onAllNodesWithTag("guest-toolbar-console").fetchSemanticsNodes().isNotEmpty()) {
                    compose.onNodeWithTag("guest-toolbar-console").assertIsDisplayed().assertIsEnabled().performClick()
                } else {
                    compose.onNodeWithText(origamiUiString(OrigamiUiString.SHOW_CONSOLE))
                        .assertIsDisplayed().assertIsEnabled().performClick()
                }
                compose.waitUntil(10_000) {
                    compose.onAllNodesWithTag("serial-terminal", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty()
                }
                compose.activityRule.scenario.recreate()
                compose.waitUntil(10_000) {
                    compose.onAllNodesWithTag("serial-terminal", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty()
                }
                compose.onNodeWithTag("serial-terminal", useUnmergedTree = true).assertIsDisplayed()
            } catch (failure: Throwable) {
                logPanelState()
                throw failure
            }
        } finally {
            val stopped = CountDownLatch(1)
            binder.withCore { core ->
                val machine = core.openMachine(requireNotNull(key))
                if (machine.view().state == OrigamiMachineState.RUNNING) {
                    machine.stop(OrigamiStopKind.FORCE).wait(10_000uL)
                }
                stopped.countDown()
            }
            assertTrue("machine stop timed out", stopped.await(15, TimeUnit.SECONDS))
            context.stopService(Intent(context, SessionService::class.java))
        }
    }

    @Test fun unavailableHardwareDoesNotFallBackAndKeepsSerialAccessible() {
        assumeTrue(InstrumentationRegistry.getArguments().getString("fakeRenderer") == "true")
        assertFalse("test requires a build without the hardware renderer", NativeDisplay.hardwareRendererBuilt())
        val context = ApplicationProvider.getApplicationContext<Context>()
        grantNotifications(context)
        val binder = service.bindService(Intent(context, SessionService::class.java)) as SessionService.LocalBinder
        val created = CountDownLatch(1)
        val name = "Hardware ${System.nanoTime()}"
        var key: String? = null
        binder.withCore { core ->
            val prom = File(context.cacheDir, "hardware-prom.bin").apply { writeBytes(ByteArray(16)) }
            val operation = core.createMachine(OrigamiCreateRequest(name, "fake.1", null, null,
                prom.absolutePath, null, null, null, null))
            assertEquals(OrigamiOperationState.Succeeded, operation.wait(10_000uL))
            key = operation.resultMachine()
            created.countDown()
        }
        assertTrue("machine creation timed out", created.await(10, TimeUnit.SECONDS))
        try {
            setCopyMode(enabled = false)
            compose.onNodeWithTag("machine-list").performScrollToNode(hasText(name))
            compose.onNodeWithText(name).performClick()
            startMachine(requireNotNull(key))
            val unavailable = origamiAndroidError(OrigamiAndroidError.THE_HARDWARE_DISPLAY_IS_UNAVAILABLE)
            compose.waitUntil(10_000) {
                compose.onAllNodesWithText(unavailable).fetchSemanticsNodes().isNotEmpty()
            }
            compose.onNodeWithText(unavailable).assertIsDisplayed()
            compose.onNodeWithText(origamiSettingsLabel(OrigamiSettingsLabel.COPY_DISPLAY_MODE)).assertDoesNotExist()
            try {
                if (compose.onAllNodesWithTag("guest-toolbar-console").fetchSemanticsNodes().isNotEmpty()) {
                    compose.onNodeWithTag("guest-toolbar-console").assertIsDisplayed().assertIsEnabled().performClick()
                } else {
                    compose.onNodeWithText(origamiUiString(OrigamiUiString.SHOW_CONSOLE)).assertIsDisplayed().assertIsEnabled().performClick()
                }
                compose.waitUntil(10_000) {
                    compose.onAllNodesWithTag("serial-terminal", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty()
                }
                compose.onNodeWithTag("serial-terminal", useUnmergedTree = true).assertIsDisplayed()
            } catch (failure: Throwable) {
                logPanelState()
                throw failure
            }
        } finally {
            val done = CountDownLatch(1)
            binder.withCore { core ->
                val machine = core.openMachine(requireNotNull(key))
                if (machine.view().state == OrigamiMachineState.RUNNING) {
                    machine.stop(OrigamiStopKind.FORCE).wait(10_000uL)
                }
                done.countDown()
            }
            assertTrue("machine stop timed out", done.await(15, TimeUnit.SECONDS))
            context.stopService(Intent(context, SessionService::class.java))
        }
    }

    @Test fun queuedScreenRefreshKeepsTheNewConsoleForTheSameMachine() {
        assumeTrue(InstrumentationRegistry.getArguments().getString("fakeRenderer") == "true")
        val context = ApplicationProvider.getApplicationContext<Context>()
        grantNotifications(context)
        val intent = Intent(context, SessionService::class.java)
        val binder = service.bindService(intent) as SessionService.LocalBinder
        val name = "Queued screen ${System.nanoTime()}"
        val prom = File(context.cacheDir, "queued-screen-prom.bin").apply { writeBytes(ByteArray(16)) }
        fun <T> core(action: (OrigamiCore) -> T): T {
            val result = CompletableFuture<Result<T>>()
            binder.withCore(onFailure = { result.complete(Result.failure(it)) }) {
                result.complete(runCatching { action(it) })
            }
            return result.get(10, TimeUnit.SECONDS).getOrThrow()
        }
        val key = core {
            it.createMachine(OrigamiCreateRequest(name, "fake.1", null, null,
                prom.absolutePath, null, null, null, null)).use { operation ->
                assertEquals(OrigamiOperationState.Succeeded, operation.wait(10_000uL))
                requireNotNull(operation.resultMachine())
            }
        }

        fun method(name: String, vararg args: Class<*>) =
            MainActivity::class.java.getDeclaredMethod(name, *args).apply { isAccessible = true }
        val requestSurface = method("requestSurface", String::class.java, OrigamiSurface::class.java)
        val showScreen = method("showScreen", String::class.java)
        val showSerial = method("showSerial", String::class.java, Boolean::class.javaPrimitiveType!!)
        val refresh = method("refresh")
        val serial = MainActivity::class.java.getDeclaredField("serial\$delegate").apply { isAccessible = true }
        fun currentSerial(activity: MainActivity) = (serial.get(activity) as State<*>).value
        fun hasTag(tag: String) = compose.onAllNodesWithTag(tag, useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty()
        fun chooseSurface(surface: OrigamiSurface) = core {
            it.openMachine(key).use { machine -> machine.showSurface(surface) }
        }

        try {
            compose.waitUntil(10_000) { hasTag("machine-list") }
            setCopyMode(enabled = true)
            compose.onNodeWithTag("machine-list").performScrollToNode(hasText(name))
            compose.onNodeWithText(name).performClick()
            startMachine(key)
            compose.waitUntil(45_000) { hasTag("guest-surface") || hasTag("serial-terminal") }
            compose.activityRule.scenario.onActivity { requestSurface.invoke(it, key, OrigamiSurface.CONSOLE) }
            compose.waitUntil(10_000) { hasTag("serial-terminal") && !hasTag("guest-surface") }

            lateinit var retainedConsole: Any
            compose.activityRule.scenario.onActivity { activity ->
                retainedConsole = requireNotNull(currentSerial(activity))
                chooseSurface(OrigamiSurface.SCREEN)
                showScreen.invoke(activity, key)
            }
            compose.waitUntil(10_000) { hasTag("guest-surface") }

            val observed = CompletableFuture<Boolean>()
            compose.activityRule.scenario.onActivity { activity ->
                assertTrue("the Console must still be attached", currentSerial(activity) === retainedConsole)
                refresh.invoke(activity)
                // The binder's serial worker queues the old Screen result before this Console choice.
                chooseSurface(OrigamiSurface.CONSOLE)
                showSerial.invoke(activity, key, true)
                Handler(Looper.getMainLooper()).post {
                    observed.complete(currentSerial(activity) === retainedConsole)
                }
            }
            assertTrue("An old Screen refresh retired the newly chosen Console", observed.get(10, TimeUnit.SECONDS))
            compose.onNodeWithTag("serial-terminal", useUnmergedTree = true).assertIsDisplayed()
        } finally {
            core { it.openMachine(key).use { machine ->
                if (machine.view().state == OrigamiMachineState.RUNNING) {
                    machine.stop(OrigamiStopKind.FORCE).use { operation -> operation.wait(10_000uL) }
                }
            } }
            context.stopService(intent)
        }
    }

    private fun logPanelState() {
        compose.onRoot(useUnmergedTree = true).printToLog("OrigamiPanelTest")
        compose.activityRule.scenario.onActivity { activity ->
            val fields = listOf("consolePanelShown", "serialLoading", "serialKey", "error")
                .associateWith { name ->
                    val state = MainActivity::class.java.getDeclaredField(name + "\$delegate")
                        .apply { isAccessible = true }.get(activity) as androidx.compose.runtime.State<*>
                    state.value
                }
            val pending = MainActivity::class.java.getDeclaredField("serialPendingKey")
                .apply { isAccessible = true }.get(activity)
            android.util.Log.e("OrigamiPanelTest", "panel state: $fields serialPendingKey=$pending")
        }
    }

    private fun logDisplayState() {
        fun find(view: View): FrameSurface? {
            if (view is FrameSurface) return view
            if (view is ViewGroup) for (i in 0 until view.childCount) find(view.getChildAt(i))?.let { return it }
            return null
        }
        compose.activityRule.scenario.onActivity { activity ->
            val surface = find(activity.window.decorView)
            if (surface == null) {
                android.util.Log.e("OrigamiUiTest", "FrameSurface absent")
            } else {
                val fields = listOf("surfaceLive", "viewHandle", "retries", "generation", "copyMode")
                    .associateWith { name -> FrameSurface::class.java.getDeclaredField(name).apply { isAccessible = true }.get(surface) }
                android.util.Log.e("OrigamiUiTest", "FrameSurface $fields holderValid=${surface.holder.surface.isValid} " +
                    "frame=${surface.holder.surfaceFrame} size=${surface.width}x${surface.height}")
            }
        }
        Thread.getAllStackTraces().filterKeys { it.name == "origami-display" }.forEach { (thread, stack) ->
            android.util.Log.e("OrigamiUiTest", "${thread.name} ${thread.state}: ${stack.joinToString(" | ")}")
        }
    }

    private fun grantNotifications(context: Context) {
        if (Build.VERSION.SDK_INT >= 33) {
            InstrumentationRegistry.getInstrumentation().uiAutomation.grantRuntimePermission(
                context.packageName, Manifest.permission.POST_NOTIFICATIONS,
            )
        }
    }

    private fun setCopyMode(enabled: Boolean) {
        compose.onNodeWithContentDescription(origamiLibraryLabel(OrigamiLibraryLabel.MORE_OPTIONS)).performClick()
        compose.onNodeWithText(origamiUiString(OrigamiUiString.PREFERENCES)).performClick()
        val copyMode = compose.onNodeWithText(origamiSettingsLabel(OrigamiSettingsLabel.COPY_DISPLAY_MODE))
        copyMode.performScrollTo().assertIsOff()
        if (enabled) copyMode.performClick().assertIsOn()
        compose.onNodeWithText(origamiUiString(OrigamiUiString.BACK)).performClick()
    }

    private fun startMachine(key: String) {
        val start = compose.onNodeWithTag("machine-start-$key")
        compose.waitUntil(10_000) { compose.onAllNodesWithTag("machine-start-$key").fetchSemanticsNodes().isNotEmpty() }
        start.assertIsEnabled().performClick()
    }
}
