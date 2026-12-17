package fans.irix.origami

import android.content.ClipData
import android.content.ClipboardManager
import android.os.SystemClock
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.Surface
import android.view.View
import android.view.ViewGroup
import androidx.compose.runtime.SideEffect
import androidx.compose.ui.platform.LocalView
import androidx.test.platform.app.InstrumentationRegistry
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.isFocused
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performScrollToIndex
import androidx.compose.ui.test.isDialog
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.onNodeWithContentDescription
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performScrollTo
import org.junit.Assert.assertEquals
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import uniffi.origami_ffi.OrigamiComponent
import uniffi.origami_ffi.origamiAppVersion
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiUiString
import uniffi.origami_ffi.OrigamiLibraryLabel
import uniffi.origami_ffi.origamiLibraryLabel

class AndroidAboutTest {
    @get:Rule val compose = createComposeRule()

    private class SceneCubeRenderer : CubeRenderer {
        val aboutAttaches = java.util.concurrent.atomic.AtomicInteger()
        val steps = java.util.concurrent.atomic.AtomicInteger()
        val selected = java.util.concurrent.CopyOnWriteArrayList<Int>()
        val presents = java.util.concurrent.atomic.AtomicInteger()
        val scene = java.util.concurrent.atomic.AtomicInteger(-1)
        override fun attach(surface: Surface, width: Int, height: Int, density: Double, chassis: Int) = 1L
        override fun attachAbout(surface: Surface, width: Int, height: Int, density: Double, scene: Int): Long {
            aboutAttaches.incrementAndGet()
            this.scene.set(scene)
            return 1L
        }
        override fun resize(handle: Long, width: Int, height: Int, density: Double) = 0
        override fun present(handle: Long): Int { presents.incrementAndGet(); return 1 }
        override fun selectScene(handle: Long, scene: Int): Int {
            // The scene is stored before the count rises, so a reader that sees the step sees its scene.
            this.scene.set(scene)
            selected.add(scene)
            steps.incrementAndGet()
            return 0
        }
        override fun detach(handle: Long) = Unit
    }

    private class FailedCubeRenderer : CubeRenderer {
        override fun attach(surface: Surface, width: Int, height: Int, density: Double, chassis: Int) = 0L
        override fun attachAbout(surface: Surface, width: Int, height: Int, density: Double, scene: Int) = 0L
        override fun resize(handle: Long, width: Int, height: Int, density: Double) = -1
        override fun present(handle: Long) = -1
        override fun selectScene(handle: Long, scene: Int) = -1
        override fun detach(handle: Long) = Unit
    }

    private fun findNativeCube(view: View): NativeCubeSurface? {
        if (view is NativeCubeSurface) return view
        if (view is ViewGroup) {
            for (index in 0 until view.childCount) {
                findNativeCube(view.getChildAt(index))?.let { return it }
            }
        }
        return null
    }

    @Test fun aboutWaitsForTheNativeSceneCubeToPresent() {
        compose.setContent { AndroidAbout(expanded = false, onBack = {}) }
        compose.waitUntil(20_000) {
            compose.onAllNodesWithTag("about-cube-presented").fetchSemanticsNodes().isNotEmpty()
        }
    }

    @Test fun failedNativeAboutAttachKeepsTheScenePhotoAndStaticCube() {
        compose.setContent {
            AndroidAbout(expanded = false, onBack = {}, cubeRenderer = { FailedCubeRenderer() })
        }
        compose.waitUntil(20_000) {
            compose.onAllNodesWithTag("about-cube-fallback-photo").fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNodeWithTag("about-cube-fallback-photo").assertIsDisplayed()
        compose.onNodeWithTag("about-cube-static-fallback").assertIsDisplayed()
        compose.onNodeWithTag("about-cube-presented").assertDoesNotExist()
    }

    @Test fun fallbackPhotoStepsOncePerShiftClickAndNotOnTouch() {
        val manifest = InstrumentationRegistry.getInstrumentation().targetContext.assets
            .open("identity/scenes/scenes.json").bufferedReader().use { JSONObject(it.readText()) }
        val credits = manifest.getJSONArray("scenes").let { scenes ->
            (0 until scenes.length()).associate { scenes.getJSONObject(it).getString("id") to scenes.getJSONObject(it).getString("credit") }
        }
        val order = manifest.getJSONObject("about").getJSONArray("order").let { ids -> (0 until ids.length()).map(ids::getString) }
        var view: View? = null
        compose.setContent {
            val currentView = LocalView.current
            SideEffect { view = currentView }
            AndroidAbout(expanded = false, onBack = {}, cubeRenderer = { FailedCubeRenderer() })
        }
        compose.waitUntil(20_000) {
            view?.hasWindowFocus() == true &&
                compose.onAllNodesWithTag("about-cube-fallback-photo").fetchSemanticsNodes().isNotEmpty()
        }
        // The About page shows no scene name, so read the photo credit from the acknowledgements.
        fun shownScene(): String {
            compose.onNodeWithText(origamiUiString(OrigamiUiString.ACKNOWLEDGEMENTS)).performScrollTo().performClick()
            val shown = credits.entries.single { compose.onAllNodesWithText(it.value).fetchSemanticsNodes().isNotEmpty() }.key
            compose.onNodeWithContentDescription(origamiUiString(OrigamiUiString.BACK)).performClick()
            compose.onNodeWithTag("about-cube-fallback-photo").assertIsDisplayed()
            return shown
        }
        val first = shownScene()

        val band = compose.onNodeWithTag("about-scene-band").fetchSemanticsNode()
        val x = band.positionOnScreen.x + band.size.width / 2f
        val y = band.positionOnScreen.y + band.size.height / 2f
        val ui = InstrumentationRegistry.getInstrumentation().uiAutomation
        fun shiftTap(toolType: Int, source: Int) {
            val downTime = SystemClock.uptimeMillis()
            for (action in listOf(MotionEvent.ACTION_DOWN, MotionEvent.ACTION_UP)) {
                val properties = MotionEvent.PointerProperties().apply { id = 0; this.toolType = toolType }
                val coordinates = MotionEvent.PointerCoords().apply { this.x = x; this.y = y; pressure = 1f; size = 1f }
                val buttons = if (action == MotionEvent.ACTION_DOWN && source == InputDevice.SOURCE_MOUSE) MotionEvent.BUTTON_PRIMARY else 0
                val event = MotionEvent.obtain(downTime, SystemClock.uptimeMillis(), action, 1, arrayOf(properties), arrayOf(coordinates),
                    KeyEvent.META_SHIFT_ON, buttons, 1f, 1f, 0, 0, source, 0)
                try {
                    assertTrue("shift-tap injection failed", ui.injectInputEvent(event, true))
                } finally {
                    event.recycle()
                }
            }
        }
        shiftTap(MotionEvent.TOOL_TYPE_FINGER, InputDevice.SOURCE_TOUCHSCREEN)
        shiftTap(MotionEvent.TOOL_TYPE_MOUSE, InputDevice.SOURCE_MOUSE)
        compose.waitForIdle()
        assertEquals("one step from $first", order[(order.indexOf(first) + 1) % order.size], shownScene())
    }

    @Test fun keyboardRightAndShiftClickStepTheNativeAboutScene() {
        val renderer = SceneCubeRenderer()
        var view: View? = null
        compose.setContent {
            val currentView = LocalView.current
            SideEffect { view = currentView }
            AndroidAbout(expanded = false, onBack = {}, cubeRenderer = { renderer })
        }
        compose.waitUntil(20_000) {
            renderer.aboutAttaches.get() == 1 && renderer.presents.get() > 0
        }
        // Send the key once, when Compose has a focused node to receive it.
        compose.waitUntil(10_000) {
            view?.hasWindowFocus() == true &&
                compose.onAllNodes(isFocused()).fetchSemanticsNodes().isNotEmpty()
        }
        InstrumentationRegistry.getInstrumentation().sendKeyDownUpSync(KeyEvent.KEYCODE_DPAD_RIGHT)
        compose.waitUntil(10_000) { renderer.steps.get() > 0 }
        compose.waitForIdle()
        val keyboardScene = renderer.scene.get()

        val location = IntArray(2)
        val nativeCube = requireNotNull(findNativeCube(view!!.rootView))
        nativeCube.getLocationOnScreen(location)
        val x = location[0] + nativeCube.width / 2f
        val y = location[1] + nativeCube.height / 2f
        val downTime = SystemClock.uptimeMillis()
        val ui = InstrumentationRegistry.getInstrumentation().uiAutomation
        fun mouse(action: Int) {
            val properties = MotionEvent.PointerProperties().apply {
                id = 0
                toolType = MotionEvent.TOOL_TYPE_MOUSE
            }
            val coordinates = MotionEvent.PointerCoords().apply {
                this.x = x
                this.y = y
                pressure = 1f
                size = 1f
            }
            val event = MotionEvent.obtain(
                downTime,
                SystemClock.uptimeMillis(),
                action,
                1,
                arrayOf(properties),
                arrayOf(coordinates),
                KeyEvent.META_SHIFT_ON,
                if (action == MotionEvent.ACTION_DOWN) MotionEvent.BUTTON_PRIMARY else 0,
                1f,
                1f,
                0,
                0,
                InputDevice.SOURCE_MOUSE,
                0,
            )
            try {
                assertTrue("shift-click injection failed", ui.injectInputEvent(event, true))
            } finally {
                event.recycle()
            }
        }
        mouse(MotionEvent.ACTION_DOWN)
        mouse(MotionEvent.ACTION_UP)
        compose.waitUntil(10_000) { renderer.scene.get() != keyboardScene }
        compose.waitForIdle()
        assertTrue("Shift-click did not advance from the keyboard-selected scene", renderer.scene.get() != keyboardScene)
        assertEquals("one scene selection per input", listOf(keyboardScene, renderer.scene.get()), renderer.selected.toList())
        assertEquals(1, renderer.aboutAttaches.get())
    }

    @Test fun versionRowsAndCopyUseCoreValues() {
        val parts = listOf(
            OrigamiComponent("app", "Origami", origamiAppVersion(), null, null),
            OrigamiComponent("qemu", "QEMU", "fixture-qemu", null, null),
            OrigamiComponent("iris", "Iris", "fixture-iris", null, null),
            OrigamiComponent("instigator", "Instigator", null, null, null),
        )
        val report = "fixture report\n"
        var view: View? = null
        compose.setContent {
            val currentView = LocalView.current
            SideEffect { view = currentView }
            AndroidAbout(expanded = false, onBack = {}, onVersions = { complete -> complete(parts, report) })
        }
        compose.onNodeWithText("fixture-qemu").performScrollTo().assertIsDisplayed()
        compose.onNodeWithText("fixture-iris").performScrollTo().assertIsDisplayed()
        compose.onNode(hasText("Instigator") and hasText(origamiLibraryLabel(OrigamiLibraryLabel.NOT_FOUND)))
            .performScrollTo().assertIsDisplayed()
        val clipboard = InstrumentationRegistry.getInstrumentation().targetContext.getSystemService(ClipboardManager::class.java)
        compose.waitUntil(10_000) { view?.hasWindowFocus() == true }
        compose.onNodeWithText("fixture-qemu").performScrollTo().performClick()
        assertEquals(report, clipboard.primaryClip?.getItemAt(0)?.text?.toString())
        clipboard.setPrimaryClip(ClipData.newPlainText("", "different"))
        compose.onNodeWithText(origamiUiString(OrigamiUiString.COPY_VERSION_INFORMATION)).performScrollTo().performClick()
        assertEquals(report, clipboard.primaryClip?.getItemAt(0)?.text?.toString())
    }

    @Test fun phoneLicencesReturnsToAboutBeforeLeaving() {
        var exits = 0
        compose.setContent { AndroidAbout(expanded = false, onBack = { exits++ }) }
        val back = origamiUiString(OrigamiUiString.BACK)
        val licences = origamiUiString(OrigamiUiString.LICENCES)
        val origami = origamiUiString(OrigamiUiString.ORIGAMI)

        compose.onNodeWithText(licences).performScrollTo().performClick()
        compose.onNodeWithText(licences).assertIsDisplayed()
        compose.onNodeWithText(origami).assertDoesNotExist()
        compose.onNodeWithContentDescription(back).performClick()
        compose.onNodeWithText(origami).assertIsDisplayed()
        compose.onNodeWithContentDescription(back).performClick()
        compose.runOnIdle { assertEquals(1, exits) }
    }

    @Test fun largeLicenceTextOnlyComposesBoundedVisibleChunks() {
        val source = "https://example.org/qemu-source"
        val line = "Fixture notice line with exact words.\n"
        val body = line.repeat(115_000) + "Last licence line"
        val credits = JSONObject()
            .put("qemu", JSONObject().put("label", "Fixture QEMU").put("url", source))
            .put("licences", JSONArray().put(JSONObject().put("name", "Fixture licence")
                .put("entries", JSONArray().put(JSONObject()
                    .put("components", JSONArray().put("Fixture component")).put("text", body)))))
        compose.setContent { AboutLicences(credits) }

        compose.onNodeWithText(source).assertIsDisplayed()
        compose.onNodeWithText("Last licence line", substring = true).assertDoesNotExist()

        compose.onNodeWithTag("about-licences").performScrollToIndex(3)
        val chunks = compose.onAllNodes(hasText(line.trim(), substring = true)).fetchSemanticsNodes()
        assertTrue("first licence chunk is missing", chunks.isNotEmpty())
        assertTrue(chunks.all { node ->
            node.config[SemanticsProperties.Text].all { it.length <= 2_176 }
        })
        assertTrue(chunks.any { node ->
            body.startsWith(node.config[SemanticsProperties.Text].single().text)
        })
        compose.onNodeWithTag("about-licences").performScrollToIndex(3 + body.lastIndex / LICENCE_CHUNK_SIZE)
        val end = compose.onNodeWithText("Last licence line", substring = true).fetchSemanticsNode()
        assertTrue(body.endsWith(end.config[SemanticsProperties.Text].single().text))
    }

    @Test fun tabletPresentsAboutInADialog() {
        var exits = 0
        compose.setContent { AndroidAbout(expanded = true, onBack = { exits++ }) }
        compose.onNode(isDialog()).assertExists()
        compose.onNodeWithContentDescription(origamiUiString(OrigamiUiString.CLOSE)).performClick()
        compose.runOnIdle { assertEquals(1, exits) }
    }
}
