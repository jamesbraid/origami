package fans.irix.origami

import android.Manifest
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.SystemClock
import androidx.compose.runtime.MutableState
import androidx.compose.ui.test.ComposeTimeoutException
import androidx.compose.ui.test.assertCountEquals
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.hasText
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
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.ExternalResource
import uniffi.origami_ffi.*

class ShowScreenOfferTest {
    @get:Rule(order = 0) val preferences = object : ExternalResource() {
        override fun before() {
            ApplicationProvider.getApplicationContext<Context>()
                .getSharedPreferences(PreferenceKeys.FILE, Context.MODE_PRIVATE).edit()
                .clear().putBoolean(PreferenceKeys.POWER_NOTE_SEEN, true).commit()
        }
    }
    @get:Rule(order = 1) val service = ServiceTestRule()
    @get:Rule(order = 2) val compose = activityComposeRule<MainActivity>()

    // The console's Show screen button and the "screen is ready" snackbar offer the same thing; once
    // either has opened the screen, neither may stay up.
    @Test fun openingTheScreenFromTheButtonDismissesTheReadyOffer() = withConsole { offerReadyScreen ->
        val showScreen = origamiUiString(OrigamiUiString.SHOW_SCREEN)
        fun offers() = compose.onAllNodesWithText(showScreen).fetchSemanticsNodes().size
        offerReadyScreen()
        compose.waitUntil(10_000) { offers() == 2 }
        compose.onAllNodesWithText(showScreen).assertCountEquals(2)

        compose.onNodeWithTag("show-screen").performClick()
        compose.waitUntil(10_000) { hasTag("guest-surface") }
        try {
            compose.waitUntil(5_000) { offers() == 0 }
        } catch (failure: ComposeTimeoutException) {
            throw AssertionError("The screen is open but ${offers()} Show screen offer(s) are still up", failure)
        }
    }

    // Windows drops the toast after the token duration; Android follows it.
    @Test fun theReadyOfferIsTheDesktopToastAndTimesOut() = withConsole { offerReadyScreen ->
        val toast = origamiToast(OrigamiToastKind.ScreenReady, OrigamiPlatform.ANDROID)
        fun shown() = compose.onAllNodesWithText(toast.text).fetchSemanticsNodes().isNotEmpty()
        offerReadyScreen()
        try {
            compose.waitUntil(10_000) { shown() }
        } catch (failure: ComposeTimeoutException) {
            throw AssertionError("No snackbar says \"${toast.text}\"", failure)
        }
        val seen = SystemClock.elapsedRealtime()
        val toastMs = Tokens.Motion.toastMs.toLong()
        compose.waitUntil(toastMs + 6_000) { !shown() }
        val lived = SystemClock.elapsedRealtime() - seen
        assertTrue("The snackbar went after $lived ms, not the toast's $toastMs ms", lived >= toastMs - 1_000)
    }

    // The error snackbar follows the same token as the ready offer, not Material's Long (about 10 s).
    @Test fun anErrorSnackbarTimesOutAfterTheToastTime() {
        val message = "Something failed ${System.nanoTime()}"
        fun shown() = compose.onAllNodesWithText(message).fetchSemanticsNodes().isNotEmpty()
        compose.activityRule.scenario.onActivity {
            @Suppress("UNCHECKED_CAST")
            val error = MainActivity::class.java.getDeclaredField("error\$delegate")
                .apply { isAccessible = true }.get(it) as MutableState<String?>
            error.value = message
        }
        compose.waitUntil(10_000) { shown() }
        // The effect's delay runs on the test clock, which waitUntil advances only a frame per check.
        val toastMs = Tokens.Motion.toastMs.toLong()
        compose.mainClock.advanceTimeBy(toastMs - 1_000)
        assertTrue("The error snackbar went before the toast's $toastMs ms", shown())
        compose.mainClock.advanceTimeBy(2_000)
        try {
            compose.waitUntil(2_000) { !shown() }
        } catch (failure: ComposeTimeoutException) {
            throw AssertionError("The error snackbar was still up ${toastMs + 1_000} ms after it showed, not the toast's $toastMs ms", failure)
        }
    }

    private fun hasTag(tag: String) = compose.onAllNodesWithTag(tag, useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty()

    /** Starts a fake machine, shows its console, and runs [test] with a function that makes the ready offer. */
    private fun withConsole(test: (offerReadyScreen: () -> Unit) -> Unit) {
        assumeTrue(InstrumentationRegistry.getArguments().getString("fakeRenderer") == "true")
        val context = ApplicationProvider.getApplicationContext<Context>()
        if (Build.VERSION.SDK_INT >= 33) {
            InstrumentationRegistry.getInstrumentation().uiAutomation.grantRuntimePermission(
                context.packageName, Manifest.permission.POST_NOTIFICATIONS,
            )
        }
        val intent = Intent(context, SessionService::class.java)
        val binder = service.bindService(intent) as SessionService.LocalBinder
        val name = "Ready offer ${System.nanoTime()}"
        val prom = File(context.cacheDir, "ready-offer-prom.bin").apply { writeBytes(ByteArray(16)) }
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
        val offerReadyScreen = method("offerReadyScreen", String::class.java)

        try {
            compose.awaitMachineInLibrary(key)
            compose.onNodeWithTag("machine-list").performScrollToNode(hasText(name))
            compose.onNodeWithText(name).performClick()
            compose.waitUntil(10_000) { hasTag("machine-start-$key") }
            compose.onNodeWithTag("machine-start-$key").assertIsEnabled().performClick()
            // The stage opens the screen by itself soon after the picture is lit, and that cancels the offer. A console
            // chosen before it decides can lose the race, so choose it once the screen is up.
            compose.waitUntil(45_000) { hasTag("guest-surface") }
            compose.activityRule.scenario.onActivity { requestSurface.invoke(it, key, OrigamiSurface.CONSOLE) }
            compose.waitUntil(10_000) { hasTag("serial-terminal") && !hasTag("guest-surface") && hasTag("show-screen") }
            test { compose.activityRule.scenario.onActivity { offerReadyScreen.invoke(it, key) } }
        } finally {
            core { it.openMachine(key).use { machine ->
                if (machine.view().state == OrigamiMachineState.RUNNING) {
                    machine.stop(OrigamiStopKind.FORCE).use { operation -> operation.wait(10_000uL) }
                }
            } }
            context.stopService(intent)
        }
    }
}
