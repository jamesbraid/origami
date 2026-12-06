package fans.irix.origami

import android.app.ActivityManager
import android.app.ApplicationExitInfo
import android.content.Context
import android.os.Process
import android.os.SystemClock
import android.util.AtomicFile
import java.io.File
import java.io.FileOutputStream
import java.nio.charset.StandardCharsets
import java.util.UUID
import org.json.JSONArray
import org.json.JSONObject

internal data class AndroidSessionReceipt(
    val machineKey: String,
    val sessionToken: String,
    val processId: Int,
    val startedAtWallMs: Long,
    val startedAtElapsedMs: Long,
    val processToken: String,
    val priorInterruptionCount: ULong,
)

internal enum class AndroidExitReason { LOW_MEMORY, USER_REQUESTED, EXCESSIVE_RESOURCE_USAGE, OTHER, SIGNALED, NATIVE_CRASH, UNKNOWN }
internal enum class AndroidExitCause { LOW_MEMORY }
internal enum class AndroidExitMachineState { RUNNING, PAUSED, STARTING, NOT_RUNNING, EXITED, UNKNOWN }

internal data class AndroidProcessExitObservation(
    val processId: Int,
    val exitAtWallMs: Long,
    val reason: AndroidExitReason,
    val description: String?,
    val processStateToken: String?,
)

internal data class AndroidCoreInterruption(
    val machineKey: String,
    val state: AndroidExitMachineState,
    val detail: String?,
    val interruptionCount: ULong?,
)

internal data class AndroidProcessExitEvidence(
    val machineKey: String,
    val sessionToken: String,
    val processId: Int,
    val exitAtWallMs: Long,
    val cause: AndroidExitCause?,
    val description: String?,
)

internal fun matchAndroidProcessExits(
    receipts: List<AndroidSessionReceipt>,
    exits: List<AndroidProcessExitObservation>,
    core: List<AndroidCoreInterruption>,
    nowWallMs: Long = System.currentTimeMillis(),
    nowElapsedMs: Long = SystemClock.elapsedRealtime(),
): List<AndroidProcessExitEvidence> {
    val eligible = core.asSequence()
        .filter { it.state == AndroidExitMachineState.NOT_RUNNING || it.state == AndroidExitMachineState.EXITED }
        .filter { !it.detail.isNullOrBlank() && it.interruptionCount != null }
        .associateBy { it.machineKey }
    return receipts.mapNotNull { receipt ->
        if (receipt.processId <= 0 || !receiptSharesCurrentTimebase(receipt, nowWallMs, nowElapsedMs)) return@mapNotNull null
        val machine = eligible[receipt.machineKey] ?: return@mapNotNull null
        if (machine.interruptionCount!! <= receipt.priorInterruptionCount) return@mapNotNull null
        val exit = exits.asSequence()
            .filter {
                it.processId == receipt.processId && it.exitAtWallMs > receipt.startedAtWallMs &&
                    it.processStateToken == receipt.processToken
            }
            .minByOrNull { it.exitAtWallMs } ?: return@mapNotNull null
        val cause = androidExitCause(exit.reason)
        AndroidProcessExitEvidence(
            receipt.machineKey,
            receipt.sessionToken,
            receipt.processId,
            exit.exitAtWallMs,
            cause,
            if (cause != null) exit.description?.take(MAX_EXIT_DESCRIPTION_LENGTH) else null,
        )
    }
}

private fun androidExitCause(reason: AndroidExitReason): AndroidExitCause? =
    if (reason == AndroidExitReason.LOW_MEMORY) AndroidExitCause.LOW_MEMORY else null

internal fun receiptSharesCurrentTimebase(
    receipt: AndroidSessionReceipt, nowWallMs: Long, nowElapsedMs: Long,
): Boolean {
    val wallAge = nowWallMs - receipt.startedAtWallMs
    val elapsedAge = nowElapsedMs - receipt.startedAtElapsedMs
    return wallAge >= 0 && elapsedAge >= 0 &&
        (if (wallAge >= elapsedAge) wallAge - elapsedAge else elapsedAge - wallAge) <= MAX_CLOCK_DRIFT_MS
}

internal fun recordSessionReceipt(
    receipts: List<AndroidSessionReceipt>, receipt: AndroidSessionReceipt,
): List<AndroidSessionReceipt> = (receipts.filterNot { it.machineKey == receipt.machineKey } + receipt)
    .sortedBy { it.startedAtWallMs }
    .takeLast(MAX_LIVE_SESSION_RECEIPTS)

internal fun retireSessionReceipt(
    receipts: List<AndroidSessionReceipt>, machineKey: String, sessionToken: String,
): List<AndroidSessionReceipt> = receipts.filterNot {
    it.machineKey == machineKey && it.sessionToken == sessionToken
}

internal fun historicalAndroidProcessExits(manager: ActivityManager, packageName: String): List<AndroidProcessExitObservation> {
    val history = manager.getHistoricalProcessExitReasons(packageName, 0, MAX_EXIT_HISTORY)
    return history.orEmpty().map { info ->
        AndroidProcessExitObservation(
            processId = info.pid,
            exitAtWallMs = info.timestamp,
            reason = when (info.reason) {
                ApplicationExitInfo.REASON_LOW_MEMORY -> AndroidExitReason.LOW_MEMORY
                ApplicationExitInfo.REASON_USER_REQUESTED -> AndroidExitReason.USER_REQUESTED
                ApplicationExitInfo.REASON_EXCESSIVE_RESOURCE_USAGE -> AndroidExitReason.EXCESSIVE_RESOURCE_USAGE
                ApplicationExitInfo.REASON_OTHER -> AndroidExitReason.OTHER
                ApplicationExitInfo.REASON_SIGNALED -> AndroidExitReason.SIGNALED
                ApplicationExitInfo.REASON_CRASH_NATIVE -> AndroidExitReason.NATIVE_CRASH
                else -> AndroidExitReason.UNKNOWN
            },
            description = info.description?.take(MAX_EXIT_DESCRIPTION_LENGTH),
            processStateToken = info.processStateSummary?.takeIf { it.size <= MAX_PROCESS_TOKEN_LENGTH }
                ?.toString(StandardCharsets.UTF_8),
        )
    }
}

internal class AndroidExitEvidenceStore(context: Context) {
    private val file = AtomicFile(File(context.noBackupFilesDir, RECEIPT_FILE))
    private val manager = context.getSystemService(ActivityManager::class.java)

    fun liveReceipts(): List<AndroidSessionReceipt> = synchronized(STORE_LOCK) {
        val receipts = try {
            val root = JSONArray(String(file.readFully(), StandardCharsets.UTF_8))
            (0 until root.length()).mapNotNull { index -> root.optJSONObject(index)?.toReceipt() }
                .takeLast(MAX_LIVE_SESSION_RECEIPTS)
        } catch (_: Exception) {
            emptyList()
        }
        receipts.filter { receiptSharesCurrentTimebase(it, System.currentTimeMillis(), SystemClock.elapsedRealtime()) }
    }

    fun record(machineKey: String, sessionToken: String, priorInterruptionCount: ULong): AndroidSessionReceipt? = synchronized(STORE_LOCK) {
        liveReceipts().firstOrNull { it.machineKey == machineKey && it.sessionToken == sessionToken }?.let { return@synchronized it }
        val processManager = manager ?: return@synchronized null
        if (machineKey.isBlank() || machineKey.length > MAX_MACHINE_KEY_LENGTH ||
            sessionToken.isBlank() || sessionToken.length > MAX_SESSION_TOKEN_LENGTH) return@synchronized null
        if (!processStateSummarySet) {
            try {
                processManager.setProcessStateSummary(PROCESS_TOKEN.toByteArray(StandardCharsets.UTF_8))
            } catch (_: Exception) {
                return@synchronized null
            }
            processStateSummarySet = true
        }
        val receipt = AndroidSessionReceipt(
            machineKey = machineKey,
            sessionToken = sessionToken,
            processId = Process.myPid(),
            startedAtWallMs = System.currentTimeMillis(),
            startedAtElapsedMs = SystemClock.elapsedRealtime(),
            processToken = PROCESS_TOKEN,
            priorInterruptionCount = priorInterruptionCount,
        )
        if (receipt.processId <= 0) return@synchronized null
        receipt.takeIf { write(recordSessionReceipt(liveReceipts(), it)) }
    }

    fun retire(machineKey: String, sessionToken: String): Boolean = synchronized(STORE_LOCK) {
        val live = liveReceipts()
        val next = retireSessionReceipt(live, machineKey, sessionToken)
        next.size == live.size || write(next)
    }

    fun retire(evidence: AndroidProcessExitEvidence): Boolean = retire(evidence.machineKey, evidence.sessionToken)

    private fun write(receipts: List<AndroidSessionReceipt>): Boolean {
        var output: FileOutputStream? = null
        return try {
            output = file.startWrite()
            val json = JSONArray().apply { receipts.forEach { put(it.toJson()) } }
            output.write(json.toString().toByteArray(StandardCharsets.UTF_8))
            output.fd.sync()
            file.finishWrite(output)
            true
        } catch (_: Exception) {
            try { output?.let(file::failWrite) } catch (_: Exception) { }
            false
        }
    }

    private fun AndroidSessionReceipt.toJson() = JSONObject()
        .put("key", machineKey)
        .put("session", sessionToken)
        .put("pid", processId)
        .put("wall", startedAtWallMs)
        .put("elapsed", startedAtElapsedMs)
        .put("process", processToken)
        .put("interruptionCount", priorInterruptionCount.toString())

    private fun JSONObject.toReceipt(): AndroidSessionReceipt? {
        val key = optString("key").takeIf { it.isNotBlank() && it.length <= MAX_MACHINE_KEY_LENGTH } ?: return null
        val session = optString("session").takeIf { it.isNotBlank() && it.length <= MAX_SESSION_TOKEN_LENGTH } ?: return null
        val pid = optInt("pid").takeIf { it > 0 } ?: return null
        val wall = optLong("wall").takeIf { it > 0 } ?: return null
        val elapsed = optLong("elapsed").takeIf { it > 0 } ?: return null
        val process = optString("process").takeIf { it.isNotBlank() && it.length <= MAX_PROCESS_TOKEN_LENGTH } ?: return null
        val interruptionCount = optString("interruptionCount").toULongOrNull() ?: return null
        return AndroidSessionReceipt(key, session, pid, wall, elapsed, process, interruptionCount)
    }

    private companion object {
        const val RECEIPT_FILE = "android-exit-receipts.json"
        const val MAX_MACHINE_KEY_LENGTH = 256
        const val MAX_SESSION_TOKEN_LENGTH = 128
        val STORE_LOCK = Any()
        val PROCESS_TOKEN = UUID.randomUUID().toString()
        var processStateSummarySet = false
    }
}

private const val MAX_CLOCK_DRIFT_MS = 5_000L
private const val MAX_PROCESS_TOKEN_LENGTH = 128
private const val MAX_LIVE_SESSION_RECEIPTS = 32
private const val MAX_EXIT_HISTORY = 32
private const val MAX_EXIT_DESCRIPTION_LENGTH = 1024
