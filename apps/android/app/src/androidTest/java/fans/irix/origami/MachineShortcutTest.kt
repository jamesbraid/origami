package fans.irix.origami

import android.content.Context
import android.content.Intent
import android.os.SystemClock
import android.util.Log
import android.view.InputDevice
import android.view.KeyEvent
import androidx.compose.runtime.State
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.hasContentDescription
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.createEmptyComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onRoot
import androidx.compose.ui.test.performScrollToNode
import androidx.compose.ui.test.printToLog
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.rule.ServiceTestRule
import java.io.File
import java.util.concurrent.CompletableFuture
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Rule
import org.junit.Test
import uniffi.origami_ffi.OrigamiCommand
import uniffi.origami_ffi.OrigamiCore
import uniffi.origami_ffi.OrigamiCreateRequest
import uniffi.origami_ffi.OrigamiMachineState
import uniffi.origami_ffi.OrigamiOperationState
import uniffi.origami_ffi.OrigamiPlatform
import uniffi.origami_ffi.OrigamiStopKind
import uniffi.origami_ffi.origamiRow

class MachineShortcutTest {
    @get:Rule(order = 0) val service = ServiceTestRule()
    @get:Rule(order = 1) val compose = createEmptyComposeRule()

    @Test fun controlTabCyclesRunningMachinesInLibraryOrder() {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val binder = service.bindService(Intent(context, SessionService::class.java)) as SessionService.LocalBinder
        assumeTrue(withCore(binder) { it.engines().singleOrNull()?.id == "fake" })
        val existingFirst = withCore(binder) { it.listMachines().firstOrNull()?.name }
        var prefix = "Shortcut ${System.nanoTime()}"
        while (existingFirst != null && prefix >= existingFirst && prefix.length < 100) prefix = " $prefix"
        assertTrue("cannot place fixture before existing machines", existingFirst == null || prefix < existingFirst)
        val firstName = "$prefix A"
        val secondName = "$prefix M"
        val thirdName = "$prefix Z"
        val prom = File.createTempFile("shortcut-prom-", ".bin", context.cacheDir)
        val owned = mutableListOf<String>()
        try {
            prom.writeBytes(ByteArray(16))
            val (keys, lastRow) = withCore(binder) { core ->
                val shortcut = core.commands().single { it.id == "window.next-machine" }
                    .shortcuts.single { it.platform == OrigamiPlatform.ANDROID }
                assertEquals("Ctrl+Tab", shortcut.accelerator)
                fun start(name: String): String {
                    val key = core.createMachine(OrigamiCreateRequest(name, "fakeblind.1", null, null,
                        prom.absolutePath, null, null, null, null)).use { operation ->
                        assertEquals(OrigamiOperationState.Succeeded, operation.wait(10_000uL))
                        requireNotNull(operation.resultMachine())
                    }
                    owned.add(key)
                    core.openMachine(key).use { machine ->
                        machine.start().use { operation ->
                            assertEquals(OrigamiOperationState.Succeeded, operation.wait(10_000uL))
                        }
                    }
                    return key
                }
                val third = start(thirdName)
                val second = start(secondName)
                val first = start(firstName)
                val running = core.listMachines().filter { it.state == OrigamiMachineState.RUNNING }
                assertEquals(listOf(first, second, third), running.map { it.key })
                running.map { it.key } to origamiRow(running.last(), false).description
            }
            val (first, second, third) = keys

            ActivityScenario.launch(MainActivity::class.java).use { scenario ->
                compose.waitUntil(10_000) {
                    compose.onAllNodes(hasTestTag("machine-list")).fetchSemanticsNodes().isNotEmpty()
                }
                compose.onNodeWithTag("machine-list").performScrollToNode(hasText(thirdName))
                compose.waitUntil(10_000) {
                    compose.onAllNodes(hasContentDescription(lastRow)).fetchSemanticsNodes().isNotEmpty()
                }

                fun logCycleFailure(phase: String, key: String, marker: String) {
                    fun label(value: Any?) = when (value) {
                        first -> "first"
                        second -> "second"
                        third -> "third"
                        null -> "none"
                        else -> "other"
                    }
                    runCatching {
                        scenario.onActivity { activity ->
                            fun field(name: String): Any? = MainActivity::class.java.getDeclaredField(name)
                                .apply { isAccessible = true }.get(activity)
                            fun state(name: String) = (field("${name}\$delegate") as State<*>).value
                            val navigation = field("navigation") as LibraryNavigation
                            Log.i("OrigamiShortcutProbe", "$phase $marker focused=${activity.hasWindowFocus()}, expected=${label(key)}, " +
                                "selected=${label(navigation.selectedKey)}, serial=${label(state("serialKey"))}, " +
                                "pending=${label(field("serialPendingKey"))}, loading=${state("serialLoading")}, " +
                                "serialGeneration=${field("serialGeneration")}, " +
                                "guestGeneration=${field("guestOpenGeneration")}, " +
                                "consoleAttached=${state("serial") != null}, error=${state("error") != null}")
                        }
                    }.onFailure { Log.w("OrigamiShortcutProbe", "Could not read activity state", it) }
                    runCatching {
                        withCore(binder, timeoutSeconds = 2) { core ->
                            for (fixtureKey in listOf(first, second, third)) {
                                core.openMachine(fixtureKey).use { machine ->
                                    val view = machine.view()
                                    val tab = machine.stage(OrigamiPlatform.ANDROID)
                                    val hasMarker = machine.consoleRead(0uL, 256u).bytes.decodeToString().contains(marker)
                                    Log.i("OrigamiShortcutProbe", "$phase $marker ${label(fixtureKey)} Core state=${view.state}, " +
                                        "surface=${tab.surface}, connected=${view.console.connected}, " +
                                        "consoleBytes=${view.console.total}, markerPresent=$hasMarker")
                                }
                            }
                        }
                    }.onFailure { Log.w("OrigamiShortcutProbe", "Could not read Core state", it) }
                    runCatching { compose.onRoot(useUnmergedTree = true).printToLog("OrigamiShortcutProbe") }
                        .onFailure { Log.w("OrigamiShortcutProbe", "Could not read the unmerged tree", it) }
                }

                fun switchMachine(key: String, marker: String, keyCode: Int = KeyEvent.KEYCODE_TAB,
                    modifiers: Int = KeyEvent.META_CTRL_ON) {
                    try {
                        scenario.onActivity { activity ->
                            val now = SystemClock.uptimeMillis()
                            fun event(action: Int, meta: Int) = KeyEvent(now, now, action, keyCode,
                                0, meta, 1, 0, 0, InputDevice.SOURCE_KEYBOARD)
                            fun assertConsumed(event: KeyEvent, message: String) {
                                if (activity.dispatchKeyEvent(event)) return
                                val blocked = MainActivity::class.java.getDeclaredMethod("appShortcutBlocked")
                                    .apply { isAccessible = true }.invoke(activity)
                                val commandState = MainActivity::class.java.getDeclaredField("commands\$delegate")
                                    .apply { isAccessible = true }.get(activity) as State<*>
                                val commands = (commandState.value as List<*>).filterIsInstance<OrigamiCommand>()
                                val candidates = androidShortcutCommandIds(event, commands)
                                val nextCommand = commands.firstOrNull { it.id == "window.next-machine" }
                                val evidence = "focused=${activity.hasWindowFocus()}, blocked=$blocked, " +
                                    "commands=${commands.size}, next=${nextCommand?.shortcuts}, candidates=$candidates, " +
                                    "key=${event.keyCode}, meta=${event.metaState}, device=${event.deviceId}, flags=${event.flags}"
                                Log.i("OrigamiShortcutProbe", evidence)
                                throw AssertionError("$message ($evidence)")
                            }
                            assertConsumed(event(KeyEvent.ACTION_DOWN, modifiers), "Shortcut down was not consumed")
                            assertConsumed(event(KeyEvent.ACTION_UP, 0), "Tab up was not consumed after Ctrl release")
                        }
                    } catch (failure: Throwable) {
                        logCycleFailure("dispatch", key, marker)
                        throw failure
                    }
                    withCore(binder) { core ->
                        core.javaClass.getMethod("fakeSay", String::class.java, String::class.java)
                            .invoke(core, key, "\r\n$marker\r\n")
                    }
                    val console = hasTestTag("serial-terminal") and hasContentDescription(marker, substring = true)
                    try {
                        compose.waitUntil(10_000) {
                            compose.onAllNodes(console, useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty()
                        }
                    } catch (failure: Throwable) {
                        logCycleFailure("timeout", key, marker)
                        throw failure
                    }
                    compose.onNode(console, useUnmergedTree = true).assertIsDisplayed()
                }
                switchMachine(first, "cycle-alpha")
                switchMachine(second, "cycle-zulu")
                switchMachine(third, "cycle-third")
                switchMachine(second, "cycle-previous", modifiers = KeyEvent.META_CTRL_ON or KeyEvent.META_SHIFT_ON)
                val firstIndex = withCore(binder) { core -> core.listMachines().indexOfFirst { it.key == first } }
                assertTrue("fixture outside first nine machines", firstIndex in 0..8)
                switchMachine(first, "cycle-number", KeyEvent.KEYCODE_1 + firstIndex,
                    KeyEvent.META_CTRL_ON or KeyEvent.META_SHIFT_ON)
                val expanded = context.resources.configuration.screenWidthDp >= 600
                var originalConsole: Any? = null
                fun libraryKey() = scenario.onActivity { activity ->
                    val now = SystemClock.uptimeMillis()
                    assertTrue(activity.dispatchKeyEvent(KeyEvent(now, now, KeyEvent.ACTION_DOWN,
                        KeyEvent.KEYCODE_F9, 0, 0, 1, 0, 0, InputDevice.SOURCE_KEYBOARD)))
                    assertTrue(activity.dispatchKeyEvent(KeyEvent(now, now, KeyEvent.ACTION_UP,
                        KeyEvent.KEYCODE_F9, 0, 0, 1, 0, 0, InputDevice.SOURCE_KEYBOARD)))
                }
                scenario.onActivity { activity ->
                    originalConsole = (MainActivity::class.java.getDeclaredField("serial\$delegate")
                        .apply { isAccessible = true }.get(activity) as State<*>).value
                    assertTrue(originalConsole != null)
                }
                libraryKey()
                compose.waitUntil(10_000) {
                    val listVisible = compose.onAllNodes(hasTestTag("machine-list")).fetchSemanticsNodes().isNotEmpty()
                    listVisible != expanded
                }
                if (expanded) {
                    compose.onNode(hasTestTag("serial-terminal"), useUnmergedTree = true).assertIsDisplayed()
                    scenario.onActivity { activity ->
                        val console = (MainActivity::class.java.getDeclaredField("serial\$delegate")
                            .apply { isAccessible = true }.get(activity) as State<*>).value
                        assertTrue("sidebar toggle replaced console", console === originalConsole)
                    }
                } else {
                    scenario.recreate()
                    compose.waitUntil(10_000) {
                        compose.onAllNodes(hasTestTag("machine-list")).fetchSemanticsNodes().isNotEmpty()
                    }
                }
                libraryKey()
                compose.waitUntil(10_000) {
                    compose.onAllNodes(hasTestTag("serial-terminal"), useUnmergedTree = true).fetchSemanticsNodes().isNotEmpty() &&
                        (compose.onAllNodes(hasTestTag("machine-list")).fetchSemanticsNodes().isNotEmpty() == expanded)
                }
                compose.onNode(hasTestTag("serial-terminal"), useUnmergedTree = true).assertIsDisplayed()
                scenario.onActivity { activity ->
                    val navigation = MainActivity::class.java.getDeclaredField("navigation")
                        .apply { isAccessible = true }.get(activity) as LibraryNavigation
                    assertEquals(first, navigation.selectedKey)
                }
                if (expanded) {
                    libraryKey()
                    compose.waitUntil(10_000) {
                        compose.onAllNodes(hasTestTag("machine-list")).fetchSemanticsNodes().isEmpty()
                    }
                    scenario.onActivity { it.onBackPressedDispatcher.onBackPressed() }
                    compose.waitUntil(10_000) {
                        compose.onAllNodes(hasTestTag("machine-list")).fetchSemanticsNodes().isNotEmpty()
                    }
                    assertEquals(OrigamiMachineState.RUNNING, withCore(binder) { core ->
                        core.openMachine(first).use { it.view().state }
                    })
                }
            }
        } finally {
            try {
                withCore(binder) { core ->
                    for (key in owned) {
                        core.openMachine(key).use { machine ->
                            if (machine.view().state == OrigamiMachineState.RUNNING) {
                                machine.stop(OrigamiStopKind.FORCE).use { operation ->
                                    assertEquals(OrigamiOperationState.Succeeded, operation.wait(10_000uL))
                                }
                            }
                        }
                        core.removeMachine(key)
                    }
                }
            } finally {
                prom.delete()
            }
        }
    }

    private fun <T> withCore(
        binder: SessionService.LocalBinder, timeoutSeconds: Long = 45, action: (OrigamiCore) -> T,
    ): T {
        val result = CompletableFuture<T>()
        binder.withCore(onFailure = { result.completeExceptionally(it) }) { core ->
            runCatching { action(core) }.fold(result::complete, result::completeExceptionally)
        }
        return result.get(timeoutSeconds, TimeUnit.SECONDS)
    }
}
