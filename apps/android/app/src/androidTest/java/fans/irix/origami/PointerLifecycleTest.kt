package fans.irix.origami

import android.Manifest
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.SystemClock
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.SurfaceHolder
import android.view.View
import android.view.ViewGroup
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.semantics.getOrNull
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollToNode
import androidx.test.core.app.ApplicationProvider
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.rule.ServiceTestRule
import java.io.File
import java.util.concurrent.CompletableFuture
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.ExternalResource
import uniffi.origami_ffi.*
import uniffi.origami_ffi.OrigamiGuestLabel
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiGuestLabel
import uniffi.origami_ffi.origamiUiString

class PointerLifecycleTest {
    @get:Rule(order = 0) val preferences = object : ExternalResource() {
        private val keys = listOf(PreferenceKeys.COPY_MODE, PreferenceKeys.POWER_NOTE_SEEN, PreferenceKeys.TOUCH_MODE, PreferenceKeys.MOUSE_MODE)
        private var original = emptyMap<String, Any?>()
        override fun before() {
            val prefs = ApplicationProvider.getApplicationContext<Context>()
                .getSharedPreferences(PreferenceKeys.FILE, Context.MODE_PRIVATE)
            original = keys.associateWith { prefs.all[it] }
            prefs.edit().putBoolean(PreferenceKeys.COPY_MODE, true).putBoolean(PreferenceKeys.POWER_NOTE_SEEN, true)
                .putString(PreferenceKeys.TOUCH_MODE, AndroidTouchMode.TRACKPAD.name)
                .putString(PreferenceKeys.MOUSE_MODE, AndroidMouseMode.FOLLOW.name).commit()
        }
        override fun after() {
            val prefs = ApplicationProvider.getApplicationContext<Context>()
                .getSharedPreferences(PreferenceKeys.FILE, Context.MODE_PRIVATE)
            val editor = prefs.edit()
            original.forEach { (key, value) ->
                when (value) {
                    is Boolean -> editor.putBoolean(key, value)
                    is String -> editor.putString(key, value)
                    null -> editor.remove(key)
                    else -> error("Unexpected preference type for $key")
                }
            }
            editor.commit()
        }
    }
    @get:Rule(order = 1) val service = ServiceTestRule()
    @get:Rule(order = 2) val compose = createAndroidComposeRule<MainActivity>()

    @Test fun pointerSurvivesSurfaceRecreationAndConsoleHandoff() {
        assumeTrue(InstrumentationRegistry.getArguments().getString("fakeRenderer") == "true")
        val context = ApplicationProvider.getApplicationContext<Context>()
        if (Build.VERSION.SDK_INT >= 33) InstrumentationRegistry.getInstrumentation().uiAutomation
            .grantRuntimePermission(context.packageName, Manifest.permission.POST_NOTIFICATIONS)
        val intent = Intent(context, SessionService::class.java)
        val binder = service.bindService(intent) as SessionService.LocalBinder
        fun <T> core(action: (OrigamiCore) -> T): T {
            val result = CompletableFuture<Result<T>>()
            binder.withCore(onFailure = { result.complete(Result.failure(it)) }) {
                result.complete(runCatching { action(it) })
            }
            return result.get(10, TimeUnit.SECONDS).getOrThrow()
        }
        val name = "Pointer ${System.nanoTime()}"
        val prom = File.createTempFile("pointer-prom-", ".bin", context.cacheDir).apply { writeBytes(ByteArray(16)) }
        val key = try { core {
            it.createMachine(OrigamiCreateRequest(name, "fake.1", null, null,
                prom.absolutePath, null, null, null, null)).use { operation ->
                assertEquals(OrigamiOperationState.Succeeded, operation.wait(10_000uL))
                requireNotNull(operation.resultMachine())
            }
        } } catch (failure: Throwable) {
            prom.delete()
            throw failure
        }
        fun hasTag(tag: String) = compose.onAllNodesWithTag(tag, useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty()
        fun find(view: View): FrameSurface? {
            if (view is FrameSurface) return view
            if (view is ViewGroup) for (i in 0 until view.childCount) find(view.getChildAt(i))?.let { return it }
            return null
        }
        fun events() = core {
            @Suppress("UNCHECKED_CAST")
            (it.javaClass.getMethod("fakeInput", String::class.java).invoke(it, key) as List<String>)
        }
        fun facts(): String {
            var result = "surface missing"
            compose.activityRule.scenario.onActivity { activity ->
                val surface = find(activity.window.decorView)
                if (surface != null) {
                    fun field(name: String) = FrameSurface::class.java.getDeclaredField(name)
                        .apply { isAccessible = true }.get(surface)
                    val input = surface.guestInput
                    result = "windowFocus=${activity.hasWindowFocus()} viewFocus=${surface.hasFocus()} " +
                        "attached=${surface.isAttachedToWindow} valid=${surface.holder.surface.isValid} " +
                        "size=${surface.width}x${surface.height} guest=${input?.guestWidth}x${input?.guestHeight} " +
                        "generation=${field("generation")} live=${field("surfaceLive")} " +
                        "presented=${field("hasPresented")} picture=${field("presentedPicture")} " +
                        "point=${surface.picturePoint(surface.width / 2f, surface.height / 2f)} " +
                        "current=${input != null && ScreenInputHandoff.accepts(key, input)}"
                }
            }
            return result
        }
        fun waitForPicture(stage: String) {
            try {
                compose.waitUntil(10_000) {
                    var mapped = false
                    compose.activityRule.scenario.onActivity { activity ->
                        val surface = find(activity.window.decorView)
                        mapped = surface != null && surface.picturePoint(surface.width / 2f, surface.height / 2f) != null
                    }
                    hasTag("guest-surface") && mapped && compose.onAllNodesWithTag("guest-surface", useUnmergedTree = true)
                        .fetchSemanticsNodes().any { it.config.getOrNull(SemanticsProperties.StateDescription) == origamiGuestLabel(OrigamiGuestLabel.SCREEN_READY) }
                }
            } catch (failure: Throwable) {
                throw AssertionError("$stage: picture not ready: ${facts()}", failure)
            }
        }
        fun exercise(stage: String) {
            waitForPicture(stage)
            val baseline = events().size
            var dispatch = ""
            var point: Pair<Int, Int>? = null
            var center: Pair<Int, Int>? = null
            compose.activityRule.scenario.onActivity { activity ->
                val surface = requireNotNull(find(activity.window.decorView))
                val x = surface.width / 2f
                val y = surface.height / 2f
                point = surface.picturePoint(x, y)
                val input = requireNotNull(surface.guestInput)
                center = input.guestWidth / 2 to input.guestHeight / 2
                val downTime = SystemClock.uptimeMillis()
                fun motion(source: Int, action: Int, px: Float, py: Float, time: Long): Boolean {
                    val event = MotionEvent.obtain(downTime, time, action, px, py, 0)
                    event.source = source
                    return try { surface.dispatchTouchEvent(event) } finally { event.recycle() }
                }
                val focus = surface.requestFocus()
                val touchDown = motion(InputDevice.SOURCE_TOUCHSCREEN, MotionEvent.ACTION_DOWN, x, y, downTime)
                val touchMove = motion(InputDevice.SOURCE_TOUCHSCREEN, MotionEvent.ACTION_MOVE, x + 30f, y, downTime + 50)
                val touchUp = motion(InputDevice.SOURCE_TOUCHSCREEN, MotionEvent.ACTION_UP, x + 30f, y, downTime + 100)
                val mouseDown = motion(InputDevice.SOURCE_MOUSE, MotionEvent.ACTION_DOWN, x, y, downTime + 150)
                val mouseUp = motion(InputDevice.SOURCE_MOUSE, MotionEvent.ACTION_UP, x, y, downTime + 200)
                val keyDown = surface.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_A))
                val keyUp = surface.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_UP, KeyEvent.KEYCODE_A))
                dispatch = "focus=$focus touch=$touchDown/$touchMove/$touchUp mouse=$mouseDown/$mouseUp key=$keyDown/$keyUp"
            }
            val mapped = requireNotNull(point)
            val expectedCenter = requireNotNull(center)
            assertTrue("$stage: center mapping $mapped expected near $expectedCenter; ${facts()}",
                kotlin.math.abs(mapped.first - expectedCenter.first) <= 1 &&
                    kotlin.math.abs(mapped.second - expectedCenter.second) <= 1)
            val move = Regex("PointerMove \\{ dx: (-?\\d+), dy: -?\\d+ \\}")
            val position = Regex("PointerAt \\{ head: 0, x: (-?\\d+), y: (-?\\d+) \\}")
            val expected: List<(String) -> Boolean> = listOf(
                { event -> move.matchEntire(event)?.groupValues?.get(1)?.toInt()?.let { it != 0 } == true },
                { event -> position.matchEntire(event)?.let {
                    kotlin.math.abs(it.groupValues[1].toInt() - expectedCenter.first) <= 1 &&
                        kotlin.math.abs(it.groupValues[2].toInt() - expectedCenter.second) <= 1
                } == true },
                { it == "Button { button: Left, down: true }" },
                { it == "Button { button: Left, down: false }" },
                { it == "Key { key: A, down: true }" },
                { it == "Key { key: A, down: false }" },
            )
            fun complete(received: List<String>): Boolean {
                var next = 0
                received.forEach { event ->
                    if (next < expected.size && expected[next](event)) next++
                }
                return next == expected.size
            }
            var received = emptyList<String>()
            val deadline = SystemClock.uptimeMillis() + 10_000
            while (SystemClock.uptimeMillis() < deadline) {
                received = events().drop(baseline)
                if (complete(received)) break
                Thread.sleep(50)
            }
            assertTrue("$stage: $dispatch; ${facts()}; events=$received", complete(received))
        }
        try {
            compose.waitUntil(10_000) { hasTag("machine-list") }
            compose.onNodeWithTag("machine-list").performScrollToNode(hasText(name))
            compose.onNodeWithText(name).performClick()
            compose.waitUntil(10_000) { hasTag("machine-start-$key") }
            compose.onNodeWithTag("machine-start-$key").performClick()
            compose.waitUntil(60_000) {
                hasTag("guest-surface") || compose.onAllNodesWithText(origamiUiString(OrigamiUiString.SHOW_SCREEN)).fetchSemanticsNodes().isNotEmpty()
            }
            if (!hasTag("guest-surface")) compose.showScreenIfOffered()
            exercise("initial")
            val destroyed = CountDownLatch(1)
            lateinit var surface: FrameSurface
            val callback = object : SurfaceHolder.Callback {
                override fun surfaceCreated(holder: SurfaceHolder) = Unit
                override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) = Unit
                override fun surfaceDestroyed(holder: SurfaceHolder) { destroyed.countDown() }
            }
            compose.activityRule.scenario.onActivity { activity ->
                surface = requireNotNull(find(activity.window.decorView))
                surface.holder.addCallback(callback)
                surface.visibility = View.INVISIBLE
            }
            assertTrue("surface destruction timed out: ${facts()}", destroyed.await(10, TimeUnit.SECONDS))
            compose.activityRule.scenario.onActivity {
                surface.holder.removeCallback(callback)
                surface.visibility = View.VISIBLE
            }
            exercise("surface recreation")
            compose.activityRule.scenario.recreate()
            exercise("activity recreation")
            val requestSurface = MainActivity::class.java.getDeclaredMethod("requestSurface", String::class.java, OrigamiSurface::class.java)
                .apply { isAccessible = true }
            compose.activityRule.scenario.onActivity { requestSurface.invoke(it, key, OrigamiSurface.CONSOLE) }
            compose.waitUntil(10_000) { hasTag("serial-terminal") && !hasTag("guest-surface") }
            compose.activityRule.scenario.onActivity { requestSurface.invoke(it, key, OrigamiSurface.SCREEN) }
            exercise("console to screen")
        } finally {
            try {
                core { it.openMachine(key).use { machine ->
                    if (machine.view().state == OrigamiMachineState.RUNNING) {
                        machine.stop(OrigamiStopKind.FORCE).use { operation -> operation.wait(10_000uL) }
                    }
                }; it.removeMachine(key) }
            } finally {
                prom.delete()
                context.stopService(intent)
            }
        }
    }
}
