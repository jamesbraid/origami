package fans.irix.origami

import android.Manifest
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.SystemClock
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.view.WindowInsets
import androidx.activity.BackEventCompat
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.SemanticsMatcher
import androidx.compose.ui.test.assert
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onFirst
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToNode
import androidx.test.core.app.ApplicationProvider
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.rule.ServiceTestRule
import java.io.File
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertEquals
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeFalse
import org.junit.Assume.assumeTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.ExternalResource
import uniffi.origami_ffi.*
import uniffi.origami_ffi.OrigamiGuestLabel
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiGuestLabel
import uniffi.origami_ffi.origamiUiString

class PredictiveGuestGestureTest {
    @get:Rule(order = 0) val preferences = object : ExternalResource() {
        override fun before() {
            ApplicationProvider.getApplicationContext<Context>()
                .getSharedPreferences(PreferenceKeys.FILE, Context.MODE_PRIVATE).edit()
                .clear().putBoolean(PreferenceKeys.POWER_NOTE_SEEN, true).commit()
        }
    }
    @get:Rule(order = 1) val service = ServiceTestRule()
    @get:Rule(order = 2) val compose = createAndroidComposeRule<MainActivity>()

    @Test fun systemBackPreviewCancelsWithoutReplacingGuestThenCommits() = exerciseGuestBack(systemGesture = true)

    @Test fun dispatcherBackPreviewCancelsWithoutReplacingGuestThenCommits() = exerciseGuestBack(systemGesture = false)

    private fun exerciseGuestBack(systemGesture: Boolean) {
        assumeFalse("the emulator sends no Back progress for an injected edge swipe: on the phone the gesture inset " +
            "is 0, and on the tablet the surface stays put, with gesture navigation and predictive back on",
            systemGesture && runsOnEmulator())
        assumeTrue(InstrumentationRegistry.getArguments().getString("fakeRenderer") == "true")
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val ui = instrumentation.uiAutomation
        val context = ApplicationProvider.getApplicationContext<Context>()
        if (Build.VERSION.SDK_INT >= 33) ui.grantRuntimePermission(context.packageName, Manifest.permission.POST_NOTIFICATIONS)
        val binder = service.bindService(Intent(context, SessionService::class.java)) as SessionService.LocalBinder
        val created = CountDownLatch(1)
        val name = "Back ${System.nanoTime()}"
        var key: String? = null
        binder.withCore { core ->
            val prom = File(context.cacheDir, "back-prom.bin").apply { writeBytes(ByteArray(16)) }
            val operation = core.createMachine(OrigamiCreateRequest(name, "fake.1", null, null,
                prom.absolutePath, null, null, null, null))
            assertEquals(OrigamiOperationState.Succeeded, operation.wait(10_000uL))
            key = operation.resultMachine()
            created.countDown()
        }
        assertTrue(created.await(10, TimeUnit.SECONDS))
        val machineKey = requireNotNull(key)
        fun find(view: View): FrameSurface? {
            if (view is FrameSurface) return view
            if (view is ViewGroup) for (i in 0 until view.childCount) find(view.getChildAt(i))?.let { return it }
            return null
        }
        var heldDown: Long? = null
        var heldY = 0f
        fun motion(down: Long, action: Int, x: Float, y: Float) {
            val event = MotionEvent.obtain(down, SystemClock.uptimeMillis(), action, x, y, 0)
            event.source = InputDevice.SOURCE_TOUCHSCREEN
            try {
                assertTrue("system input injection failed", ui.injectInputEvent(event, true))
                if (action == MotionEvent.ACTION_DOWN) { heldDown = down; heldY = y }
                if (action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_CANCEL) heldDown = null
            } finally { event.recycle() }
        }
        try {
            awaitMachineInLibrary(machineKey)
            compose.onNodeWithTag("machine-list").performScrollToNode(hasText(name))
            compose.onAllNodesWithText(name).onFirst().performClick()
            compose.waitUntil(10_000) { compose.onAllNodesWithTag("machine-start-$machineKey").fetchSemanticsNodes().isNotEmpty() }
            compose.onNodeWithTag("machine-start-$machineKey").performClick()
            compose.waitUntil(60_000) {
                compose.onAllNodesWithTag("guest-surface", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty() ||
                    compose.onAllNodesWithText(origamiUiString(OrigamiUiString.SHOW_SCREEN)).fetchSemanticsNodes().isNotEmpty()
            }
            if (compose.onAllNodesWithTag("guest-surface", useUnmergedTree = true).fetchSemanticsNodes().isEmpty()) {
                compose.showScreenIfOffered()
            }
            val ready = origamiGuestLabel(OrigamiGuestLabel.SCREEN_READY)
            compose.waitUntil(10_000) {
                compose.onAllNodesWithTag("guest-surface", useUnmergedTree = true).fetchSemanticsNodes().any {
                    it.config.getOrNull(SemanticsProperties.StateDescription) == ready
                }
            }
            compose.onNodeWithTag("guest-surface", useUnmergedTree = true).assertIsDisplayed()
                .assert(SemanticsMatcher.expectValue(SemanticsProperties.StateDescription, ready))
            compose.waitUntil(10_000) {
                if (compose.activity.hasWindowFocus()) true else {
                    val root = ui.rootInActiveWindow
                    if (root?.findAccessibilityNodeInfosByText("Viewing full screen")?.isNotEmpty() == true) {
                        root.findAccessibilityNodeInfosByText("Got it").firstOrNull()?.performAction(
                            android.view.accessibility.AccessibilityNodeInfo.ACTION_CLICK,
                        )
                    }
                    false
                }
            }
            compose.activityRule.scenario.onActivity { activity ->
                assertTrue("fullscreen shortcut was not consumed", activity.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_F11)))
                assertTrue(activity.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_UP, KeyEvent.KEYCODE_F11)))
                activity.onBackPressedDispatcher.onBackPressed()
            }
            awaitMachineInLibrary(machineKey)
            compose.onNodeWithTag("machine-list").performScrollToNode(hasText(name))
            compose.onAllNodesWithText(name).onFirst().performClick()
            compose.waitUntil(10_000) {
                compose.onAllNodesWithTag("guest-surface", useUnmergedTree = true).fetchSemanticsNodes().any {
                    it.config.getOrNull(SemanticsProperties.StateDescription) == ready
                }
            }
            var surface: FrameSurface? = null
            var originalX = 0
            var screenWidth = 0
            var screenHeight = 0
            compose.activityRule.scenario.onActivity { activity ->
                val root = activity.window.decorView
                val insets = requireNotNull(root.rootWindowInsets).getInsets(WindowInsets.Type.systemGestures())
                if (systemGesture) assertTrue("system Back gesture inset absent", insets.left > 0)
                screenWidth = root.width
                screenHeight = root.height
                surface = requireNotNull(find(root))
                val position = IntArray(2)
                surface!!.getLocationOnScreen(position)
                originalX = position[0]
            }
            val y = screenHeight * 0.35f
            val down = SystemClock.uptimeMillis()
            val progress = BackEventCompat(1f, y, 0.6f, BackEventCompat.EDGE_LEFT)
            if (systemGesture) {
                motion(down, MotionEvent.ACTION_DOWN, 1f, y)
                for (x in 20..180 step 20) { SystemClock.sleep(30); motion(down, MotionEvent.ACTION_MOVE, x.toFloat(), y) }
            } else {
                compose.activityRule.scenario.onActivity { it.onBackPressedDispatcher.dispatchOnBackStarted(progress) }
                compose.activityRule.scenario.onActivity { it.onBackPressedDispatcher.dispatchOnBackProgressed(progress) }
            }
            SystemClock.sleep(300)
            var movedX = 0
            compose.activityRule.scenario.onActivity { activity ->
                assertSame(surface, find(activity.window.decorView))
                assertTrue(requireNotNull(surface).isAttachedToWindow && surface!!.holder.surface.isValid)
                val position = IntArray(2)
                surface!!.getLocationOnScreen(position)
                movedX = position[0]
            }
            val directory = File(requireNotNull(context.getExternalFilesDir(null)), "predictive-back-captures").apply { mkdirs() }
            val screenshot = requireNotNull(ui.takeScreenshot())
            try { screenshot.writePng(File(directory, if (systemGesture) "guest-preview-system.png" else "guest-preview-dispatcher.png")) }
            finally { screenshot.recycle() }
            assertTrue("native guest surface did not move with Back progress: $originalX to $movedX", movedX > originalX)
            if (systemGesture) {
                for (x in 160 downTo 0 step 20) { SystemClock.sleep(30); motion(down, MotionEvent.ACTION_MOVE, x.toFloat(), y) }
                motion(down, MotionEvent.ACTION_UP, 0f, y)
            } else {
                compose.activityRule.scenario.onActivity { it.onBackPressedDispatcher.dispatchOnBackCancelled() }
            }
            compose.waitUntil(10_000) { compose.onAllNodesWithTag("guest-surface", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty() }
            compose.activityRule.scenario.onActivity { activity ->
                assertSame(surface, find(activity.window.decorView))
                assertTrue(surface!!.isAttachedToWindow && surface!!.holder.surface.isValid)
                val focused = surface!!.requestFocus()
                val down = surface!!.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_A))
                val up = surface!!.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_UP, KeyEvent.KEYCODE_A))
                assertTrue("guest key dispatch failed: windowFocus=${activity.hasWindowFocus()} " +
                    "surfaceFocus=$focused down=$down up=$up", down && up)
            }
            val inputDeadline = SystemClock.uptimeMillis() + 10_000
            var downSeen = false
            var upSeen = false
            var stateAfterCancel: OrigamiMachineState? = null
            while (!(downSeen && upSeen) && SystemClock.uptimeMillis() < inputDeadline) {
                val checked = CountDownLatch(1)
                binder.withCore { core ->
                    val input = core.javaClass.getMethod("fakeInput", String::class.java).invoke(core, machineKey) as List<*>
                    downSeen = input.any { it.toString().contains("key: A, down: true") }
                    upSeen = input.any { it.toString().contains("key: A, down: false") }
                    stateAfterCancel = core.openMachine(machineKey).use { it.view().state }
                    checked.countDown()
                }
                assertTrue("guest input check timed out", checked.await(2, TimeUnit.SECONDS))
                if (!(downSeen && upSeen)) Thread.sleep(50)
            }
            assertTrue("guest key press or release was lost after cancellation: down=$downSeen up=$upSeen", downSeen && upSeen)
            assertEquals(OrigamiMachineState.RUNNING, stateAfterCancel)
            if (systemGesture) {
                val commit = SystemClock.uptimeMillis()
                motion(commit, MotionEvent.ACTION_DOWN, 1f, y)
                for (x in 20..(screenWidth * 3 / 4) step 20) { SystemClock.sleep(10); motion(commit, MotionEvent.ACTION_MOVE, x.toFloat(), y) }
                motion(commit, MotionEvent.ACTION_UP, screenWidth * 0.75f, y)
            } else {
                compose.activityRule.scenario.onActivity { it.onBackPressedDispatcher.dispatchOnBackStarted(progress) }
                compose.activityRule.scenario.onActivity { it.onBackPressedDispatcher.dispatchOnBackProgressed(progress) }
                compose.activityRule.scenario.onActivity { it.onBackPressedDispatcher.onBackPressed() }
            }
            compose.waitUntil(10_000) { compose.onAllNodesWithTag("machine-list").fetchSemanticsNodes().isNotEmpty() }
            val running = CountDownLatch(1)
            var stateAfterBack: OrigamiMachineState? = null
            binder.withCore { core ->
                stateAfterBack = core.openMachine(machineKey).use { it.view().state }
                running.countDown()
            }
            assertTrue(running.await(10, TimeUnit.SECONDS))
            assertEquals(OrigamiMachineState.RUNNING, stateAfterBack)
            compose.onNodeWithTag("machine-list").performScrollToNode(hasText(name))
            compose.onAllNodesWithText(name).onFirst().performClick()
            compose.waitUntil(10_000) { compose.onAllNodesWithTag("guest-toolbar-console").fetchSemanticsNodes().isNotEmpty() }
            compose.onNodeWithTag("guest-toolbar-console").performClick()
            compose.waitUntil(10_000) { compose.onAllNodesWithTag("serial-terminal", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty() }
            compose.activityRule.scenario.onActivity { it.onBackPressedDispatcher.onBackPressed() }
            compose.waitUntil(10_000) { compose.onAllNodesWithTag("machine-list").fetchSemanticsNodes().isNotEmpty() }
        } finally {
            heldDown?.let { motion(it, MotionEvent.ACTION_CANCEL, 0f, heldY) }
            val stopped = CountDownLatch(1)
            binder.withCore { core ->
                val machine = core.openMachine(machineKey)
                if (machine.view().state == OrigamiMachineState.RUNNING) machine.stop(OrigamiStopKind.FORCE).wait(10_000uL)
                machine.close()
                stopped.countDown()
            }
            assertTrue(stopped.await(15, TimeUnit.SECONDS))
            context.stopService(Intent(context, SessionService::class.java))
        }
    }

    @Test fun phoneConsoleBackReturnsToLibrary() {
        assumeTrue(InstrumentationRegistry.getArguments().getString("fakeRenderer") == "true")
        val context = ApplicationProvider.getApplicationContext<Context>()
        val ui = InstrumentationRegistry.getInstrumentation().uiAutomation
        if (Build.VERSION.SDK_INT >= 33) ui.grantRuntimePermission(context.packageName, Manifest.permission.POST_NOTIFICATIONS)
        val binder = service.bindService(Intent(context, SessionService::class.java)) as SessionService.LocalBinder
        val created = CountDownLatch(1)
        val name = "Console Back ${System.nanoTime()}"
        var key: String? = null
        binder.withCore { core ->
            val prom = File(context.cacheDir, "console-back-prom.bin").apply { writeBytes(ByteArray(16)) }
            val operation = core.createMachine(OrigamiCreateRequest(name, "fake.1", null, null,
                prom.absolutePath, null, null, null, null))
            assertEquals(OrigamiOperationState.Succeeded, operation.wait(10_000uL))
            key = operation.resultMachine()
            created.countDown()
        }
        assertTrue(created.await(10, TimeUnit.SECONDS))
        val machineKey = requireNotNull(key)
        try {
            awaitMachineInLibrary(machineKey)
            compose.onNodeWithTag("machine-list").performScrollToNode(hasText(name))
            compose.onAllNodesWithText(name).onFirst().performClick()
            compose.waitUntil(10_000) { compose.onAllNodesWithTag("machine-start-$machineKey").fetchSemanticsNodes().isNotEmpty() }
            compose.onNodeWithTag("machine-start-$machineKey").performClick()
            compose.waitUntil(60_000) {
                compose.onAllNodesWithTag("guest-surface", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty() ||
                    compose.onAllNodesWithText(origamiUiString(OrigamiUiString.SHOW_SCREEN)).fetchSemanticsNodes().isNotEmpty()
            }
            if (compose.onAllNodesWithTag("guest-surface", useUnmergedTree = true).fetchSemanticsNodes().isEmpty()) {
                compose.showScreenIfOffered()
            }
            compose.waitUntil(10_000) { compose.onAllNodesWithTag("guest-toolbar-console").fetchSemanticsNodes().isNotEmpty() }
            compose.onNodeWithTag("guest-toolbar-console").assertIsDisplayed().assertIsEnabled().performClick()
            compose.waitUntil(10_000) { compose.onAllNodesWithTag("serial-terminal", useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty() }
            compose.activityRule.scenario.onActivity { it.onBackPressedDispatcher.onBackPressed() }
            compose.waitUntil(10_000) { compose.onAllNodesWithTag("machine-list").fetchSemanticsNodes().isNotEmpty() }
            val checked = CountDownLatch(1)
            var state: OrigamiMachineState? = null
            binder.withCore { core ->
                state = core.openMachine(machineKey).use { it.view().state }
                checked.countDown()
            }
            assertTrue(checked.await(10, TimeUnit.SECONDS))
            assertEquals(OrigamiMachineState.RUNNING, state)
        } finally {
            val stopped = CountDownLatch(1)
            binder.withCore { core ->
                val machine = core.openMachine(machineKey)
                if (machine.view().state == OrigamiMachineState.RUNNING) machine.stop(OrigamiStopKind.FORCE).wait(10_000uL)
                machine.close()
                stopped.countDown()
            }
            assertTrue(stopped.await(15, TimeUnit.SECONDS))
            context.stopService(Intent(context, SessionService::class.java))
        }
    }

    private fun awaitMachineInLibrary(key: String) {
        compose.waitUntil(10_000) {
            var present = false
            compose.activityRule.scenario.onActivity { activity ->
                @Suppress("UNCHECKED_CAST")
                val state = MainActivity::class.java.getDeclaredField("machines\$delegate")
                    .apply { isAccessible = true }.get(activity) as androidx.compose.runtime.State<List<OrigamiMachineSummary>>
                present = state.value.any { it.key == key }
            }
            present && compose.onAllNodesWithTag("machine-list").fetchSemanticsNodes().isNotEmpty()
        }
    }
}

private fun runsOnEmulator() = Build.HARDWARE == "ranchu" || Build.HARDWARE == "goldfish"
