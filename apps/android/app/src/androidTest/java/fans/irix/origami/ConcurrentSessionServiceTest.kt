package fans.irix.origami

import android.Manifest
import android.accessibilityservice.AccessibilityServiceInfo
import android.app.Notification
import android.app.NotificationManager
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.os.SystemClock
import android.util.Log
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.view.accessibility.AccessibilityNodeInfo
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import androidx.test.rule.ServiceTestRule
import java.io.File
import java.util.concurrent.CompletableFuture
import java.util.concurrent.CountDownLatch
import java.util.concurrent.ScheduledThreadPoolExecutor
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.origami_ffi.OrigamiControl
import uniffi.origami_ffi.OrigamiCore
import uniffi.origami_ffi.OrigamiCreateRequest
import uniffi.origami_ffi.OrigamiEvent
import uniffi.origami_ffi.OrigamiEventKind
import uniffi.origami_ffi.OrigamiObserver
import uniffi.origami_ffi.OrigamiMachineState
import uniffi.origami_ffi.OrigamiOperationState
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiUiString
import uniffi.origami_ffi.origamiMachinesRunning

@RunWith(AndroidJUnit4::class)
class ConcurrentSessionServiceTest {
    @get:Rule val service = ServiceTestRule()
    private val context = ApplicationProvider.getApplicationContext<Context>()
    private val intent get() = Intent(context, SessionService::class.java)

    @Test fun notificationActionsAndMuteApplyOnlyToTheirMachine() = withService { binder ->
        if (Build.VERSION.SDK_INT >= 33) {
            InstrumentationRegistry.getInstrumentation().uiAutomation.grantRuntimePermission(
                context.packageName, Manifest.permission.POST_NOTIFICATIONS,
            )
        }
        val notifications = context.getSystemService(NotificationManager::class.java)
        val evidence = AndroidExitEvidenceStore(context)
        fun notification(name: String) = notifications.activeNotifications.singleOrNull {
            it.notification.extras.getCharSequence(Notification.EXTRA_TITLE)?.toString() == name
        }
        fun summary() = notifications.activeNotifications.singleOrNull {
            (it.notification.flags and Notification.FLAG_GROUP_SUMMARY) != 0
                && it.notification.extras.getCharSequence(Notification.EXTRA_TEXT)?.toString() ==
                origamiMachinesRunning(("2").toUInt())
        }
        fun foreground(name: String): Boolean =
            (notification(name)?.notification?.flags?.and(Notification.FLAG_FOREGROUND_SERVICE) ?: 0) != 0

        fun control(name: String, label: String) {
            val action = notification(name)?.notification?.actions?.single { it.title == label }
            requireNotNull(action).actionIntent.send()
        }

        val (first, firstName) = create(binder, "First")
        val (second, secondName) = create(binder, "Second")
        command(first, SessionService.ACTION_START)
        await("first foreground notification") { notification(firstName) != null }
        val firstId = notification(firstName)!!.id
        command(second, SessionService.ACTION_START)
        await("both machines running with grouped notifications") {
            state(binder, first) == OrigamiMachineState.RUNNING &&
                state(binder, second) == OrigamiMachineState.RUNNING &&
                notification(firstName)?.notification?.actions?.size == 2 &&
                notification(secondName)?.notification?.actions?.size == 2 && summary() != null
        }
        assertEquals(firstId, notification(firstName)!!.id)
        assertNotEquals(firstId, notification(secondName)!!.id)
        assertTrue(foreground(firstName))
        assertTrue(evidence.liveReceipts().any { it.machineKey == first })
        assertTrue(evidence.liveReceipts().any { it.machineKey == second })

        binder.setMuted(first, true)
        await("first machine muted") { binder.mutedFor(first) }
        assertFalse(binder.mutedFor(second))
        control(firstName, origamiUiString(OrigamiUiString.PAUSE))
        await("only first machine paused") { state(binder, first) == OrigamiMachineState.PAUSED }
        assertEquals(OrigamiMachineState.RUNNING, state(binder, second))
        await("resume notification action") {
            notification(firstName)?.notification?.actions?.any { it.title == origamiUiString(OrigamiUiString.RESUME) } == true
        }
        control(firstName, origamiUiString(OrigamiUiString.RESUME))
        await("first machine resumed") { state(binder, first) == OrigamiMachineState.RUNNING }
        assertTrue(binder.mutedFor(first))

        command(first, SessionService.ACTION_STOP)
        await("second machine owns the remaining foreground notification") {
            binder.copyModeFor(first) == null && notification(firstName) == null && summary() == null &&
                foreground(secondName)
        }
        assertEquals(OrigamiMachineState.RUNNING, state(binder, second))
        assertFalse(evidence.liveReceipts().any { it.machineKey == first })
        assertTrue(evidence.liveReceipts().any { it.machineKey == second })
        command(second, SessionService.ACTION_STOP)
        await("last foreground notification removed") {
            binder.copyModeFor(second) == null && notification(secondName) == null
        }
        assertFalse(evidence.liveReceipts().any { it.machineKey == second })

        command(first, SessionService.ACTION_START)
        await("first machine restarted") { state(binder, first) == OrigamiMachineState.RUNNING }
        assertFalse(binder.mutedFor(first))
        command(first, SessionService.ACTION_STOP)
        await("restarted machine released") { binder.copyModeFor(first) == null }
    }

    // Android sheds a package's notification updates above about five a second, which loses the foreground handoff.
    @Test fun quickStateChangesAcrossAStopKeepTheForegroundAndStayUnderTheRateLimit() = withService { binder ->
        if (Build.VERSION.SDK_INT >= 33) {
            InstrumentationRegistry.getInstrumentation().uiAutomation.grantRuntimePermission(
                context.packageName, Manifest.permission.POST_NOTIFICATIONS,
            )
        }
        val notifications = context.getSystemService(NotificationManager::class.java)
        fun own() = notifications.activeNotifications.filter { it.packageName == context.packageName }
        fun notification(name: String) = own().singleOrNull {
            it.notification.extras.getCharSequence(Notification.EXTRA_TITLE)?.toString() == name
        }
        fun foreground(name: String) =
            ((notification(name)?.notification?.flags ?: 0) and Notification.FLAG_FOREGROUND_SERVICE) != 0
        fun summaryShown() = own().any { (it.notification.flags and Notification.FLAG_GROUP_SUMMARY) != 0 }
        fun offers(name: String, label: String) = notification(name)?.notification?.actions?.any { it.title == label } == true
        val (first, firstName) = create(binder, "First")
        val (second, secondName) = create(binder, "Second")
        command(first, SessionService.ACTION_START)
        command(second, SessionService.ACTION_START)
        await("both machines running with a summary") {
            state(binder, first) == OrigamiMachineState.RUNNING && state(binder, second) == OrigamiMachineState.RUNNING &&
                notification(firstName) != null && notification(secondName) != null && summaryShown()
        }
        Thread.sleep(500)
        val since = SystemClock.elapsedRealtime()
        for (step in listOf<() -> Unit>(
            { command(first, SessionService.ACTION_PAUSE) },
            { command(second, SessionService.ACTION_PAUSE) },
            { command(first, SessionService.ACTION_RESUME) },
            { binder.setMuted(second, true) },
            { command(second, SessionService.ACTION_RESUME) },
            { command(second, SessionService.ACTION_PAUSE) },
            { command(first, SessionService.ACTION_STOP) },
        )) {
            step()
            Thread.sleep(70)
        }
        await("only the second machine's paused notification is left, and it is foreground") {
            notification(firstName) == null && foreground(secondName) && !summaryShown() &&
                offers(secondName, origamiUiString(OrigamiUiString.RESUME))
        }
        Thread.sleep(1_000)
        val posts = binder.notificationPostTimes().filter { it >= since }
        assertTrue("no notification was posted after the first change", posts.isNotEmpty())
        val busiest = posts.maxOf { start -> posts.count { it in start until start + 1_000 } }
        assertTrue("$busiest notifications posted within a second, above Android's limit of about five: $posts", busiest <= 5)
        command(second, SessionService.ACTION_STOP)
        await("last machine stopped") { binder.copyModeFor(second) == null }
    }

    @Test fun notificationSwitchesTheVisibleGuestAndItsInput() = withVisibleGuest { binder, activity, first ->
        val (second, secondName) = create(binder, "Second guest")
        AutoCloseable { remove(binder, second) }.use {
            command(second, SessionService.ACTION_START)
            await("second machine ready") {
                binder.copyModeFor(second) != null && binder.startCancellation(second) == null &&
                    state(binder, second) == OrigamiMachineState.RUNNING
            }
            val original = visibleGuest(activity, first)
            val firstBefore = inputEvents(binder, first).size
            val secondBefore = inputEvents(binder, second).size
            openNotification(secondName)
            val next = visibleGuest(activity, second)
            activity.onActivity {
                assertFalse(original.isAttachedToWindow)
                assertTrue(next.requestFocus())
                assertTrue(next.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_A)))
                assertTrue(next.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_UP, KeyEvent.KEYCODE_A)))
            }
            await("second guest received the key") {
                "Key { key: A, down: false }" in inputEvents(binder, second).drop(secondBefore)
            }
            assertFalse(inputEvents(binder, first).drop(firstBefore).any { it.startsWith("Key { key: A") })
            assertEquals(OrigamiMachineState.RUNNING, state(binder, first))
        }
    }

    @Test fun directThreeFingerTapSendsOnlyMiddleClick() = withVisibleGuest(AndroidTouchMode.DIRECT) { binder, activity, key ->
        val touch = DirectTouch(activity, visibleGuest(activity, key))
        val before = inputEvents(binder, key).size
        touch.send(MotionEvent.ACTION_DOWN, 0 to 0f)
        touch.send(MotionEvent.ACTION_POINTER_DOWN or (1 shl MotionEvent.ACTION_POINTER_INDEX_SHIFT), 0 to 0f, 1 to 30f)
        touch.send(MotionEvent.ACTION_POINTER_DOWN or (2 shl MotionEvent.ACTION_POINTER_INDEX_SHIFT), 0 to 0f, 1 to 30f, 2 to 60f)
        touch.send(MotionEvent.ACTION_POINTER_UP or (2 shl MotionEvent.ACTION_POINTER_INDEX_SHIFT), 0 to 0f, 1 to 30f, 2 to 60f)
        touch.send(MotionEvent.ACTION_POINTER_UP or (1 shl MotionEvent.ACTION_POINTER_INDEX_SHIFT), 0 to 0f, 1 to 30f)
        touch.send(MotionEvent.ACTION_UP, 0 to 0f)
        Thread.sleep(350)
        assertEquals(buttonSequence("Middle"), touch.buttonsAfter(binder, key, before))
    }

    @Test fun directTouchDistinguishesTapDragAndHeldRightPress() = withVisibleGuest(AndroidTouchMode.DIRECT) { binder, activity, key ->
        val touch = DirectTouch(activity, visibleGuest(activity, key))
        var before = inputEvents(binder, key).size
        touch.send(MotionEvent.ACTION_DOWN, 0 to 0f)
        await("direct touch reaches the mapped position") { inputEvents(binder, key).drop(before).any { it.startsWith("PointerAt") } }
        assertTrue(inputEvents(binder, key).drop(before).none { it.startsWith("Button") })
        touch.send(MotionEvent.ACTION_UP, 0 to 0f)
        assertEquals(buttonSequence("Left"), touch.buttonsAfter(binder, key, before))

        before = inputEvents(binder, key).size
        touch.send(MotionEvent.ACTION_DOWN, 0 to 0f)
        touch.send(MotionEvent.ACTION_MOVE, 0 to 48f)
        assertEquals(buttonSequence("Left").take(1), touch.buttonsAfter(binder, key, before))
        touch.send(MotionEvent.ACTION_CANCEL, 0 to 48f)
        assertEquals(buttonSequence("Left"), touch.buttonsAfter(binder, key, before))

        before = inputEvents(binder, key).size
        touch.send(MotionEvent.ACTION_DOWN, 0 to 0f)
        await("right button held after long press") {
            inputEvents(binder, key).drop(before).contains(buttonSequence("Right").first())
        }
        assertEquals(buttonSequence("Right").take(1), touch.buttonsAfter(binder, key, before))
        touch.send(MotionEvent.ACTION_UP, 0 to 0f)
        assertEquals(buttonSequence("Right"), touch.buttonsAfter(binder, key, before))

        before = inputEvents(binder, key).size
        touch.send(MotionEvent.ACTION_DOWN, 0 to 0f)
        await("right button held before focus loss") {
            inputEvents(binder, key).drop(before).contains(buttonSequence("Right").first())
        }
        activity.onActivity { touch.surface.guestInput!!.onWindowFocusLost() }
        touch.send(MotionEvent.ACTION_UP, 0 to 0f)
        assertEquals(buttonSequence("Right"), touch.buttonsAfter(binder, key, before))
    }

    @Test fun frameWakeStormLeavesRoomForMachineControls() = withVisibleGuest { binder, activity, key ->
        val observer = serviceObserver(sessionService(binder))
        val worker = SessionService::class.java.getDeclaredField("worker").apply { isAccessible = true }
            .get(null) as ScheduledThreadPoolExecutor
        val entered = CountDownLatch(1)
        val release = CountDownLatch(1)
        val callbacks = AtomicInteger()
        val listener: () -> Unit = { callbacks.incrementAndGet() }
        val wake = OrigamiEvent(key, listOf(OrigamiEventKind.STATE, OrigamiEventKind.DISPLAY))
        binder.withCore {
            entered.countDown()
            check(release.await(15, TimeUnit.SECONDS))
        }
        binder.addListener(listener)
        try {
            assertTrue(entered.await(10, TimeUnit.SECONDS))
            val queuedBefore = worker.queue.size
            var peak = 0
            activity.onActivity {
                for (i in 1..4_000) {
                    observer.onEvent(wake)
                    peak = maxOf(peak, worker.queue.size - queuedBefore)
                    if (peak > 3) break
                }
            }
            InstrumentationRegistry.getInstrumentation().waitForIdleSync()
            val queued = maxOf(peak, worker.queue.size - queuedBefore)
            assertTrue("$queued work items queued for frame wakes", queued <= 3)
            assertTrue("${callbacks.get()} UI callbacks for frame wakes", callbacks.get() in 1..4)
            command(key, SessionService.ACTION_PAUSE)
        } finally {
            binder.removeListener(listener)
            release.countDown()
        }
        await("pause command behind wakes reached Core") { state(binder, key) == OrigamiMachineState.PAUSED }
    }

    @Test fun unchangedInspectionsDoNotQueueMainPublications() = withVisibleGuest { binder, activity, key ->
        val owner = sessionService(binder)
        verifyAudioAfterQuickControls(binder, activity, owner, key)
        val observer = serviceObserver(owner)
        val wake = OrigamiEvent(key, listOf(OrigamiEventKind.STATE, OrigamiEventKind.DISPLAY))
        val name = core(binder) { it.openMachine(key).use { machine -> machine.name() } }
        activity.onActivity {
            fun messages(): Int {
                var count = 0
                Looper.getMainLooper().dump({ if (it.startsWith("  Message ")) count++ }, "")
                return count
            }
            val initial = messages()
            Handler(Looper.getMainLooper()).post {}
            val before = messages()
            assertTrue("main queue dump missed a posted callback", before > initial)

            for (batch in 1..32) {
                repeat(8) {
                    observer.onEvent(wake)
                    core(binder) { Unit }
                }
                val growth = messages() - before
                assertTrue("$growth main callbacks queued during unchanged inspections", growth <= 12)
            }
            core(binder) { it.openMachine(key).use { machine -> machine.control(OrigamiControl.PAUSE) } }
            observer.onEvent(wake)
            core(binder) { Unit }
        }
        val notifications = context.getSystemService(NotificationManager::class.java)
        await("latest inspected state reaches the running guest notification") {
            notifications.activeNotifications.any {
                it.notification.extras.getCharSequence(Notification.EXTRA_TITLE)?.toString() == name &&
                    it.notification.actions?.any { action -> action.title == origamiUiString(OrigamiUiString.RESUME) } == true
            }
        }
    }

    private fun verifyAudioAfterQuickControls(
        binder: SessionService.LocalBinder,
        activity: ActivityScenario<MainActivity>,
        owner: SessionService,
        key: String,
    ) {
        val sessions = SessionService::class.java.getDeclaredField("sessions").apply { isAccessible = true }
            .get(owner) as SessionRecords
        val record = requireNotNull(sessions.get(key))
        await("audio output unmuted before controls") { core(binder) { !record.outputMuted } }
        activity.onActivity {
            owner.onStartCommand(intent.setAction(SessionService.ACTION_PAUSE)
                .putExtra(SessionService.EXTRA_MACHINE, key), 0, 0)
            assertEquals(OrigamiMachineState.PAUSED, state(binder, key))
            assertTrue("pause must mute output", core(binder) { record.outputMuted })
            owner.onStartCommand(intent.setAction(SessionService.ACTION_RESUME)
                .putExtra(SessionService.EXTRA_MACHINE, key), 0, 0)
            assertEquals(OrigamiMachineState.RUNNING, state(binder, key))
            assertTrue("resume must wait for audio reconciliation", core(binder) { record.outputMuted })
        }
        await("audio output unmuted after pause and resume") { core(binder) { !record.outputMuted } }
    }

    private fun sessionService(binder: SessionService.LocalBinder): SessionService =
        binder.javaClass.getDeclaredField("this\$0").apply { isAccessible = true }.get(binder) as SessionService

    private fun serviceObserver(service: SessionService): OrigamiObserver =
        SessionService::class.java.getDeclaredField("observer").apply { isAccessible = true }.get(service) as OrigamiObserver

    @Test fun cancellingAQueuedStartLeavesTheOtherMachineRunning() = withService { binder ->
        val (running) = create(binder, "Running")
        val (cancelled) = create(binder, "Cancelled")
        command(running, SessionService.ACTION_START)
        await("first machine running") { state(binder, running) == OrigamiMachineState.RUNNING }

        val held = CountDownLatch(1)
        val release = CountDownLatch(1)
        binder.withCore {
            held.countDown()
            check(release.await(10, TimeUnit.SECONDS))
        }
        try {
            assertTrue(held.await(10, TimeUnit.SECONDS))
            command(cancelled, SessionService.ACTION_START)
            await("second start registered") { binder.copyModeFor(cancelled) != null }
            requireNotNull(binder.startCancellation(cancelled)).invoke()
        } finally {
            release.countDown()
        }
        await("cancelled start released") { binder.copyModeFor(cancelled) == null }
        assertEquals(OrigamiMachineState.NOT_RUNNING, state(binder, cancelled))
        assertEquals(OrigamiMachineState.RUNNING, state(binder, running))
    }

    @Test fun controlsApplyWhileCoreIsRunningBeforeServiceReadiness() = withService { binder ->
        val (pauseKey) = create(binder, "Early pause")
        val (stopKey) = create(binder, "Early stop")
        val instrument = InstrumentationRegistry.getInstrumentation()
        val instance = binder.javaClass.getDeclaredField("this\$0").apply { isAccessible = true }
            .get(binder) as SessionService
        core(binder) { it.openMachine(pauseKey) }.use { pauseMachine ->
            core(binder) { it.openMachine(stopKey) }.use { stopMachine ->
                val beforeLaunch = CountDownLatch(1)
                val releaseLaunch = CountDownLatch(1)
                val afterLaunch = CountDownLatch(1)
                val releasePoll = CountDownLatch(1)
                binder.withCore {
                    beforeLaunch.countDown()
                    check(releaseLaunch.await(30, TimeUnit.SECONDS))
                }
                try {
                    assertTrue(beforeLaunch.await(10, TimeUnit.SECONDS))
                    command(pauseKey, SessionService.ACTION_START)
                    command(stopKey, SessionService.ACTION_START)
                    await("both starts registered") {
                        binder.copyModeFor(pauseKey) != null && binder.copyModeFor(stopKey) != null
                    }
                    instrument.waitForIdleSync()
                    // Queue the barrier before the launches can schedule their first polls.
                    binder.withCore {
                        afterLaunch.countDown()
                        check(releasePoll.await(30, TimeUnit.SECONDS))
                    }
                    releaseLaunch.countDown()
                    assertTrue(afterLaunch.await(10, TimeUnit.SECONDS))
                    await("both Core guests running with polls held") {
                        pauseMachine.view().state == OrigamiMachineState.RUNNING &&
                            stopMachine.view().state == OrigamiMachineState.RUNNING
                    }
                    assertTrue(binder.startCancellation(pauseKey) != null)
                    assertTrue(binder.startCancellation(stopKey) != null)
                    instrument.runOnMainSync {
                        Log.i("OrigamiSessionRace", "dispatch t=${SystemClock.uptimeMillis()} " +
                            "pause and stop through onStartCommand; Core RUNNING, service unready for both")
                        instance.onStartCommand(intent.setAction(SessionService.ACTION_PAUSE)
                            .putExtra(SessionService.EXTRA_MACHINE, pauseKey), 0, 0)
                        instance.onStartCommand(intent.setAction(SessionService.ACTION_STOP)
                            .putExtra(SessionService.EXTRA_MACHINE, stopKey), 0, 0)
                    }
                } finally {
                    releaseLaunch.countDown()
                    releasePoll.countDown()
                }
                try {
                    await("early pause and stop to apply") {
                        pauseMachine.view().state == OrigamiMachineState.PAUSED && binder.copyModeFor(stopKey) == null
                    }
                } finally {
                    Log.i("OrigamiSessionRace", "outcome t=${SystemClock.uptimeMillis()} " +
                        "pause Core=${pauseMachine.view().state}, unready=${binder.startCancellation(pauseKey) != null}; " +
                        "stop Core=${stopMachine.view().state}, owned=${binder.copyModeFor(stopKey) != null}, " +
                        "unready=${binder.startCancellation(stopKey) != null}")
                }
            }
        }
    }

    @Test fun liveForceQuitOnlyStopsTheConfirmedRun() = withService { binder ->
        val (first) = create(binder, "Force target")
        val (second) = create(binder, "Force survivor")

        fun runningAndReady(key: String): Boolean =
            binder.copyModeFor(key) != null && binder.startCancellation(key) == null &&
                state(binder, key) == OrigamiMachineState.RUNNING

        fun confirmationFor(key: String): LiveForceQuitConfirmation {
            val result = CompletableFuture<LiveForceQuitConfirmation?>()
            binder.liveForceQuitConfirmation(key) { result.complete(it) }
            return requireNotNull(result.get(10, TimeUnit.SECONDS)) { "Live force confirmation was unavailable" }
        }

        command(first, SessionService.ACTION_START)
        command(second, SessionService.ACTION_START)
        await("both sessions running and ready") { runningAndReady(first) && runningAndReady(second) }

        val confirmation = confirmationFor(first)
        binder.forceQuit(second, confirmation)
        // A fresh callback follows the attempted force on both service queues.
        confirmationFor(second)
        assertEquals(OrigamiMachineState.RUNNING, state(binder, second))

        binder.forceQuit(first, confirmation)
        await("confirmed session stopped and released") {
            binder.copyModeFor(first) == null && state(binder, first) == OrigamiMachineState.EXITED
        }
        val exitDetail = core(binder) { core -> core.openMachine(first).use { it.view().exitDetail } }
        assertEquals("signal 9", exitDetail)
        assertTrue(runningAndReady(second))

        command(first, SessionService.ACTION_START)
        await("confirmed machine restarted and ready") { runningAndReady(first) }
        binder.forceQuit(first, confirmation)
        confirmationFor(first)
        assertEquals(OrigamiMachineState.RUNNING, state(binder, first))
        assertTrue(runningAndReady(second))

        command(first, SessionService.ACTION_STOP)
        command(second, SessionService.ACTION_STOP)
        await("both test sessions released") { binder.copyModeFor(first) == null && binder.copyModeFor(second) == null }
    }

    private fun withVisibleGuest(
        touchMode: AndroidTouchMode? = null,
        test: (SessionService.LocalBinder, ActivityScenario<MainActivity>, String) -> Unit,
    ) {
        assumeTrue(InstrumentationRegistry.getArguments().getString("fakeRenderer") == "true")
        if (Build.VERSION.SDK_INT >= 33) {
            InstrumentationRegistry.getInstrumentation().uiAutomation.grantRuntimePermission(
                context.packageName, Manifest.permission.POST_NOTIFICATIONS,
            )
        }
        val prefs = context.getSharedPreferences(PreferenceKeys.FILE, Context.MODE_PRIVATE)
        val previous = prefs.all[PreferenceKeys.COPY_MODE] as? Boolean
        val previousTouchMode = prefs.getString(PreferenceKeys.TOUCH_MODE, null)
        prefs.edit().putBoolean(PreferenceKeys.COPY_MODE, true).apply {
            if (touchMode != null) putString(PreferenceKeys.TOUCH_MODE, touchMode.name)
        }.commit()
        try {
            withService { binder ->
                val launchIntent = Intent(context, MainActivity::class.java)
                ActivityScenario.launch<MainActivity>(launchIntent).use { activity ->
                    val (key, name) = create(binder, "Visible guest")
                    AutoCloseable {
                        try {
                            // ActivityScenario matches the launch intent, including its identifier.
                            activity.onActivity { it.setIntent(launchIntent) }
                        } finally {
                            remove(binder, key)
                        }
                    }.use {
                        command(key, SessionService.ACTION_START)
                        await("visible session ready") {
                            binder.copyModeFor(key) != null && binder.startCancellation(key) == null &&
                                state(binder, key) == OrigamiMachineState.RUNNING
                        }
                        openNotification(name)
                        visibleGuest(activity, key)
                        test(binder, activity, key)
                    }
                }
            }
        } finally {
            prefs.edit().apply {
                if (previous == null) remove(PreferenceKeys.COPY_MODE) else putBoolean(PreferenceKeys.COPY_MODE, previous)
                if (touchMode != null) putString(PreferenceKeys.TOUCH_MODE, previousTouchMode)
            }.commit()
        }
    }

    private fun openNotification(name: String) {
        val notifications = context.getSystemService(NotificationManager::class.java)
        var notification: Notification? = null
        await("notification for $name") {
            notification = notifications.activeNotifications.singleOrNull {
                it.notification.extras.getCharSequence(Notification.EXTRA_TITLE)?.toString() == name
            }?.notification
            notification?.contentIntent != null
        }
        requireNotNull(notification?.contentIntent).send()
    }

    private fun remove(binder: SessionService.LocalBinder, key: String) {
        command(key, SessionService.ACTION_STOP)
        await("owned session stopped") { binder.copyModeFor(key) == null }
        core(binder) { it.removeMachine(key) }
    }

    private fun visibleGuest(activity: ActivityScenario<MainActivity>, key: String): FrameSurface {
        fun surface(view: View): FrameSurface? {
            if (view is FrameSurface) {
                val input = view.guestInput ?: return null
                return view.takeIf { ScreenInputHandoff.accepts(key, input) && it.picturePoint(it.width / 2f, it.height / 2f) != null }
            }
            if (view is ViewGroup) for (i in 0 until view.childCount) surface(view.getChildAt(i))?.let { return it }
            return null
        }
        var result: FrameSurface? = null
        await("presented picture and input ownership for $key") {
            activity.onActivity { result = surface(it.window.decorView) }
            result != null
        }
        return requireNotNull(result)
    }

    private fun inputEvents(binder: SessionService.LocalBinder, key: String): List<String> = core(binder) {
        @Suppress("UNCHECKED_CAST")
        it.javaClass.getMethod("fakeInput", String::class.java).invoke(it, key) as List<String>
    }

    private fun buttonSequence(button: String) = listOf(
        "Button { button: $button, down: true }", "Button { button: $button, down: false }",
    )

    private inner class DirectTouch(private val activity: ActivityScenario<MainActivity>, val surface: FrameSurface) {
        private var down = 0L

        init {
            acknowledgeFullscreenOnboarding()
            await("guest window has input focus") {
                var focused = false
                activity.onActivity { focused = surface.hasWindowFocus() }
                focused
            }
            activity.onActivity {
                assertTrue(surface.requestFocus())
                assertEquals(AndroidTouchMode.DIRECT, surface.guestInput!!.pointerMode)
            }
        }

        private fun acknowledgeFullscreenOnboarding() {
            if (surface.resources.configuration.screenWidthDp >= 600) return
            val automation = InstrumentationRegistry.getInstrumentation().uiAutomation
            val setting = automation.executeShellCommand("settings get secure immersive_mode_confirmations")
            val confirmed = ParcelFileDescriptor.AutoCloseInputStream(setting).bufferedReader().use {
                it.readText().trim() == "confirmed"
            }
            if (confirmed) return

            val info = automation.serviceInfo
            val originalFlags = info.flags
            try {
                info.flags = originalFlags or AccessibilityServiceInfo.FLAG_REPORT_VIEW_IDS
                automation.serviceInfo = info
                // The stock prompt can take focus after the guest picture is visible.
                await("Android fullscreen onboarding acknowledged") {
                    val root = automation.rootInActiveWindow ?: return@await false
                    if (root.packageName?.toString() != "com.android.systemui" ||
                        root.findAccessibilityNodeInfosByViewId("com.android.systemui:id/immersive_cling_title")
                            .none { it.isVisibleToUser }) return@await false
                    val button = root.findAccessibilityNodeInfosByViewId("com.android.systemui:id/ok").singleOrNull {
                        it.isVisibleToUser && it.isEnabled && it.isClickable
                    } ?: return@await false
                    assertTrue("Android fullscreen acknowledgement was refused",
                        button.performAction(AccessibilityNodeInfo.ACTION_CLICK))
                    true
                }
            } finally {
                info.flags = originalFlags
                automation.serviceInfo = info
            }
        }

        fun send(action: Int, vararg pointers: Pair<Int, Float>) {
            activity.onActivity {
                assertEquals(AndroidTouchMode.DIRECT, surface.guestInput!!.pointerMode)
                val now = SystemClock.uptimeMillis()
                if (action == MotionEvent.ACTION_DOWN) down = now
                val props = pointers.map { (id) -> MotionEvent.PointerProperties().apply {
                    this.id = id
                    toolType = MotionEvent.TOOL_TYPE_FINGER
                } }.toTypedArray()
                val coords = pointers.map { (_, dx) -> MotionEvent.PointerCoords().apply {
                    x = surface.width / 2f + dx
                    y = surface.height / 2f
                    pressure = 1f
                    size = 1f
                } }.toTypedArray()
                val event = MotionEvent.obtain(down, now, action, pointers.size, props, coords,
                    0, 0, 1f, 1f, 0, 0, InputDevice.SOURCE_TOUCHSCREEN, 0)
                try {
                    val handled = surface.dispatchTouchEvent(event)
                    if (action == MotionEvent.ACTION_DOWN) assertTrue("initial touch was not handled", handled)
                } finally {
                    event.recycle()
                }
            }
        }

        fun buttonsAfter(binder: SessionService.LocalBinder, key: String, baseline: Int): List<String> {
            val before = inputEvents(binder, key).size
            activity.onActivity {
                surface.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_B))
                surface.dispatchKeyEvent(KeyEvent(KeyEvent.ACTION_UP, KeyEvent.KEYCODE_B))
            }
            await("input worker drained touch events") {
                "Key { key: B, down: false }" in inputEvents(binder, key).drop(before)
            }
            return inputEvents(binder, key).drop(baseline).filter { it.startsWith("Button") }
        }
    }

    private fun withService(test: (SessionService.LocalBinder) -> Unit) {
        val binder = service.bindService(intent) as SessionService.LocalBinder
        val preferences = context.getSharedPreferences(PreferenceKeys.FILE, Context.MODE_PRIVATE)
        val previous = preferences.all[PreferenceKeys.PAUSE_IN_BACKGROUND] as? Boolean
        preferences.edit().putBoolean(PreferenceKeys.PAUSE_IN_BACKGROUND, false).commit()
        try {
            test(binder)
        } finally {
            preferences.edit().apply {
                if (previous == null) remove(PreferenceKeys.PAUSE_IN_BACKGROUND)
                else putBoolean(PreferenceKeys.PAUSE_IN_BACKGROUND, previous)
            }.commit()
            context.stopService(intent)
        }
    }

    private fun command(key: String, action: String) {
        val command = intent.setAction(action).putExtra(SessionService.EXTRA_MACHINE, key)
        if (action == SessionService.ACTION_START) context.startForegroundService(command)
        else context.startService(command)
    }

    private fun create(binder: SessionService.LocalBinder, label: String): Pair<String, String> {
        val name = "$label ${System.nanoTime()}"
        val prom = File(context.cacheDir, "concurrent-session-prom.bin").apply { writeBytes(ByteArray(16)) }
        val key = core(binder) {
            it.createMachine(OrigamiCreateRequest(name, "fake.1", null, null, prom.absolutePath,
                null, null, null, null)).use { operation ->
                assertEquals(OrigamiOperationState.Succeeded, operation.wait(10_000uL))
                requireNotNull(operation.resultMachine())
            }
        }
        return key to name
    }

    private fun state(binder: SessionService.LocalBinder, key: String) =
        core(binder) { it.openMachine(key).use { machine -> machine.view().state } }

    private fun <T> core(binder: SessionService.LocalBinder, action: (OrigamiCore) -> T): T {
        val result = CompletableFuture<T>()
        binder.withCore(onFailure = { result.completeExceptionally(it) }) {
            result.complete(runCatching { action(it) }.getOrElse { failure ->
                result.completeExceptionally(failure)
                return@withCore
            })
        }
        return result.get(10, TimeUnit.SECONDS)
    }

    private fun await(description: String, condition: () -> Boolean) {
        val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(10)
        do {
            if (condition()) return
            Thread.sleep(50)
        } while (System.nanoTime() < deadline)
        error("Timed out waiting for $description")
    }
}
