package fans.irix.origami

import android.app.ActivityManager
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ServiceInfo
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.os.BatteryManager
import android.os.Build
import android.os.Binder
import android.os.IBinder
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.service.notification.StatusBarNotification
import android.os.PowerManager
import android.util.Log
import java.io.Closeable
import java.io.File
import java.util.UUID
import java.util.concurrent.CopyOnWriteArraySet
import java.util.concurrent.Executor
import java.util.concurrent.Executors
import java.util.concurrent.ScheduledThreadPoolExecutor
import java.util.concurrent.ThreadFactory
import java.util.concurrent.atomic.AtomicInteger
import uniffi.origami_ffi.OrigamiAndroidHostMemory
import uniffi.origami_ffi.OrigamiControl
import uniffi.origami_ffi.OrigamiCore
import uniffi.origami_ffi.OrigamiReadyDisk
import uniffi.origami_ffi.OrigamiShownState
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiAlert
import uniffi.origami_ffi.OrigamiPlatform
import uniffi.origami_ffi.OrigamiAlertKind
import uniffi.origami_ffi.OrigamiStopKind
import uniffi.origami_ffi.OrigamiMachine
import uniffi.origami_ffi.OrigamiMachineState
import uniffi.origami_ffi.OrigamiOperation
import uniffi.origami_ffi.OrigamiOperationState
import uniffi.origami_ffi.OrigamiEvent
import uniffi.origami_ffi.OrigamiEventKind
import uniffi.origami_ffi.OrigamiObserver
import uniffi.origami_ffi.origamiStateLabel
import uniffi.origami_ffi.origamiUiString
import uniffi.origami_ffi.CoreException
import uniffi.origami_ffi.origamiErrorInfo
import uniffi.origami_ffi.OrigamiAlertText
import uniffi.origami_ffi.OrigamiAndroidError
import uniffi.origami_ffi.OrigamiLibraryLabel
import uniffi.origami_ffi.origamiAlertText
import uniffi.origami_ffi.origamiAndroidError
import uniffi.origami_ffi.origamiBatteryLow
import uniffi.origami_ffi.origamiDeviceIsHot
import uniffi.origami_ffi.origamiLibraryLabel
import uniffi.origami_ffi.origamiMachinesRunning
import uniffi.origami_ffi.origamiPausedToCool

internal class AudioFocusState {
    @Volatile private var generation = 0L
    @Volatile private var running = false
    @Volatile private var focused = false
    val muted: Boolean get() = !running || !focused
    val isRunning: Boolean get() = running
    fun begin(): Long { generation++; running = false; focused = false; return generation }
    fun isCurrent(session: Long) = generation == session
    fun focusChanged(session: Long, value: Boolean) { if (isCurrent(session)) focused = value }
    fun started(session: Long) { if (isCurrent(session)) running = true }
    fun paused(session: Long) { if (isCurrent(session)) running = false }
    fun resumed(session: Long) { if (isCurrent(session)) running = true }
    fun ended(session: Long) { if (isCurrent(session)) { running = false; focused = false; generation++ } }
}

internal fun afterAudioCommand(command: () -> Unit, onSuccess: () -> Unit) {
    command()
    onSuccess()
}

internal fun pauseAudio(command: () -> Unit, mute: () -> Unit, committed: () -> Unit) {
    afterAudioCommand(command) { mute(); committed() }
}

internal fun resumeAudio(mute: () -> Unit, command: () -> Unit, committed: () -> Unit) {
    mute()
    afterAudioCommand(command, committed)
}

internal fun androidHostMemory(context: Context): OrigamiAndroidHostMemory {
    val manager = context.getSystemService(ActivityManager::class.java)
    val memory = ActivityManager.MemoryInfo().also(manager::getMemoryInfo)
    return OrigamiAndroidHostMemory(memory.totalMem.coerceAtLeast(0).toULong(),
        memory.availMem.coerceAtLeast(0).toULong(), memory.lowMemory)
}

internal class SharedSessionDns(private val openDns: () -> Closeable) {
    private var endpoint: Closeable? = null
    private var users = 0

    @Synchronized fun acquire(): Closeable {
        if (users == 0) endpoint = openDns()
        users++
        var closed = false
        return Closeable {
            synchronized(this) {
                if (!closed) {
                    closed = true
                    users--
                    if (users == 0) {
                        val old = endpoint
                        endpoint = null
                        old?.close()
                    }
                }
            }
        }
    }
}

internal class SessionNetwork(private val openDns: () -> Closeable) : Closeable {
    private var dns: Closeable? = null

    /** [hostDns]: the machine's settings say its engine needs this app to answer its DNS. */
    fun <T> start(hostDns: Boolean, launch: () -> T): T {
        check(dns == null) { "The session already owns a DNS endpoint" }
        if (hostDns) dns = openDns()
        try {
            return launch()
        } catch (failure: Exception) {
            try {
                close()
            } catch (cleanupFailure: Exception) {
                failure.addSuppressed(cleanupFailure)
            }
            throw failure
        }
    }

    override fun close() {
        val endpoint = dns
        dns = null
        endpoint?.close()
    }
}

internal enum class PauseReason { USER, BACKGROUND, THERMAL }

internal fun automaticPause(pauseInBackground: Boolean, hidden: Boolean, thermalStatus: Int): PauseReason? =
    when {
        thermalStatus >= PowerManager.THERMAL_STATUS_CRITICAL -> PauseReason.THERMAL
        pauseInBackground && hidden -> PauseReason.BACKGROUND
        else -> null
    }

internal class SessionStartFailureState {
    private class Attempt(val generation: Long, var message: String? = null)
    private val attempts = mutableMapOf<String, Attempt>()

    @Synchronized fun begin(key: String, generation: Long) {
        attempts[key] = Attempt(generation)
    }

    @Synchronized fun fail(key: String, generation: Long, message: String) {
        attempts[key]?.takeIf { it.generation == generation }?.message = message
    }

    @Synchronized fun end(key: String, generation: Long) {
        val attempt = attempts[key] ?: return
        if (attempt.generation == generation && attempt.message == null) attempts.remove(key)
    }

    @Synchronized fun forKey(key: String): String? = attempts[key]?.message

    @Synchronized fun hasFailures(): Boolean = attempts.values.any { it.message != null }

    @Synchronized fun forgetMissing(keys: Set<String>) {
        attempts.entries.removeAll { (key, attempt) -> key !in keys && attempt.message != null }
    }
}

/** Names the session worker's thread so a stalled power off can say what blocks it. */
internal class WorkerThread(private val name: String = "origami-session") : ThreadFactory {
    @Volatile private var thread: Thread? = null

    override fun newThread(task: Runnable): Thread = Thread(task, name).also { thread = it }

    fun describe(): String = thread?.let { worker ->
        "${worker.name} ${worker.state}" + worker.stackTrace.joinToString("") { "\n  at $it" }
    } ?: "no worker thread"
}

internal class StopFailure(val message: String)
internal class LiveForceQuitConfirmation

internal class SessionStopState {
    private var pending = false
    private var liveConfirmation: LiveForceQuitConfirmation? = null
    @Volatile var failure: StopFailure? = null
        private set

    fun beginClean(): Boolean {
        if (pending) return false
        failure = null
        liveConfirmation = null
        pending = true
        return true
    }

    fun beginForce(confirmation: StopFailure?): Boolean =
        confirmation != null && confirmation === failure && beginClean()

    fun offerLiveForceQuit(): LiveForceQuitConfirmation? =
        if (pending) null else LiveForceQuitConfirmation().also { liveConfirmation = it }

    fun beginLiveForce(confirmation: LiveForceQuitConfirmation): Boolean =
        confirmation === liveConfirmation && beginClean()

    fun failed(message: String) {
        pending = false
        failure = StopFailure(message)
    }

    fun clear() {
        pending = false
        failure = null
        liveConfirmation = null
    }
}

internal class UiVisibility {
    private val visibleOwners = mutableSetOf<Any>()
    private var reported = false
    private var replacements = 0
    val hidden: Boolean get() = reported && visibleOwners.isEmpty() && replacements == 0

    fun visible(owner: Any) {
        reported = true
        if (visibleOwners.add(owner) && replacements > 0) replacements--
    }

    fun hidden(owner: Any) {
        reported = true
        visibleOwners.remove(owner)
        replacements = 0
    }

    /** The owner stops for a configuration change; its replacement is not yet visible. */
    fun replaced(owner: Any) { reported = true; if (visibleOwners.remove(owner)) replacements++ }
}

internal data class ConsoleUse(val key: String, val focused: Boolean, val selected: Boolean, val scrolled: Boolean, val waiting: Boolean)

internal class ConsoleUses {
    private val owners = mutableMapOf<Any, ConsoleUse>()
    fun set(owner: Any, use: ConsoleUse): String? = owners.put(owner, use)?.key?.takeIf { it != use.key }
    fun remove(owner: Any): String? = owners.remove(owner)?.key
    fun forMachine(key: String): ConsoleUse {
        val uses = owners.values.filter { it.key == key }
        return ConsoleUse(key, uses.any { it.focused }, uses.any { it.selected }, uses.any { it.scrolled }, uses.any { it.waiting })
    }
}

internal class PendingConsoleUpdates {
    private val keys = mutableSetOf<String>()
    fun schedule(key: String): Boolean = keys.add(key)
    fun complete(key: String) { keys.remove(key) }
}

internal class DeferredStartupControl {
    private var action: String? = null

    fun defer(action: String) {
        if (this.action != SessionService.ACTION_STOP) this.action = action
    }

    fun take(cancelled: Boolean): String? {
        val deferred = action
        action = null
        return if (cancelled) null else deferred
    }
}

/** Settles an operation when the core reports a change; nothing polls it. */
internal class OperationWatch(
    private val on: Executor,
    private val state: () -> OrigamiOperationState,
    private val done: (Result<OrigamiOperationState>) -> Unit,
) {
    private var finished = false

    /** Read the state on the watch's executor: after each Operation event, and once after registering, in case it ended first. */
    fun poke() = on.execute(::check)

    @Synchronized private fun check() {
        if (finished) return
        val result = runCatching(state)
        if (result.getOrNull() == OrigamiOperationState.Running) return
        finished = true
        done(result)
    }
}

internal class SessionRecord(
    val key: String,
    val notificationId: Int,
    val network: SessionNetwork,
) {
    val token = UUID.randomUUID().toString()
    val audio = AudioFocusState()
    val generation = audio.begin()
    val stop = SessionStopState()
    val startupControl = DeferredStartupControl()
    val stateRefresh = CoalescedRefresh()
    val runStatePublication = CoalescedRefresh()

    // The start's core handles and applied output state belong to the service worker.
    var operation: OrigamiOperation? = null
    @Volatile var watch: OperationWatch? = null
    // The stop's belong to the stopper; onDestroy reads them on the worker.
    @Volatile var stopOperation: OrigamiOperation? = null
    @Volatile var stopWatch: OperationWatch? = null
    /** Whether the core was last told to hold host output silent for focus or run state; the person's mute is the core's. */
    var outputMuted = true
    var exitReceiptAttempted = false
    var interruptionCountBeforeStart: ULong? = null
    var started = false
    @Volatile var running: Boolean? = null
    @Volatile var finishing = false
    @Volatile var cancelStart = false
    @Volatile var ready = false
    @Volatile var name: String? = null
    @Volatile var saving = false
    @Volatile var pauseReason: PauseReason? = null
    @Volatile var audioError: String? = null
    /** The person's last mute request, for the focus-denied notice; the core's view is what menus show. */
    @Volatile var userMuted = false
    /** The engine to start on and move to, none for the machine's own, with its part for each of [standIns] for this run. */
    var engine: String? = null
    var standIns = emptyList<String>()

    fun cancelRefreshes() {
        stateRefresh.cancel()
        runStatePublication.cancel()
    }
}

internal class SessionRecords(private val openDns: () -> Closeable) {
    companion object {
        // Ready download notifications use odd IDs in the same untagged namespace.
        private val nextId = AtomicInteger(1000)
    }

    private val records = linkedMapOf<String, SessionRecord>()

    @Synchronized fun begin(key: String): SessionRecord? {
        if (records.containsKey(key)) return null
        val record = SessionRecord(key, nextId.getAndAdd(2), SessionNetwork(openDns))
        records[key] = record
        return record
    }

    @Synchronized fun get(key: String): SessionRecord? = records[key]
    @Synchronized fun all(): List<SessionRecord> = records.values.toList()
    @Synchronized fun remove(record: SessionRecord): Boolean = records.remove(record.key, record)
}

class SessionService : Service() {
    companion object {
        const val ACTION_START = "fans.irix.origami.START"
        const val ACTION_PAUSE = "fans.irix.origami.PAUSE"
        const val ACTION_RESUME = "fans.irix.origami.RESUME"
        const val ACTION_STOP = "fans.irix.origami.STOP"
        const val ACTION_RESET = "fans.irix.origami.RESET"
        const val EXTRA_MACHINE = "machine"
        const val EXTRA_ENGINE = "engine"
        const val EXTRA_STAND_INS = "stand-ins"
        const val EXTRA_POWER_OFF = "power_off"
        const val EXTRA_STOP_FAILURE = "stop-failure"
        // HardwarePowerOffTest still reads this.
        const val PREFERENCES = PreferenceKeys.FILE
        const val EXTRA_SESSION = "session"
        private const val CHANNEL = "machines"
        private const val GROUP = "running-machines"
        private const val SUMMARY_NOTIFICATION = 1
        // Android sheds a package's notification updates above about five a second, so post at most four.
        private const val MIN_POST_INTERVAL_MS = 250L
        private const val SUMMARY_CANCEL_TRIES = 12
        private const val ANCHOR_REPOST_TRIES = 5
        // A post newer than this may still be queued, so its absence from the shown notifications means nothing.
        private const val POST_SETTLE_MS = 500L

        // A replacement service queues work after the old instance's shutdown.
        private val workerThread = WorkerThread()
        private val worker = ScheduledThreadPoolExecutor(1, workerThread).apply { removeOnCancelPolicy = true }
        // Power off runs apart from the worker, so a core call stuck there cannot hold it back.
        private val stopperThread = WorkerThread("origami-stop")
        private val stopper = ScheduledThreadPoolExecutor(1, stopperThread).apply { removeOnCancelPolicy = true }
        private val readyLookup = LatestLookup(Executors.newSingleThreadExecutor())
    }

    private val main = Handler(Looper.getMainLooper())
    @Volatile private var destroyed = false
    @Volatile private var uiHidden = false
    private val uiVisibility = UiVisibility()
    private val consoleUses = ConsoleUses()
    private val pendingConsoleUse = PendingConsoleUpdates()
    private val pendingConsoleKey = PendingConsoleUpdates()
    @Volatile private var core: OrigamiCore? = null
    // Opening the core copies assets; the binder's own lock guards calls from the main thread.
    private val coreLock = Any()
    private val dns = SharedSessionDns { SessionDns.open(this) }
    private val sessions = SessionRecords(dns::acquire)
    private val startFailures = SessionStartFailureState()
    private val queuedStarts = linkedSetOf<SessionRecord>()
    private val launching = linkedSetOf<SessionRecord>()
    private var foregroundId: Int? = null
    @Volatile private var lastStartId = 0
    private var summaryPosted = false
    private val postedSignatures = mutableMapOf<Int, String>()
    private val postTimes = ArrayDeque<Long>()
    private val postedAt = mutableMapOf<Int, Long>()
    private var anchorRepostTries = 0
    private var lastPostAt = 0L
    private var summaryCancelTries = 0
    private val flushNotifications = Runnable { flushNotifications() }
    @Volatile private var thermalStatus = PowerManager.THERMAL_STATUS_NONE
    private var headroom = Float.NaN
    private var pollingHeadroom = false
    private var batteryLow = false
    private val powerManager by lazy { getSystemService(PowerManager::class.java) }
    private val preferences by lazy { getSharedPreferences(PreferenceKeys.FILE, MODE_PRIVATE) }
    private val notifications by lazy { getSystemService(NotificationManager::class.java) }
    private val audioManager by lazy { getSystemService(AudioManager::class.java) }
    private val exitEvidence by lazy { AndroidExitEvidenceStore(this) }
    private val listeners = CopyOnWriteArraySet<() -> Unit>()
    private val libraryRefresh = CoalescedRefresh()
    private val listenerRefresh = CoalescedRefresh()
    private val binder = LocalBinder()
    private var focusGeneration = 0L
    private var focusRequest: AudioFocusRequest? = null
    private var focused = false
    private var focusDenied = false

    private val thermalListener = PowerManager.OnThermalStatusChangedListener { status ->
        thermalStatus = status
        refreshNotifications()
        reconcileAutomaticPause()
    }

    private val pollHeadroom = object : Runnable {
        override fun run() {
            if (destroyed || !pollingHeadroom) return
            val wasHot = headroom > 1f
            headroom = powerManager.getThermalHeadroom(0)
            if (wasHot != (headroom > 1f)) refreshNotifications()
            main.postDelayed(this, 30_000)
        }
    }

    private val batteryReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            val level = intent.getIntExtra(BatteryManager.EXTRA_LEVEL, -1)
            val scale = intent.getIntExtra(BatteryManager.EXTRA_SCALE, 0)
            val plugged = intent.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0) != 0
            val low = !plugged && level >= 0 && scale > 0 && level * 100 <= scale * 15
            if (batteryLow == low) return
            batteryLow = low
            refreshNotifications()
        }
    }

    private val observer = object : OrigamiObserver {
        override fun onEvent(event: OrigamiEvent) {
            if (destroyed) return
            val record = event.machine?.let(sessions::get)
            if (record != null && OrigamiEventKind.OPERATION in event.kinds) {
                record.watch?.poke()
                record.stopWatch?.poke()
            }
            if (record != null && OrigamiEventKind.STATE in event.kinds) {
                record.stateRefresh.post(worker) {
                    if (current(record) && record.operation == null && record.started && !record.saving) {
                        inspectState(record)
                    }
                }
            }
            if (OrigamiEventKind.LIBRARY in event.kinds && startFailures.hasFailures()) {
                libraryRefresh.post(worker) {
                    if (!destroyed) {
                        runCatching { core?.listMachines()?.map { it.key }?.toSet() }
                            .getOrNull()?.let(startFailures::forgetMissing)
                    }
                }
            }
            listenerRefresh.post(mainExecutor) { if (!destroyed) listeners.forEach { it() } }
        }
    }

    override fun onCreate() {
        super.onCreate()
        thermalStatus = powerManager.currentThermalStatus
        powerManager.addThermalStatusListener(mainExecutor, thermalListener)
        notifications.createNotificationChannel(
            NotificationChannel(CHANNEL, origamiLibraryLabel(OrigamiLibraryLabel.RUNNING_MACHINES), NotificationManager.IMPORTANCE_LOW).apply {
                description = origamiAlertText(OrigamiAlertText.SHOWS_EACH_MACHINE_WHILE_IT_RUNS)
            },
        )
        for (posted in notifications.activeNotifications) {
            if (posted.notification.channelId == CHANNEL) notifications.cancel(posted.id)
        }
        val filter = IntentFilter(Intent.ACTION_BATTERY_CHANGED)
        if (Build.VERSION.SDK_INT >= 33) registerReceiver(batteryReceiver, filter, RECEIVER_NOT_EXPORTED)
        else registerReceiver(batteryReceiver, filter)
    }

    private fun current(record: SessionRecord): Boolean =
        !destroyed && !record.finishing && sessions.get(record.key) === record

    private fun onMain(record: SessionRecord, action: () -> Unit) {
        main.post { if (current(record)) action() }
    }

    inner class LocalBinder : Binder() {
        fun isCurrentSession(key: String, token: String?): Boolean = token != null && sessions.get(key)?.token == token
        fun audioErrorFor(key: String): String? = sessions.get(key)?.audioError
        fun owns(key: String): Boolean = sessions.get(key) != null
        fun mutedFor(key: String): Boolean = sessions.get(key)?.userMuted == true
        /** When the service last posted notifications, in elapsedRealtime milliseconds, for tests of the post rate. */
        fun notificationPostTimes(): List<Long> = synchronized(postTimes) { postTimes.toList() }
        fun setMuted(key: String, muted: Boolean) {
            val record = sessions.get(key) ?: return
            onMain(record) {
                record.userMuted = muted
                applyUserMute(record, muted)
                refreshNotifications()
            }
        }

        fun addListener(listener: () -> Unit) { listeners.add(listener) }
        fun removeListener(listener: () -> Unit) { listeners.remove(listener) }
        fun thermalNoticeFor(key: String): String? = sessions.get(key)?.let(::thermalNotice)
        internal fun startFailureFor(key: String): String? = startFailures.forKey(key)
        internal fun stopFailureFor(key: String): StopFailure? = sessions.get(key)?.stop?.failure

        internal fun forceQuit(key: String, confirmation: StopFailure) {
            val record = sessions.get(key) ?: return
            onMain(record) {
                if (record.ready && record.stop.beginForce(confirmation)) requestStop(record, OrigamiStopKind.FORCE)
            }
        }

        internal fun liveForceQuitConfirmation(key: String, onResult: (LiveForceQuitConfirmation?) -> Unit) {
            val record = sessions.get(key)
            if (record == null) {
                main.post { onResult(null) }
                return
            }
            checkLiveForForceQuit(record) { live -> onResult(if (live) record.stop.offerLiveForceQuit() else null) }
        }

        internal fun forceQuit(key: String, confirmation: LiveForceQuitConfirmation) {
            val record = sessions.get(key) ?: return
            checkLiveForForceQuit(record) { live ->
                if (live && record.stop.beginLiveForce(confirmation)) requestStop(record, OrigamiStopKind.FORCE)
            }
        }

        @Synchronized fun onUiVisible(owner: Any) {
            uiVisibility.visible(owner)
            uiHidden = uiVisibility.hidden
            reconcileAutomaticPause()
        }

        @Synchronized fun onUiReplaced(owner: Any) {
            uiVisibility.replaced(owner)
            uiHidden = uiVisibility.hidden
        }

        @Synchronized fun onUiHidden(owner: Any) {
            uiVisibility.hidden(owner)
            uiHidden = uiVisibility.hidden
            reconcileAutomaticPause()
        }

        @Synchronized fun onConsoleUse(owner: Any, key: String, focused: Boolean, selected: Boolean, scrolled: Boolean, waiting: Boolean) {
            consoleUses.set(owner, ConsoleUse(key, focused, selected, scrolled, waiting))?.let(::applyConsoleUse)
            applyConsoleUse(key)
        }

        @Synchronized fun onConsoleClosed(owner: Any) {
            val key = consoleUses.remove(owner) ?: return
            applyConsoleUse(key)
        }

        @Synchronized fun onConsoleKeyed(key: String) {
            if (!pendingConsoleKey.schedule(key)) return
            var started = false
            withCore(onFailure = { synchronized(this) { if (!started) pendingConsoleKey.complete(key) } }) {
                synchronized(this) { started = true; pendingConsoleKey.complete(key) }
                it.openMachine(key).use { machine -> machine.consoleKeyed() }
            }
        }

        private fun applyConsoleUse(key: String) {
            if (!pendingConsoleUse.schedule(key)) return
            var started = false
            withCore(onFailure = { synchronized(this) { if (!started) pendingConsoleUse.complete(key) } }) { core ->
                val use = synchronized(this) {
                    started = true
                    pendingConsoleUse.complete(key)
                    consoleUses.forMachine(key)
                }
                core.openMachine(key).use { machine -> machine.setConsoleUse(use.focused, use.selected, use.scrolled, use.waiting) }
            }
        }

        internal fun readyDisks(offering: String, onResult: (Result<List<OrigamiReadyDisk>>) -> Unit): LookupCancellation {
            val cancellation = LookupCancellation()
            withCore(onFailure = { failure ->
                if (!destroyed && !cancellation.isCancelled()) onResult(Result.failure(failure))
            }) { current ->
                if (!destroyed && !cancellation.isCancelled()) readyLookup.submit(cancellation) {
                    if (destroyed) return@submit
                    val result = runCatching { current.readyDisks(offering) }
                    if (!destroyed && !cancellation.isCancelled()) onResult(result)
                }
            }
            return cancellation
        }

        internal fun startCancellation(key: String): (() -> Unit)? {
            val record = sessions.get(key)?.takeIf { current(it) && !it.ready } ?: return null
            return {
                record.cancelStart = true
                worker.execute {
                    if (current(record) && !record.ready) {
                        if (queuedStarts.remove(record)) finish(record)
                        else if (record in launching) runCatching { record.operation?.cancel() }.onFailure(::logActionFailure)
                        core?.let(::launchPending)
                    }
                }
            }
        }

        fun withCore(
            onFailure: (Exception) -> Unit = {},
            on: ScheduledThreadPoolExecutor = worker,
            action: (OrigamiCore) -> Unit,
        ) {
            on.execute {
                if (destroyed) {
                    onFailure(IllegalStateException("The machine service has stopped"))
                    return@execute
                }
                try {
                    val current = core ?: synchronized(coreLock) {
                        if (destroyed) throw IllegalStateException("The machine service has stopped")
                        core ?: run {
                            val data = File(filesDir, "qemu")
                            val digest = copyQemuRuntimeData(assets, data)
                            openAndroidCore(
                                File(filesDir, "machines").absolutePath,
                                applicationInfo.nativeLibraryDir,
                                data.absolutePath,
                                digest,
                                cacheDir.absolutePath,
                                observer,
                                androidMediaCache(cacheDir, noBackupFilesDir).absolutePath,
                            ).also { core = it }
                        }
                    }
                    action(current)
                } catch (failure: Exception) {
                    onFailure(failure)
                }
            }
        }
    }

    private fun checkLiveForForceQuit(record: SessionRecord, onResult: (Boolean) -> Unit) {
        fun available(): Boolean = current(record) && record.ready && !record.saving
        if (!available()) {
            main.post { onResult(false) }
            return
        }
        binder.withCore(onFailure = { failure ->
            logActionFailure(failure)
            main.post { onResult(false) }
        }) { core ->
            val live = available() && core.openMachine(record.key).use { machine ->
                val state = machine.view().state
                state == OrigamiMachineState.RUNNING || state == OrigamiMachineState.PAUSED
            }
            main.post { onResult(live && available()) }
        }
    }

    override fun onBind(intent: Intent): IBinder = binder

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        lastStartId = startId
        val key = intent?.getStringExtra(EXTRA_MACHINE)
        if (intent == null || key == null) {
            if (intent?.action == ACTION_START) satisfyForegroundRequest()
            if (sessions.all().isEmpty()) stopSelfResult(startId)
            return START_NOT_STICKY
        }
        if (intent.action == ACTION_START) {
            val begun = sessions.begin(key)
            if (begun == null) satisfyForegroundRequest()
            begun?.let { record ->
                record.engine = intent.getStringExtra(EXTRA_ENGINE)
                record.standIns = intent.getStringArrayExtra(EXTRA_STAND_INS).orEmpty().toList()
                startFailures.begin(key, record.notificationId.toLong())
                try {
                    refreshNotifications()
                    binder.withCore(onFailure = { failStart(record, it) }) { current ->
                        queuedStarts.add(record)
                        launchPending(current)
                    }
                } catch (failure: Exception) {
                    worker.execute { failStart(record, failure) }
                }
            }
            return START_NOT_STICKY
        }
        val record = sessions.get(key)?.takeIf(::current)
        if (record == null) {
            if (sessions.all().isEmpty()) stopSelfResult(startId)
            return START_NOT_STICKY
        }
        if (intent.hasExtra(EXTRA_SESSION) && intent.getStringExtra(EXTRA_SESSION) != record.token) {
            return START_NOT_STICKY
        }
        if (record.ready) dispatchControl(record, intent.action) else deferStartupControl(record, intent.action)
        return START_NOT_STICKY
    }

    private fun deferStartupControl(record: SessionRecord, action: String?) {
        if (action == null || (action != ACTION_PAUSE && action != ACTION_STOP) || record.cancelStart) return
        val stop = action == ACTION_STOP
        binder.withCore(onFailure = ::logActionFailure, on = if (stop) stopper else worker) { core ->
            if (!current(record) || record.cancelStart) return@withCore
            val state = core.openMachine(record.key).use { it.view().state }
            if (state != OrigamiMachineState.RUNNING && state != OrigamiMachineState.PAUSED) return@withCore
            onMain(record) {
                if (record.cancelStart) return@onMain
                // A running machine can power off before the worker has published it.
                if (record.ready || stop) dispatchControl(record, action) else record.startupControl.defer(action)
            }
        }
    }

    private fun dispatchControl(record: SessionRecord, action: String?) {
        when (action) {
            ACTION_STOP -> if (record.stop.beginClean()) requestStop(record, OrigamiStopKind.CLEAN)
            ACTION_PAUSE, ACTION_RESUME, ACTION_RESET -> {
                if (!record.saving) binder.withCore(onFailure = ::logActionFailure) { core ->
                    if (!current(record) || record.saving) return@withCore
                    core.openMachine(record.key).use { machine ->
                        when (action) {
                            ACTION_PAUSE -> pauseSession(record, machine, PauseReason.USER)
                            ACTION_RESUME -> resumeSession(record, machine)
                            ACTION_RESET -> machine.control(OrigamiControl.RESET)
                        }
                    }
                }
            }
        }
    }

    private fun launchPending(core: OrigamiCore) {
        while (!destroyed) {
            val record = queuedStarts.firstOrNull() ?: return
            queuedStarts.remove(record)
            if (!current(record)) continue
            if (record.cancelStart) {
                finish(record)
                continue
            }
            try {
                val operation = core.openMachine(record.key).use { machine ->
                    val view = machine.view()
                    record.name = view.name
                    onMain(record, ::refreshNotifications)
                    core.setAndroidMemoryInfo(androidHostMemory(this))
                    requireStartable(machine.startProblem())
                    record.interruptionCountBeforeStart = runCatching { machine.interruption()?.count ?: 0uL }
                        .onFailure(::logActionFailure).getOrNull()
                    record.network.start(machine.settings().network.hostDns) {
                        if (record.cancelStart) null else machine.startOn(record.engine, record.standIns)
                    }
                }
                if (operation == null) {
                    finish(record)
                    continue
                }
                launching.add(record)
                watchOperation(record, operation) { result ->
                    launching.remove(record)
                    result.fold(
                        onSuccess = { state ->
                            if (state is OrigamiOperationState.Failed) Log.w("Origami", state.message)
                            when (launchOutcome(state)) {
                                LaunchOutcome.STARTED -> {
                                    record.started = true
                                    inspectState(record, onStart = true)
                                }
                                LaunchOutcome.ENDED -> finish(record)
                            }
                        },
                        onFailure = { failure ->
                            logActionFailure(failure)
                            record.started = true
                            inspectState(record, onStart = true)
                        },
                    )
                    launchPending(core)
                }
                if (record.cancelStart) runCatching(operation::cancel).onFailure(::logActionFailure)
            } catch (failure: Exception) {
                failStart(record, failure)
            }
        }
    }

    private fun failStart(record: SessionRecord, failure: Exception) {
        if (!current(record)) return
        logActionFailure(failure)
        if (!record.cancelStart) startFailures.fail(
            record.key, record.notificationId.toLong(), failureMessage(failure, OrigamiAndroidError.COULD_NOT_PREPARE_THE_MACHINE),
        )
        finish(record)
    }

    private fun watchOperation(
        record: SessionRecord,
        operation: OrigamiOperation,
        stop: Boolean = false,
        done: (Result<OrigamiOperationState>) -> Unit,
    ) {
        val on = if (stop) stopper else worker
        val watch = OperationWatch({ task -> on.execute { if (current(record)) task.run() } }, operation::state) { result ->
            if (stop) { record.stopOperation = null; record.stopWatch = null }
            else { record.operation = null; record.watch = null }
            runCatching(operation::close).onFailure(::logActionFailure)
            done(result)
        }
        if (stop) { record.stopOperation = operation; record.stopWatch = watch }
        else { record.operation = operation; record.watch = watch }
        watch.poke()
    }

    private fun requestStop(record: SessionRecord, how: OrigamiStopKind) {
        record.saving = true
        refreshNotifications()
        Log.i("Origami", "power off ($how) requested")
        watchStop(record, how, 1)
        val unavailable = origamiAlert(
            OrigamiAlertKind.PowerOffFailed(listOf(record.name ?: record.key)), OrigamiPlatform.ANDROID,
        ).body
        fun failed(message: String) {
            onMain(record) {
                record.saving = false
                record.stop.failed(message)
                refreshNotifications()
                worker.execute { if (current(record)) inspectState(record) }
            }
        }
        val onFailure: (Exception) -> Unit = {
            logActionFailure(it)
            failed((it as? CoreException)?.let { core -> origamiErrorInfo(core).message } ?: unavailable)
        }
        binder.withCore(onFailure = onFailure, on = stopper) { core ->
            if (!current(record)) return@withCore
            val operation = core.openMachine(record.key).use { it.stop(how) }
            Log.i("Origami", "power off ($how) sent to the machine")
            watchOperation(record, operation, stop = true) { result ->
                when (val state = result.getOrNull()) {
                    OrigamiOperationState.Succeeded -> {
                        Log.i("Origami", "power off ($how) finished")
                        finish(record)
                    }
                    is OrigamiOperationState.Failed -> {
                        Log.w("Origami", state.message)
                        failed(state.message)
                    }
                    else -> {
                        result.exceptionOrNull()?.let(::logActionFailure)
                        failed(unavailable)
                    }
                }
            }
        }
    }

    // A power off that never ends was silent; every 10 s say what both threads are doing.
    private fun watchStop(record: SessionRecord, how: OrigamiStopKind, round: Int) {
        main.postDelayed({
            if (current(record) && record.saving) {
                Log.w("Origami", "power off ($how) still waiting after ${round * 10} s; " +
                    "${stopperThread.describe()}; ${workerThread.describe()}")
                watchStop(record, how, round + 1)
            }
        }, 10_000)
    }

    private fun inspectState(record: SessionRecord, onStart: Boolean = false) {
        try {
            core?.openMachine(record.key)?.use { machine ->
                val state = machine.view().state
                when (state) {
                    OrigamiMachineState.NOT_RUNNING, OrigamiMachineState.EXITED -> finish(record)
                    OrigamiMachineState.RUNNING, OrigamiMachineState.PAUSED -> {
                        if (!preferences.getBoolean(PreferenceKeys.NOTIFICATION_HAS_RUN, false)) {
                            preferences.edit().putBoolean(PreferenceKeys.NOTIFICATION_HAS_RUN, true).apply()
                        }
                        if (onStart && state == OrigamiMachineState.RUNNING) {
                            val reason = automaticPause(preferences.getBoolean(PreferenceKeys.PAUSE_IN_BACKGROUND, false), uiHidden, thermalStatus)
                            if (reason != null) {
                                runCatching { pauseSession(record, machine, reason) }
                                    .onSuccess { return }.onFailure(::logActionFailure)
                            }
                        }
                        publishRunState(record, state == OrigamiMachineState.RUNNING)
                    }
                    else -> Unit
                }
            }
        } catch (failure: Exception) {
            logActionFailure(failure)
        }
    }

    private fun pauseSession(record: SessionRecord, machine: OrigamiMachine, reason: PauseReason) {
        val state = machine.view().state
        if (state != OrigamiMachineState.RUNNING) {
            if (state == OrigamiMachineState.PAUSED && record.pauseReason == PauseReason.BACKGROUND &&
                reason != PauseReason.BACKGROUND) {
                record.pauseReason = reason
                onMain(record, ::refreshNotifications)
            }
            if (state == OrigamiMachineState.PAUSED) publishRunState(record, false)
            if (state == OrigamiMachineState.EXITED || state == OrigamiMachineState.NOT_RUNNING) finish(record)
            return
        }
        pauseAudio({ machine.control(OrigamiControl.PAUSE) }, {
            try {
                applyOutputSilence(record, machine, true)
            } catch (failure: Exception) {
                reportAudioError(record, failure)
            }
        }) {
            record.pauseReason = reason
            publishRunState(record, false)
        }
    }

    private fun resumeSession(record: SessionRecord, machine: OrigamiMachine) {
        if (machine.view().state != OrigamiMachineState.PAUSED ||
            thermalStatus >= PowerManager.THERMAL_STATUS_CRITICAL) return
        resumeAudio({
            try {
                applyOutputSilence(record, machine, true)
            } catch (failure: Exception) {
                reportAudioError(record, failure)
                throw failure
            }
        }, { machine.control(OrigamiControl.RESUME) }) {
            record.pauseReason = null
            publishRunState(record, true)
        }
    }

    private fun reconcileAutomaticPause() {
        worker.execute {
            if (destroyed) return@execute
            val reason = automaticPause(preferences.getBoolean(PreferenceKeys.PAUSE_IN_BACKGROUND, false), uiHidden, thermalStatus)
            for (record in sessions.all()) {
                if (!current(record) || !record.started || record.saving) continue
                try {
                    core?.openMachine(record.key)?.use { machine ->
                        when {
                            reason != null -> pauseSession(record, machine, reason)
                            !uiHidden && record.pauseReason == PauseReason.BACKGROUND -> resumeSession(record, machine)
                        }
                    }
                } catch (failure: Exception) {
                    logActionFailure(failure)
                }
            }
        }
    }

    private fun publishRunState(record: SessionRecord, running: Boolean) {
        record.interruptionCountBeforeStart?.let { count ->
            record.interruptionCountBeforeStart = null
            record.exitReceiptAttempted = true
            runCatching { exitEvidence.record(record.key, record.token, count) }.onFailure(::logActionFailure)
        }
        if (record.running == running) return
        record.running = running
        record.runStatePublication.post(mainExecutor) {
            if (!current(record)) return@post
            val latest = record.running == true
            if (record.ready && record.audio.isRunning == latest) {
                // A resume mutes output while waiting for audio reconciliation.
                updateAudioMute(record)
                return@post
            }
            record.ready = true
            if (latest) record.audio.started(record.generation) else record.audio.paused(record.generation)
            reconcileAudio()
            refreshNotifications()
            record.startupControl.take(record.cancelStart)?.let { dispatchControl(record, it) }
        }
    }

    private fun reconcileAudio() {
        val records = sessions.all()
        val running = records.any { it.audio.isRunning }
        if (running && !pollingHeadroom) {
            pollingHeadroom = true
            main.postDelayed(pollHeadroom, 30_000)
        } else if (!running && pollingHeadroom) {
            pollingHeadroom = false
            headroom = Float.NaN
            main.removeCallbacks(pollHeadroom)
        }

        if (running && focusRequest == null) acquireAudioFocus()
        if (!running && focusRequest != null) releaseAudioFocus()
        for (record in records) {
            record.audio.focusChanged(record.generation, focused)
            updateAudioMute(record)
        }
    }

    private fun acquireAudioFocus() {
        val generation = ++focusGeneration
        val request = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
            .setAudioAttributes(AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_GAME)
                .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC).build())
            .setWillPauseWhenDucked(true)
            .setAcceptsDelayedFocusGain(true)
            .setOnAudioFocusChangeListener({ change ->
                if (!destroyed && generation == focusGeneration) {
                    focused = change == AudioManager.AUDIOFOCUS_GAIN
                    val wasDenied = focusDenied
                    if (focused) focusDenied = false
                    reconcileAudio()
                    if (wasDenied != focusDenied) refreshNotifications()
                }
            }, main)
            .build()
        focusRequest = request
        val result = runCatching { audioManager.requestAudioFocus(request) }.onFailure(::logActionFailure)
            .getOrDefault(AudioManager.AUDIOFOCUS_REQUEST_FAILED)
        focused = result == AudioManager.AUDIOFOCUS_REQUEST_GRANTED
        focusDenied = result == AudioManager.AUDIOFOCUS_REQUEST_FAILED
        if (focusDenied) Log.w("Origami", "Audio focus was denied")
    }

    private fun releaseAudioFocus() {
        focusGeneration++
        focused = false
        focusDenied = false
        focusRequest?.let { request ->
            runCatching { audioManager.abandonAudioFocusRequest(request) }.onFailure(::logActionFailure)
        }
        focusRequest = null
    }

    private fun updateAudioMute(record: SessionRecord) {
        if (!record.ready || !current(record)) return
        worker.execute {
            val silenced = record.running != true || record.audio.muted
            if (!current(record) || record.outputMuted == silenced) return@execute
            try {
                core?.openMachine(record.key)?.use { applyOutputSilence(record, it, silenced) }
            } catch (failure: Exception) {
                reportAudioError(record, failure)
            }
        }
    }

    private fun applyUserMute(record: SessionRecord, muted: Boolean) {
        worker.execute {
            if (!current(record)) return@execute
            try {
                core?.openMachine(record.key)?.use { it.setHostAudioMuted(muted) }
            } catch (failure: Exception) {
                reportAudioError(record, failure)
            }
        }
    }

    private fun applyOutputSilence(record: SessionRecord, machine: OrigamiMachine, silenced: Boolean) {
        machine.setHostAudioSilenced(silenced)
        record.outputMuted = silenced
        if (record.audioError != null) {
            record.audioError = null
            onMain(record, ::refreshNotifications)
        }
    }

    private fun reportAudioError(record: SessionRecord, failure: Exception) {
        record.audioError = failureMessage(failure, OrigamiAndroidError.AUDIO_OUTPUT_CONTROL_FAILED)
        Log.e("Origami", "Audio output control failed", failure)
        onMain(record, ::refreshNotifications)
    }

    private fun finish(record: SessionRecord) {
        if (!current(record)) return
        record.finishing = true
        // A stop can end a session whose start watch never reports again.
        worker.execute { if (launching.remove(record)) core?.let(::launchPending) }
        record.cancelRefreshes()
        if (record.exitReceiptAttempted) {
            runCatching { exitEvidence.retire(record.key, record.token) }.onFailure(::logActionFailure)
        }
        closeDns(record)
        main.post {
            if (destroyed || !sessions.remove(record)) return@post
            startFailures.end(record.key, record.notificationId.toLong())
            reconcileAudio()
            refreshNotifications()
            notifications.cancel(record.notificationId)
            if (sessions.all().isEmpty()) stopSelfResult(lastStartId)
        }
    }

    private fun closeDns(record: SessionRecord) {
        try {
            record.network.close()
        } catch (failure: Exception) {
            Log.e("Origami", "Could not close the DNS endpoint", failure)
        }
    }

    private fun logActionFailure(failure: Throwable) {
        Log.e("Origami", "Machine action failed", failure)
    }

    private fun thermalNotice(record: SessionRecord): String? {
        val name = record.name ?: origamiUiString(OrigamiUiString.ORIGAMI)
        return when {
            record.pauseReason == PauseReason.THERMAL -> origamiPausedToCool(name)
            record.audio.isRunning && (thermalStatus >= PowerManager.THERMAL_STATUS_SEVERE || headroom > 1f) -> origamiDeviceIsHot(name)
            else -> null
        }
    }

    // startForegroundService needs a startForeground call per request, even for one that starts nothing.
    private fun satisfyForegroundRequest() {
        try {
            if (sessions.all().isNotEmpty()) return refreshNotifications(forceForeground = true)
            val notification = notificationBuilder().setContentTitle(origamiUiString(OrigamiUiString.ORIGAMI)).build()
            if (Build.VERSION.SDK_INT >= 34) {
                startForeground(SUMMARY_NOTIFICATION, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
            } else {
                startForeground(SUMMARY_NOTIFICATION, notification)
            }
            stopForeground(STOP_FOREGROUND_REMOVE)
        } catch (failure: Exception) {
            logActionFailure(failure)
            if (sessions.all().isEmpty()) stopSelfResult(lastStartId)
        }
    }

    private fun refreshNotifications(forceForeground: Boolean = false) {
        if (destroyed) return
        val records = sessions.all()
        val anchor = records.firstOrNull()
        // A new anchor cannot wait: the service must be foreground on it before the old one goes.
        if (anchor == null) {
            if (foregroundId != null) stopForeground(STOP_FOREGROUND_REMOVE)
            foregroundId = null
        } else if (foregroundId != anchor.notificationId || forceForeground) {
            startForegroundOn(anchor, records.size > 1)
        }
        if (!main.hasCallbacks(flushNotifications)) {
            val wait = lastPostAt + MIN_POST_INTERVAL_MS - SystemClock.elapsedRealtime()
            if (wait <= 0) flushNotifications() else main.postDelayed(flushNotifications, wait)
        }
        listeners.forEach { it() }
    }

    private fun startForegroundOn(anchor: SessionRecord, grouped: Boolean) {
        val detail = notification(anchor, grouped)
        if (Build.VERSION.SDK_INT >= 34) {
            startForeground(anchor.notificationId, detail, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
        } else {
            startForeground(anchor.notificationId, detail)
        }
        foregroundId = anchor.notificationId
        notePosted(anchor.notificationId, detail)
    }

    // Posts the latest state at most once every MIN_POST_INTERVAL_MS, and only what differs from the last post.
    private fun flushNotifications() {
        if (destroyed) return
        val records = sessions.all()
        val grouped = records.size > 1
        val wanted = linkedMapOf<Int, Notification>()
        records.forEach { wanted[it.notificationId] = notification(it, grouped) }
        if (grouped) wanted[SUMMARY_NOTIFICATION] = summary(records.size)
        val active = notifications.activeNotifications.associateBy { it.id }
        val now = SystemClock.elapsedRealtime()
        // The user can swipe the anchor away and the system can cancel a child, so forget what is no longer shown.
        postedSignatures.keys.retainAll { it in wanted && (it in active || now - (postedAt[it] ?: 0L) < POST_SETTLE_MS) }
        postedAt.keys.retainAll(wanted.keys)
        val anchor = records.firstOrNull()
        val anchorSettled = anchor != null && now - (postedAt[anchor.notificationId] ?: 0L) >= POST_SETTLE_MS
        val anchorUnheld = anchorSettled && anchor!!.notificationId == foregroundId &&
            ((active[anchor.notificationId]?.notification?.flags ?: 0) and Notification.FLAG_FOREGROUND_SERVICE) == 0
        var again = false
        if (anchorUnheld && anchorRepostTries < ANCHOR_REPOST_TRIES) {
            // The handoff post was dropped, or the anchor was swiped away or cancelled with its group.
            anchorRepostTries++
            startForegroundOn(anchor!!, grouped)
            again = true
        } else {
            if (!anchorUnheld) anchorRepostTries = 0
            val changed = wanted.filter { (id, notification) -> postedSignatures[id] != notificationSignature(notification) }
            changed.entries.firstOrNull()?.let { (id, notification) ->
                notifications.notify(id, notification)
                if (id == SUMMARY_NOTIFICATION) summaryPosted = true
                notePosted(id, notification)
            }
            again = changed.size > 1
        }
        if (!grouped && summaryPosted) again = !cancelSummaryOnceAnchorIsForeground(records, active) || again
        if (again) main.postDelayed(flushNotifications, MIN_POST_INTERVAL_MS)
    }

    // Cancelling the summary takes its group children with it, except one that holds the foreground flag.
    private fun cancelSummaryOnceAnchorIsForeground(records: List<SessionRecord>, active: Map<Int, StatusBarNotification>): Boolean {
        val anchor = records.firstOrNull()
        val held = anchor?.let { active[it.notificationId] }
        if (anchor == null || held != null && held.notification.flags and Notification.FLAG_FOREGROUND_SERVICE != 0) {
            notifications.cancel(SUMMARY_NOTIFICATION)
            summaryPosted = false
            summaryCancelTries = 0
            return true
        }
        // The handoff post was dropped or is still queued; ask again, then leave the summary up rather than lose the anchor.
        if (++summaryCancelTries == SUMMARY_CANCEL_TRIES / 2) startForegroundOn(anchor, false)
        if (summaryCancelTries < SUMMARY_CANCEL_TRIES) return false
        Log.w("Origami", "The foreground notification never showed, so the group summary stays up")
        summaryCancelTries = 0
        return true
    }

    private fun notePosted(id: Int, notification: Notification) {
        postedSignatures[id] = notificationSignature(notification)
        lastPostAt = SystemClock.elapsedRealtime()
        postedAt[id] = lastPostAt
        synchronized(postTimes) {
            postTimes.addLast(lastPostAt)
            if (postTimes.size > 64) postTimes.removeFirst()
        }
    }

    private fun notificationSignature(notification: Notification): String = listOf(
        notification.smallIcon?.resId,
        notification.extras.getCharSequence(Notification.EXTRA_TITLE)?.toString(),
        notification.extras.getCharSequence(Notification.EXTRA_TEXT)?.toString(),
        notification.extras.getCharSequence(Notification.EXTRA_SUB_TEXT)?.toString(),
        notification.extras.getCharSequence(Notification.EXTRA_BIG_TEXT)?.toString(),
        notification.extras.getBoolean(Notification.EXTRA_PROGRESS_INDETERMINATE),
        notification.group,
        notification.actions?.map { it.title.toString() },
    ).toString()

    private fun summary(count: Int): Notification = notificationBuilder()
        .setContentTitle(origamiUiString(OrigamiUiString.ORIGAMI))
        .setContentText(origamiMachinesRunning((count.toString().toUInt())))
        .setGroup(GROUP)
        .setGroupSummary(true)
        .build()

    private fun notificationBuilder() = Notification.Builder(this, CHANNEL)
        .setSmallIcon(android.R.drawable.ic_media_play)
        .setOngoing(true)
        .setOnlyAlertOnce(true)

    private fun notification(record: SessionRecord, grouped: Boolean): Notification {
        fun control(label: String, command: String): Notification.Action {
            val intent = Intent(this, SessionService::class.java).setAction(command).setIdentifier(record.token)
                .putExtra(EXTRA_MACHINE, record.key).putExtra(EXTRA_SESSION, record.token)
            val pending = PendingIntent.getService(this, record.notificationId, intent,
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE)
            return Notification.Action.Builder(null, label, pending).build()
        }
        val stopFailure = record.stop.failure
        fun open(powerOff: Boolean): PendingIntent {
            val intent = Intent(this, MainActivity::class.java)
                .setIdentifier(record.token + if (powerOff) ":power" else ":open")
                .putExtra(EXTRA_MACHINE, record.key)
                .putExtra(EXTRA_SESSION, record.token)
                .putExtra(EXTRA_POWER_OFF, powerOff)
                .putExtra(EXTRA_STOP_FAILURE, stopFailure != null)
                .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP)
            return PendingIntent.getActivity(this, record.notificationId, intent,
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE)
        }
        val name = record.name ?: origamiUiString(OrigamiUiString.ORIGAMI)
        val state = origamiStateLabel(
            when {
                record.saving -> OrigamiShownState.SAVING
                !record.ready -> OrigamiShownState.STARTING
                record.audio.isRunning -> OrigamiShownState.RUNNING
                else -> OrigamiShownState.PAUSED
            },
        ).word
        val batteryNotice = if (batteryLow && record.audio.isRunning) origamiBatteryLow(name) else null
        val audioNotice = when {
            record.audioError != null -> origamiAndroidError(OrigamiAndroidError.AUDIO_OUTPUT_CONTROL_FAILED)
            focusDenied && record.audio.isRunning && !record.userMuted -> origamiAndroidError(OrigamiAndroidError.AUDIO_FOCUS_WAS_DENIED)
            else -> null
        }
        val warning = stopFailure?.message ?: thermalNotice(record) ?: batteryNotice ?: audioNotice
        val paused = record.ready && !record.saving && !record.audio.isRunning
        val builder = notificationBuilder()
            .setSmallIcon(if (paused) android.R.drawable.ic_media_pause else android.R.drawable.ic_media_play)
            .setContentTitle(name)
            .setContentText(warning ?: state)
            .setContentIntent(open(false))
        if (grouped) builder.setGroup(GROUP)
        if (stopFailure != null) {
            builder.setStyle(Notification.BigTextStyle().bigText(stopFailure.message))
        } else if (warning != null) {
            builder.setSubText(state)
        }
        if (record.saving) builder.setProgress(0, 0, true)
        if (record.ready && !record.saving) {
            builder.addAction(
                if (record.audio.isRunning) control(origamiUiString(OrigamiUiString.PAUSE), ACTION_PAUSE)
                else control(origamiUiString(OrigamiUiString.RESUME), ACTION_RESUME),
            )
            if (stopFailure == null) {
                builder.addAction(Notification.Action.Builder(null, origamiUiString(OrigamiUiString.POWER_OFF), open(true)).build())
            }
        }
        return builder.build()
    }

    override fun onDestroy() {
        destroyed = true
        libraryRefresh.cancel()
        listenerRefresh.cancel()
        powerManager.removeThermalStatusListener(thermalListener)
        unregisterReceiver(batteryReceiver)
        main.removeCallbacksAndMessages(null)
        releaseAudioFocus()
        val records = sessions.all()
        records.forEach(SessionRecord::cancelRefreshes)
        if (foregroundId != null) stopForeground(STOP_FOREGROUND_REMOVE)
        if (summaryPosted) notifications.cancel(SUMMARY_NOTIFICATION)
        records.forEach { notifications.cancel(it.notificationId) }
        worker.execute {
            queuedStarts.clear()
            records.forEach { record ->
                record.watch = null
                record.operation?.let {
                    if (record in launching) runCatching(it::cancel).onFailure(::logActionFailure)
                    runCatching(it::close).onFailure(::logActionFailure)
                }
                record.stopWatch = null
                record.stopOperation?.let { runCatching(it::close).onFailure(::logActionFailure) }
            }
            launching.clear()
            synchronized(coreLock) {
                try {
                    core?.shutdown()
                } finally {
                    runCatching { core?.close() }.onFailure(::logActionFailure)
                    core = null
                    records.forEach(::closeDns)
                }
            }
        }
        super.onDestroy()
    }
}
