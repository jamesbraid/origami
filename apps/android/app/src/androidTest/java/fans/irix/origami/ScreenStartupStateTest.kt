package fans.irix.origami

import android.Manifest
import android.content.Context
import android.content.Intent
import android.os.Build
import android.view.View
import android.view.ViewGroup
import androidx.compose.ui.test.ComposeTimeoutException
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.hasAnyAncestor
import androidx.compose.ui.test.hasTestTag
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
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertEquals
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.ExternalResource
import uniffi.origami_ffi.*
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiUiString

class ScreenStartupStateTest {
    private val context get() = ApplicationProvider.getApplicationContext<Context>()
    private val instrumentation get() = InstrumentationRegistry.getInstrumentation()

    @get:Rule(order = 0) val preferences = object : ExternalResource() {
        override fun before() {
            context.getSharedPreferences(PreferenceKeys.FILE, Context.MODE_PRIVATE)
                .edit().clear().putBoolean(PreferenceKeys.POWER_NOTE_SEEN, true)
                .putBoolean(PreferenceKeys.COPY_MODE, true).commit()
        }
    }
    @get:Rule(order = 1) val service = ServiceTestRule()
    @get:Rule(order = 2) val compose = createAndroidComposeRule<MainActivity>()

    @Test fun quietScreenShowsNoPictureAtCoreDeadline() = withQuietScreen { binder, key, original ->
        val view = awaitShown(binder, key, OrigamiShownState.NO_PICTURE, 110)
        assertEquals(OrigamiMachineState.RUNNING, view.state)
        assertTrue("the deadline must elapse without a picture", view.heads.none { it.active })
        try {
            compose.waitUntil(8_000) { hasTag("no-picture-card") && !hasTag("starting-screen") }
        } catch (failure: ComposeTimeoutException) {
            throw AssertionError("Core reported No picture. Card present=${hasTag("no-picture-card")}, " +
                "Starting present=${hasTag("starting-screen")}", failure)
        }
        compose.onNodeWithTag("no-picture-card", useUnmergedTree = true).assertIsDisplayed()
        assertSame(original, currentSurface())
        core(binder) { it.openMachine(key).use { machine ->
            assertEquals(OrigamiSurface.SCREEN, machine.stage(OrigamiPlatform.ANDROID).surface)
        } }

        val card = requireNotNull(origamiMachineCard(
            OrigamiShownState.NO_PICTURE, null, view.name, OrigamiPlatform.ANDROID,
        ))
        val console = card.actions.single { it.kind == OrigamiActionKind.OPEN_CONSOLE }.label
        compose.onNode(hasText(console) and hasAnyAncestor(hasTestTag("no-picture-card")))
            .assertIsEnabled().performClick()
        compose.waitUntil(10_000) { hasTag("serial-terminal") }
        compose.onNodeWithTag("serial-terminal", useUnmergedTree = true).assertIsDisplayed()
    }

    @Test fun pauseBeforeTheFirstPictureExposesResume() = withQuietScreen { binder, key, original ->
        val view = awaitShown(binder, key, OrigamiShownState.PAUSED, 15) {
            context.startService(Intent(context, SessionService::class.java).apply {
                action = SessionService.ACTION_PAUSE
                putExtra(SessionService.EXTRA_MACHINE, key)
            })
        }
        assertTrue("pause must happen before a picture", view.heads.none { it.active })
        val resume = origamiUiString(OrigamiUiString.RESUME)
        compose.waitUntil(8_000) {
            !hasTag("starting-screen") && compose.onAllNodesWithText(resume).fetchSemanticsNodes().isNotEmpty()
        }
        compose.onNodeWithText(resume).assertIsDisplayed().assertIsEnabled()
        compose.onNodeWithTag("no-picture-card", useUnmergedTree = true).assertDoesNotExist()
        assertSame(original, currentSurface())
    }

    private fun withQuietScreen(test: (SessionService.LocalBinder, String, FrameSurface) -> Unit) {
        assumeTrue(InstrumentationRegistry.getArguments().getString("fakeRenderer") == "true")
        if (Build.VERSION.SDK_INT >= 33) {
            instrumentation.uiAutomation.grantRuntimePermission(
                context.packageName, Manifest.permission.POST_NOTIFICATIONS,
            )
        }
        val intent = Intent(context, SessionService::class.java)
        val binder = service.bindService(intent) as SessionService.LocalBinder
        val name = "Blank screen ${System.nanoTime()}"
        val prom = File(context.cacheDir, "quiet-screen-prom.bin").apply { writeBytes(ByteArray(16)) }
        val key = core(binder) {
            it.createMachine(OrigamiCreateRequest(name, "fakeblank.1", null, null,
                prom.absolutePath, null, null, null, null)).use { operation ->
                assertEquals(OrigamiOperationState.Succeeded, operation.wait(10_000uL))
                requireNotNull(operation.resultMachine())
            }
        }
        try {
            compose.waitUntil(10_000) { hasTag("machine-list") }
            compose.onNodeWithTag("machine-list").performScrollToNode(hasText(name))
            compose.onNodeWithText(name).performClick()
            val start = "machine-start-$key"
            compose.waitUntil(10_000) { hasTag(start) }
            compose.onNodeWithTag(start).assertIsEnabled().performClick()
            compose.waitUntil(45_000) { hasTag("guest-surface") }
            compose.onNodeWithTag("starting-screen", useUnmergedTree = true).assertIsDisplayed()
            compose.onNodeWithTag("no-picture-card", useUnmergedTree = true).assertDoesNotExist()
            val view = core(binder) { it.openMachine(key).use { machine -> machine.view() } }
            assertEquals(OrigamiShownState.RUNNING, view.shown)
            assertTrue("fixture must have an inactive graphics head",
                view.hasDisplay && view.heads.size == 1 && !view.heads.single().active)
            test(binder, key, currentSurface())
        } finally {
            core(binder) { it.openMachine(key).use { machine ->
                if (machine.view().state in listOf(OrigamiMachineState.RUNNING, OrigamiMachineState.PAUSED)) {
                    machine.stop(OrigamiStopKind.FORCE).use { operation -> operation.wait(10_000uL) }
                }
            } }
            context.stopService(intent)
        }
    }

    private fun awaitShown(
        binder: SessionService.LocalBinder,
        key: String,
        expected: OrigamiShownState,
        timeoutSeconds: Long,
        request: () -> Unit = {},
    ): OrigamiMachineView {
        val observed = CompletableFuture<OrigamiMachineView>()
        val listener: () -> Unit = {
            binder.withCore(onFailure = { observed.completeExceptionally(it) }) { core ->
                val view = core.openMachine(key).use { it.view() }
                if (view.shown == expected) observed.complete(view)
            }
        }
        binder.addListener(listener)
        try {
            request()
            return observed.get(timeoutSeconds, TimeUnit.SECONDS)
        } finally {
            binder.removeListener(listener)
        }
    }

    private fun hasTag(tag: String) =
        compose.onAllNodesWithTag(tag, useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty()

    private fun currentSurface(): FrameSurface {
        fun find(view: View): FrameSurface? {
            if (view is FrameSurface) return view
            if (view is ViewGroup) for (i in 0 until view.childCount) find(view.getChildAt(i))?.let { return it }
            return null
        }
        lateinit var surface: FrameSurface
        compose.activityRule.scenario.onActivity {
            surface = requireNotNull(find(it.window.decorView))
        }
        return surface
    }

    private fun <T> core(binder: SessionService.LocalBinder, action: (OrigamiCore) -> T): T {
        val result = CompletableFuture<Result<T>>()
        binder.withCore(onFailure = { result.complete(Result.failure(it)) }) {
            result.complete(runCatching { action(it) })
        }
        return result.get(15, TimeUnit.SECONDS).getOrThrow()
    }
}
