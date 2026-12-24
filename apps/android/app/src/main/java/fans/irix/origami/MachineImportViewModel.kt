package fans.irix.origami

import android.app.Application
import android.app.job.JobScheduler
import android.os.Build
import android.content.ClipData
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.net.Uri
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import java.io.File
import java.io.IOException
import java.util.UUID
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.Executor
import java.util.concurrent.Executors
import java.util.concurrent.RejectedExecutionException
import java.util.concurrent.ThreadPoolExecutor
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import uniffi.origami_ffi.OrigamiCore
import uniffi.origami_ffi.OrigamiCreateRequest
import uniffi.origami_ffi.OrigamiDriveKind
import uniffi.origami_ffi.OrigamiScsiAddress
import uniffi.origami_ffi.origamiImageVerdict
import uniffi.origami_ffi.OrigamiIdentityRequest
import uniffi.origami_ffi.OrigamiMachine
import uniffi.origami_ffi.OrigamiOperation
import uniffi.origami_ffi.OrigamiOperationState
import uniffi.origami_ffi.OrigamiSystemDisk
import uniffi.origami_ffi.OrigamiAndroidError
import uniffi.origami_ffi.OrigamiTransferLabel
import uniffi.origami_ffi.origamiAndroidError
import uniffi.origami_ffi.origamiTransferLabel

internal enum class CreateFailureField { NAME, DISK, FIRMWARE }

internal class CreateInputException(val field: CreateFailureField, cause: Exception) : IOException(cause.message, cause)

internal inline fun <T> createInput(field: CreateFailureField, action: () -> T): T = try {
    action()
} catch (failure: MediaCancelledException) {
    throw failure
} catch (failure: android.os.OperationCanceledException) {
    throw failure
} catch (failure: Exception) {
    throw CreateInputException(field, failure)
}

internal sealed interface MachineImportResult {
    class Created(val key: String, val warning: String? = null) : MachineImportResult
    class Exported(val key: String, val name: String, val warning: String? = null) : MachineImportResult
    class CdImported(val key: String, val warning: String? = null) : MachineImportResult
    class DiskRepaired(val key: String, val warning: String? = null) : MachineImportResult
    class DiskAdded(val key: String, val warning: String? = null) : MachineImportResult
    class FirmwareRepaired(val key: String, val warning: String? = null) : MachineImportResult
    class ExternalStaged(val selection: ExternalMediaSelection, val warning: String? = null) : MachineImportResult
    class DiskChecked(val warning: String? = null) : MachineImportResult
    class DiskCheckCancelled(val warning: String? = null) : MachineImportResult
    class Cancelled(val warning: String? = null) : MachineImportResult
    class Failed(val message: String, val field: CreateFailureField? = null) : MachineImportResult
}

internal fun transferCleanupWarning(result: MachineImportResult, warning: String): MachineImportResult = when (result) {
    is MachineImportResult.Created -> MachineImportResult.Created(result.key, warning)
    is MachineImportResult.Exported -> MachineImportResult.Exported(result.key, result.name, warning)
    is MachineImportResult.CdImported -> MachineImportResult.CdImported(result.key, warning)
    is MachineImportResult.DiskRepaired -> MachineImportResult.DiskRepaired(result.key, warning)
    is MachineImportResult.DiskAdded -> MachineImportResult.DiskAdded(result.key, warning)
    is MachineImportResult.FirmwareRepaired -> MachineImportResult.FirmwareRepaired(result.key, warning)
    is MachineImportResult.DiskChecked -> MachineImportResult.DiskChecked(warning)
    is MachineImportResult.ExternalStaged -> MachineImportResult.ExternalStaged(result.selection, warning)
    is MachineImportResult.DiskCheckCancelled -> MachineImportResult.DiskCheckCancelled(warning)
    is MachineImportResult.Cancelled -> MachineImportResult.Cancelled(warning)
    is MachineImportResult.Failed -> MachineImportResult.Failed(result.message + "\n" + warning, result.field)
}

internal fun diskCheckTerminalResult(status: OrigamiOperationState): MachineImportResult = when (status) {
    OrigamiOperationState.Succeeded -> MachineImportResult.DiskChecked()
    OrigamiOperationState.Cancelled -> MachineImportResult.DiskCheckCancelled()
    is OrigamiOperationState.Failed -> MachineImportResult.Failed(status.message)
    OrigamiOperationState.Running -> throw IllegalStateException("Disk check is still running")
}

internal enum class MachineTransferKind { CREATE, ARCHIVE_IMPORT, ARCHIVE_EXPORT, CD, DISK_CHECK, DISK_REPAIR, DISK_ADD, EXTERNAL_STAGE, FIRMWARE_REPAIR }

internal sealed interface MachineImportStatus {
    data object Idle : MachineImportStatus
    data object Running : MachineImportStatus
    data object Cancelling : MachineImportStatus
    class AwaitingDiskChoice(val runId: String) : MachineImportStatus

    val active: Boolean get() = this == Running || this == Cancelling || this is AwaitingDiskChoice
    class Finished(val result: MachineImportResult, val kind: MachineTransferKind) : MachineImportStatus
}

internal class MachineImportState {
    private val mutableStatus = MutableStateFlow<MachineImportStatus>(MachineImportStatus.Idle)
    val status = mutableStatus.asStateFlow()

    private var runId: String? = null
    private var kind = MachineTransferKind.CREATE
    private var firmwareCommit = false

    @Synchronized fun begin(id: String = UUID.randomUUID().toString(), kind: MachineTransferKind = MachineTransferKind.CREATE, beforeStart: () -> Unit = {}): Boolean {
        if (mutableStatus.value != MachineImportStatus.Idle) return false
        runId = id
        this.kind = kind
        firmwareCommit = false
        beforeStart()
        mutableStatus.value = MachineImportStatus.Running
        return true
    }

    @Synchronized fun cancel(id: String? = null): Boolean {
        if ((id != null && id != runId) || firmwareCommit) return false
        val current = mutableStatus.value
        if (current != MachineImportStatus.Running && current !is MachineImportStatus.AwaitingDiskChoice) return false
        mutableStatus.value = MachineImportStatus.Cancelling
        return true
    }

    fun cancel(id: String?, executor: Executor, signal: () -> Unit): Boolean {
        if (!cancel(id)) return false
        executor.execute(signal)
        return true
    }

    @Synchronized fun canCancel() = (mutableStatus.value == MachineImportStatus.Running ||
        mutableStatus.value is MachineImportStatus.AwaitingDiskChoice) && !firmwareCommit

    @Synchronized fun awaitDiskChoice(id: String, beforePublish: () -> Unit): Boolean {
        if (runId != id || kind != MachineTransferKind.DISK_ADD || mutableStatus.value != MachineImportStatus.Running) return false
        beforePublish()
        mutableStatus.value = MachineImportStatus.AwaitingDiskChoice(id)
        return true
    }

    @Synchronized fun chooseDisk(id: String, resume: () -> Unit): Boolean {
        val current = mutableStatus.value as? MachineImportStatus.AwaitingDiskChoice ?: return false
        if (current.runId != id || runId != id) return false
        mutableStatus.value = MachineImportStatus.Running
        resume()
        return true
    }

    @Synchronized fun beginFirmwareCommit(): Boolean {
        if (kind != MachineTransferKind.FIRMWARE_REPAIR || mutableStatus.value != MachineImportStatus.Running) return false
        firmwareCommit = true
        return true
    }

    @Synchronized fun isCurrent(id: String) = runId == id && status.value.active

    @Synchronized fun <T> whileRunning(action: () -> T): T? =
        if (mutableStatus.value == MachineImportStatus.Running) action() else null

    fun <T> launchNative(start: () -> T, cancel: (T) -> Unit): T? {
        if (status.value != MachineImportStatus.Running) return null
        return start().also { if (status.value == MachineImportStatus.Cancelling) cancel(it) }
    }

    @Synchronized fun complete(result: MachineImportResult) {
        if (mutableStatus.value.active) mutableStatus.value = MachineImportStatus.Finished(result, kind)
    }

    fun consume(finished: MachineImportStatus.Finished): Boolean =
        mutableStatus.compareAndSet(finished, MachineImportStatus.Idle)

    fun consume(result: MachineImportResult): Boolean {
        val finished = status.value as? MachineImportStatus.Finished ?: return false
        return finished.result === result && consume(finished)
    }
}

internal sealed interface MachineImportSource {
    data class Local(val prom: Uri?, val disk: Uri?) : MachineImportSource
    data class ExternalStage(val reference: ExternalMediaReference) : MachineImportSource
    data class ExternalMachine(val prom: Uri?, val file: File) : MachineImportSource
    data class ExternalCd(val key: String, val drive: String?, val file: File) : MachineImportSource
    data class ExternalDisk(val key: String, val target: OrigamiScsiAddress, val file: File) : MachineImportSource
    data class Ready(val name: String, val prom: Uri?) : MachineImportSource
    data class Archive(val tree: Uri) : MachineImportSource
    data class Export(val key: String, val tree: Uri) : MachineImportSource
    data class Cd(val key: String, val uri: Uri, val drive: String? = null) : MachineImportSource
    data class DiskCheck(val thorough: Boolean) : MachineImportSource
    data class DiskRepair(val key: String, val drive: String, val uri: Uri) : MachineImportSource
    data class DiskAdd(val key: String, val target: OrigamiScsiAddress, val uri: Uri) : MachineImportSource
    data class FirmwareRepair(val key: String, val prom: Uri, val ioProm: Uri?) : MachineImportSource
    data class DiskCopy(val key: String, val engine: String, val drives: List<String>) : MachineImportSource
}

internal fun MachineImportSource.kind(): MachineTransferKind = when (this) {
    is MachineImportSource.Local, is MachineImportSource.Ready, is MachineImportSource.ExternalMachine -> MachineTransferKind.CREATE
    is MachineImportSource.ExternalStage -> MachineTransferKind.EXTERNAL_STAGE
    is MachineImportSource.ExternalCd -> MachineTransferKind.CD
    is MachineImportSource.ExternalDisk -> MachineTransferKind.DISK_ADD
    is MachineImportSource.Archive -> MachineTransferKind.ARCHIVE_IMPORT
    is MachineImportSource.Export -> MachineTransferKind.ARCHIVE_EXPORT
    is MachineImportSource.Cd -> MachineTransferKind.CD
    is MachineImportSource.DiskCheck -> MachineTransferKind.DISK_CHECK
    is MachineImportSource.DiskRepair -> MachineTransferKind.DISK_REPAIR
    is MachineImportSource.DiskAdd, is MachineImportSource.DiskCopy -> MachineTransferKind.DISK_ADD
    is MachineImportSource.FirmwareRepair -> MachineTransferKind.FIRMWARE_REPAIR
}

internal fun readyMachineRequest(name: String, offering: String, engine: String, disk: String, prom: String?, identity: OrigamiIdentityRequest? = null, memoryPerNodeMib: UInt? = null) =
    OrigamiCreateRequest(name, offering, memoryPerNodeMib, null, prom, null, engine, OrigamiSystemDisk.Ready(disk), identity)

internal fun localMachineRequest(name: String, offering: String, engine: String, prom: String?, disk: String?, identity: OrigamiIdentityRequest? = null, memoryPerNodeMib: UInt? = null) =
    OrigamiCreateRequest(name, offering, memoryPerNodeMib, null, prom, null, engine, disk?.let { OrigamiSystemDisk.Image(it, true, true) }, identity)

// A newer run can start only after the queued earlier import has finished.
internal fun importCancellationWorker() = ThreadPoolExecutor(
    1, 1, 0, TimeUnit.SECONDS, ArrayBlockingQueue(1), ThreadPoolExecutor.DiscardOldestPolicy(),
)

internal class MachineImportViewModel private constructor(private val app: Application) {
    companion object {
        @Volatile private var instance: MachineImportViewModel? = null
        fun get(app: Application): MachineImportViewModel = instance ?: synchronized(this) {
            instance ?: MachineImportViewModel(app).also { instance = it }
        }
    }

    private data class Pending(val id: String, val name: String, val offering: String, val engine: String, val source: MachineImportSource, val identity: OrigamiIdentityRequest?, val memoryPerNodeMib: UInt?)
    private var pending: Pending? = null
    private val state = MachineImportState()
    private val external by lazy { ExternalMediaStore(File(app.filesDir, "external-staging")) }
    @Volatile private var transferSource: MachineImportSource? = null
    fun titleString(): OrigamiTransferLabel = when (transferSource) {
        is MachineImportSource.ExternalStage -> OrigamiTransferLabel.IMPORTING_MACHINE
        is MachineImportSource.ExternalMachine -> OrigamiTransferLabel.CREATING_MACHINE
        is MachineImportSource.ExternalCd -> OrigamiTransferLabel.IMPORTING_CD
        is MachineImportSource.ExternalDisk -> OrigamiTransferLabel.ADDING_DISK
        is MachineImportSource.Archive -> OrigamiTransferLabel.IMPORTING_MACHINE
        is MachineImportSource.Export -> OrigamiTransferLabel.EXPORTING_MACHINE
        is MachineImportSource.Cd -> OrigamiTransferLabel.IMPORTING_CD
        is MachineImportSource.DiskCheck -> OrigamiTransferLabel.CHECKING_DOWNLOADED_DISKS
        is MachineImportSource.DiskRepair -> OrigamiTransferLabel.REPAIRING_DISK
        is MachineImportSource.DiskAdd -> OrigamiTransferLabel.ADDING_DISK
        is MachineImportSource.DiskCopy -> OrigamiTransferLabel.COPYING_THE_DISKS
        is MachineImportSource.FirmwareRepair -> OrigamiTransferLabel.REPAIRING_FIRMWARE
        else -> OrigamiTransferLabel.CREATING_MACHINE
    }
    fun progressString(): OrigamiTransferLabel = if (transferSource is MachineImportSource.Local || transferSource is MachineImportSource.Ready || transferSource is MachineImportSource.ExternalMachine) {
        OrigamiTransferLabel.IMPORTING_MACHINE
    } else titleString()
    val status = state.status
    fun canCancel(): Boolean = state.canCancel()
    fun activeFirmwareRepairKey(): String? = if (status.value.active) (transferSource as? MachineImportSource.FirmwareRepair)?.key else null
    fun isDiskCheck(): Boolean = transferSource is MachineImportSource.DiskCheck
    fun activeExternalStage(): Boolean = status.value.active && transferSource is MachineImportSource.ExternalStage
    fun activeExternalMachine(): Boolean = status.value.active && transferSource is MachineImportSource.ExternalMachine
    fun activeCdKey(): String? = if (!status.value.active) null else when (val source = transferSource) {
        is MachineImportSource.Cd -> source.key
        is MachineImportSource.ExternalCd -> source.key
        else -> null
    }
    fun activeDiskRepairKey(): String? = if (status.value.active) (transferSource as? MachineImportSource.DiskRepair)?.key else null
    fun activeDiskAddKey(): String? = if (!status.value.active) null else when (val source = transferSource) {
        is MachineImportSource.DiskAdd -> source.key
        is MachineImportSource.DiskCopy -> source.key
        is MachineImportSource.ExternalDisk -> source.key
        else -> null
    }
    private val main = Handler(Looper.getMainLooper())
    private val cancelWorker = importCancellationWorker()
    private val externalCleanup = ThreadPoolExecutor(1, 1, 0, TimeUnit.SECONDS, ArrayBlockingQueue(1), ThreadPoolExecutor.AbortPolicy())
    @Volatile private var active: Import? = null

    fun start(name: String, offering: String, engine: String, prom: Uri?, disk: Uri?, identity: OrigamiIdentityRequest? = null, memoryPerNodeMib: UInt? = null) =
        start(name, offering, engine, MachineImportSource.Local(prom, disk), identity, memoryPerNodeMib)

    fun startReady(name: String, offering: String, engine: String, disk: String, prom: Uri?, identity: OrigamiIdentityRequest? = null, memoryPerNodeMib: UInt? = null) =
        start(name, offering, engine, MachineImportSource.Ready(disk, prom), identity, memoryPerNodeMib)

    fun startExternalStage(reference: ExternalMediaReference): Boolean =
        start("", "", "", MachineImportSource.ExternalStage(reference))

    fun pendingExternal(): ExternalMediaSelection? = external.pending()
    fun discardExternal(id: String): Boolean = external.discard(id)

    fun discardExternalAsync(id: String, callback: (Result<Boolean>) -> Unit) {
        try {
            externalCleanup.execute {
                val result = runCatching { external.discard(id) }
                main.post { callback(result) }
            }
        } catch (failure: RejectedExecutionException) {
            main.post { callback(Result.failure(failure)) }
        }
    }

    fun startExternalMachine(name: String, offering: String, engine: String, prom: Uri?, selectionId: String, identity: OrigamiIdentityRequest? = null, memoryPerNodeMib: UInt? = null): Boolean =
        startClaimed(selectionId) { file -> start(name, offering, engine, MachineImportSource.ExternalMachine(prom, file), identity, memoryPerNodeMib) }

    fun startExternalCdImport(key: String, selectionId: String): Boolean =
        startClaimed(selectionId) { file -> start("", "", "", MachineImportSource.ExternalCd(key, null, file)) }

    fun startExternalCdReplace(key: String, drive: String, selectionId: String): Boolean =
        startClaimed(selectionId) { file -> start("", "", "", MachineImportSource.ExternalCd(key, drive, file)) }

    fun startExternalDiskAdd(key: String, target: OrigamiScsiAddress, selectionId: String): Boolean =
        startClaimed(selectionId) { file -> start("", "", "", MachineImportSource.ExternalDisk(key, target, file)) }

    @Synchronized private fun startClaimed(id: String, launch: (File) -> Boolean): Boolean {
        if (state.status.value != MachineImportStatus.Idle) return false
        val file = external.claim(id) ?: return false
        if (launch(file)) return true
        external.release(file)
        return false
    }

    fun startArchiveImport(name: String, tree: Uri) =
        start(name, "", "", MachineImportSource.Archive(tree))

    fun startArchiveExport(key: String, name: String, tree: Uri) =
        start(name, "", "", MachineImportSource.Export(key, tree))

    fun startCdImport(key: String, uri: Uri) =
        start("", "", "", MachineImportSource.Cd(key, uri))

    fun startCdReplace(key: String, drive: String, uri: Uri) =
        start("", "", "", MachineImportSource.Cd(key, uri, drive))

    fun startDiskRepair(key: String, drive: String, uri: Uri) =
        start("", "", "", MachineImportSource.DiskRepair(key, drive, uri))

    fun startDiskAdd(key: String, target: OrigamiScsiAddress, uri: Uri) =
        start("", "", "", MachineImportSource.DiskAdd(key, target, uri))

    /** Copies [drives] with what the guest wrote apart from them, and moves the machine to [engine]. */
    fun startDiskCopy(key: String, engine: String, drives: List<String>) =
        start("", "", "", MachineImportSource.DiskCopy(key, engine, drives))

    fun startFirmwareRepair(key: String, prom: Uri, ioProm: Uri? = null): Boolean =
        start("", "", "", MachineImportSource.FirmwareRepair(key, prom, ioProm))

    fun startDiskCheck(thorough: Boolean) = start("", "", "", MachineImportSource.DiskCheck(thorough))

    @Synchronized private fun start(name: String, offering: String, engine: String, source: MachineImportSource, identity: OrigamiIdentityRequest? = null, memoryPerNodeMib: UInt? = null): Boolean {
        val id = UUID.randomUUID().toString()
        if (!state.begin(id, source.kind()) {
                pending = Pending(id, name, offering, engine, source, identity, memoryPerNodeMib)
                transferSource = source
            }) return false
        val uris = when (source) {
            is MachineImportSource.Local -> listOfNotNull(source.prom, source.disk)
            is MachineImportSource.ExternalStage -> listOf(source.reference.uri)
            is MachineImportSource.ExternalMachine -> listOfNotNull(source.prom)
            is MachineImportSource.ExternalCd, is MachineImportSource.ExternalDisk -> emptyList()
            is MachineImportSource.Ready -> listOfNotNull(source.prom)
            is MachineImportSource.Archive -> listOf(source.tree)
            is MachineImportSource.Export -> listOf(source.tree)
            is MachineImportSource.Cd -> listOf(source.uri)
            is MachineImportSource.DiskCheck, is MachineImportSource.DiskCopy -> emptyList()
            is MachineImportSource.DiskRepair -> listOf(source.uri)
            is MachineImportSource.DiskAdd -> listOf(source.uri)
            is MachineImportSource.FirmwareRepair -> listOfNotNull(source.prom, source.ioProm)
        }
        val intent = Intent(app, MachineImportService::class.java).setAction(MachineImportService.START)
            .putExtra(MachineImportService.RUN_ID, id)
        if (uris.isNotEmpty()) {
            intent.clipData = ClipData.newRawUri("media", uris.first()).apply {
                uris.drop(1).forEach { addItem(ClipData.Item(it)) }
            }
            intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            if (source is MachineImportSource.Archive || source is MachineImportSource.Export) {
                intent.addFlags(Intent.FLAG_GRANT_PREFIX_URI_PERMISSION)
            }
            if (source is MachineImportSource.Export) intent.addFlags(Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
        }
        try {
            if (source is MachineImportSource.Ready && Build.VERSION.SDK_INT >= 34) {
                ReadyDownloadJob.schedule(app, id, source.prom)
            } else {
                app.startForegroundService(intent)
            }
        } catch (failure: Exception) {
            pending = null
            state.complete(failure.asResult())
            return false
        }
        return true
    }

    @Synchronized fun activate(id: String) {
        val request = pending?.takeIf { it.id == id && state.isCurrent(id) } ?: return
        pending = null
        try {
            Import(request.id, request.name, request.offering, request.engine, request.source, request.identity, request.memoryPerNodeMib).also {
                active = it
                it.bind()
            }
        } catch (failure: Exception) {
            val result = failure.asResult()
            state.complete(if (releasePending(request)) result else cleanupFailure(result))
        }
    }

    fun isCurrent(id: String) = state.isCurrent(id)

    private fun releasePending(request: Pending?): Boolean {
        val file = when (val source = request?.source) {
            is MachineImportSource.ExternalMachine -> source.file
            is MachineImportSource.ExternalCd -> source.file
            is MachineImportSource.ExternalDisk -> source.file
            else -> null
        }
        return try { file?.let { external.release(it) }; true } catch (_: IOException) { false }
    }

    private fun cleanupFailure(result: MachineImportResult): MachineImportResult =
        transferCleanupWarning(result, origamiAndroidError(OrigamiAndroidError.THE_TEMPORARY_TRANSFER_FILES_COULD_NOT))

    @Synchronized fun foregroundFailed(id: String, failure: Exception) {
        if (pending?.id == id && state.isCurrent(id)) {
            val request = pending
            pending = null
            val result = failure.asResult()
            state.complete(if (releasePending(request)) result else cleanupFailure(result))
        } else {
            cancel(id)
        }
    }

    fun chooseDiskOverlay(runId: String, overlay: Boolean): Boolean = active?.chooseDiskOverlay(runId, overlay) == true

    fun consume(finished: MachineImportStatus.Finished) = state.consume(finished)
    fun consume(result: MachineImportResult) = state.consume(result)
    fun progress(): Pair<Float?, String>? = active?.progress()

    @Synchronized fun cancel(id: String? = null) {
        val run = active
        if (run != null) {
            state.cancel(id, cancelWorker) { run.cancel() }
        } else if (state.cancel(id)) {
            val request = pending
            pending = null
            if (request?.source is MachineImportSource.Ready && Build.VERSION.SDK_INT >= 34) {
                app.getSystemService(JobScheduler::class.java).cancel(ReadyDownloadJob.ID)
            }
            val result = cancelledResult()
            state.complete(if (releasePending(request)) result else cleanupFailure(result))
        }
    }

    private fun cancelledResult(): MachineImportResult = if (transferSource is MachineImportSource.DiskCheck) {
        MachineImportResult.DiskCheckCancelled()
    } else MachineImportResult.Cancelled()

    private fun Exception.asResult() = MachineImportResult.Failed(failureText(this, when (transferSource) {
        is MachineImportSource.Archive, is MachineImportSource.Export -> OrigamiAndroidError.COULD_NOT_TRANSFER_THE_MACHINE
        is MachineImportSource.Cd, is MachineImportSource.ExternalCd -> OrigamiAndroidError.COULD_NOT_CHANGE_THE_CD
        is MachineImportSource.DiskCheck, is MachineImportSource.DiskRepair, is MachineImportSource.DiskAdd,
        is MachineImportSource.ExternalStage, is MachineImportSource.ExternalDisk, is MachineImportSource.FirmwareRepair -> OrigamiAndroidError.COULD_NOT_TRANSFER_THE_MACHINE
        is MachineImportSource.DiskCopy -> OrigamiAndroidError.COULD_NOT_SAVE_MACHINE_SETTINGS
        else -> OrigamiAndroidError.COULD_NOT_CREATE_THE_MACHINE
    }), (this as? CreateInputException)?.field)

    private data class PendingDiskChoice(val binder: SessionService.LocalBinder, val key: String, val target: OrigamiScsiAddress, val file: File)

    private inner class Import(
        private val runId: String,
        private val name: String,
        private val offering: String,
        private val engine: String,
        private val source: MachineImportSource,
        private val identity: OrigamiIdentityRequest?,
        private val memoryPerNodeMib: UInt?,
    ) : ServiceConnection {
        private val cancellation = MediaCancellation()
        private val stage = File(app.filesDir, "media-staging/${UUID.randomUUID()}")
        private val worker = Executors.newSingleThreadExecutor()
        private val operationLock = Any()
        private var operation: OrigamiOperation? = null
        @Volatile private var diskChoice: PendingDiskChoice? = null
        private var externalStage: File? = null
        private var stageReserved = false
        private val claimedExternal: File? = when (source) {
            is MachineImportSource.ExternalMachine -> source.file
            is MachineImportSource.ExternalCd -> source.file
            is MachineImportSource.ExternalDisk -> source.file
            else -> null
        }
        @Volatile private var knownDiskProgress: Float? = null
        @Volatile private var firmwareFinishing = false
        @Volatile private var started = false
        private var bound = false
        private val finishing = AtomicBoolean(false)

        fun bind() {
            if (source is MachineImportSource.ExternalStage) {
                started = true
                worker.execute { stageAndCreate(null) }
                return
            }
            try {
                bound = true
                if (!app.bindService(Intent(app, SessionService::class.java), this, Context.BIND_AUTO_CREATE)) {
                    unavailable()
                }
            } catch (failure: Exception) {
                finish(failure.asResult())
            }
        }

        override fun onServiceConnected(name: ComponentName, binder: IBinder) {
            if (active !== this || started || finishing.get() || state.status.value != MachineImportStatus.Running) return
            started = true
            worker.execute { stageAndCreate(binder as SessionService.LocalBinder) }
        }

        override fun onServiceDisconnected(name: ComponentName) = unavailable()
        override fun onBindingDied(name: ComponentName) = unavailable()
        override fun onNullBinding(name: ComponentName) = unavailable()

        private fun unavailable() {
            if (active !== this || finishing.get()) return
            if (started) this@MachineImportViewModel.cancel()
            else try {
                worker.execute { finish(MachineImportResult.Failed(origamiAndroidError(OrigamiAndroidError.COULD_NOT_OPEN_THE_MACHINE_SERVICE))) }
            } catch (_: RejectedExecutionException) { }
        }

        fun cancel() {
            cancellation.cancel()
            if (!started) finish(cancelledResult())
            else if (diskChoice != null) worker.execute {
                if (diskChoice != null && state.status.value == MachineImportStatus.Cancelling) {
                    diskChoice = null
                    finish(cancelledResult())
                }
            }
        }

        fun chooseDiskOverlay(id: String, overlay: Boolean): Boolean = state.chooseDisk(id) {
            val choice = requireNotNull(diskChoice)
            diskChoice = null
            worker.execute {
                try {
                    choice.binder.withCore(onFailure = { finish(it.asResult()) }) { core ->
                        launchDisk(core, choice.key, choice.target, choice.file, overlay)
                    }
                } catch (failure: Exception) {
                    finish(failure.asResult())
                }
            }
        }

        private fun launchDisk(core: OrigamiCore, key: String, target: OrigamiScsiAddress, file: File, overlay: Boolean) {
            val started = state.launchNative(
                start = { core.openMachine(key).use { it.importDrive(file.absolutePath, OrigamiDriveKind.DISK, target, overlay, true) } },
                cancel = { it.cancel() },
            ) ?: run {
                finish(cancelledResult())
                return
            }
            cancellation.signal.setOnCancelListener { started.cancel() }
            synchronized(operationLock) { operation = started }
            worker.execute { waitForCreate(started) }
        }

        fun progress(): Pair<Float?, String>? = synchronized(operationLock) {
            if (firmwareFinishing) return@synchronized null to origamiTransferLabel(OrigamiTransferLabel.FINISHING)
            val current = operation ?: return@synchronized knownDiskProgress?.let { it to "" }
            val fraction = current.fraction()
            val known = knownDiskProgress
            if (known == null) return@synchronized fraction to current.progress()
            val overall = fraction?.let { maxOf(known, 0.5f + it * 0.5f) } ?: known
            knownDiskProgress = overall
            overall to current.progress()
        }

        private fun stageAndCreate(local: SessionService.LocalBinder?) {
            try {
                if (cancellation.isCancelled()) {
                    finish(cancelledResult())
                    return
                }
                val input = source
                if (input !is MachineImportSource.ExternalStage) {
                    reserveMediaStage(stage)
                    stageReserved = true
                }
                var cdFile: File? = null
                var repairFile: File? = null
                var addFile: File? = null
                var creationDisk: File? = null
                var firmwareProm: File? = null
                var firmwareIoProm: File? = null
                val request = when (input) {
                    is MachineImportSource.Local -> {
                        if (!stage.mkdirs()) throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_CREATE_THE_MACHINE))
                        val prom = input.prom?.let { uri -> createInput(CreateFailureField.FIRMWARE) {
                            stageDocument(app.contentResolver, uri, stage, "rom", cancellation).absolutePath
                        } }
                        creationDisk = input.disk?.let { uri -> createInput(CreateFailureField.DISK) {
                            stageDocument(app.contentResolver, uri, stage, "disk", cancellation) { fraction ->
                                knownDiskProgress = fraction * 0.5f
                            }
                        } }
                        localMachineRequest(name, offering, engine, prom, creationDisk?.absolutePath, identity, memoryPerNodeMib)
                    }
                    is MachineImportSource.ExternalMachine -> {
                        val prom = input.prom?.let { uri ->
                            if (!stage.mkdirs()) throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_CREATE_THE_MACHINE))
                            createInput(CreateFailureField.FIRMWARE) {
                                stageDocument(app.contentResolver, uri, stage, "rom", cancellation).absolutePath
                            }
                        }
                        creationDisk = input.file
                        localMachineRequest(name, offering, engine, prom, input.file.absolutePath, identity, memoryPerNodeMib)
                    }
                    is MachineImportSource.ExternalStage -> {
                        if (external.pending() != null) throw IOException(origamiAndroidError(OrigamiAndroidError.FINISH_OR_DISCARD_THE_COPIED_FILE))
                        val metadata = ExternalMediaMetadata.read(app.contentResolver, input.reference, cancellation.signal)
                        val displayName = metadata.displayName ?: origamiTransferLabel(OrigamiTransferLabel.SELECTED_FILE)
                        val target = external.newStage(displayName)
                        externalStage = target
                        val parent = target.parentFile ?: throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_TRANSFER_THE_MACHINE))
                        val staged = stageDocument(app.contentResolver, input.reference.uri, parent, "media", cancellation,
                            maxBytes = 1_099_511_627_776L,
                            displayNameOverride = metadata.displayName ?: "", onProgress = { knownDiskProgress = it })
                        externalStage = staged
                        val selection = state.whileRunning { external.publish(staged, displayName, metadata.mimeType) }
                            ?: run {
                                finish(cancelledResult())
                                return
                            }
                        externalStage = null
                        finish(MachineImportResult.ExternalStaged(selection))
                        return
                    }
                    is MachineImportSource.ExternalCd, is MachineImportSource.ExternalDisk -> null
                    is MachineImportSource.Ready -> {
                        val prom = input.prom?.let {
                            if (!stage.mkdirs()) throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_CREATE_THE_MACHINE))
                            createInput(CreateFailureField.FIRMWARE) {
                                stageDocument(app.contentResolver, it, stage, "rom", cancellation).absolutePath
                            }
                        }
                        readyMachineRequest(name, offering, engine, input.name, prom, identity, memoryPerNodeMib)
                    }
                    is MachineImportSource.Cd -> {
                        if (!stage.mkdirs()) throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_TRANSFER_THE_MACHINE))
                        val stagedCd = stageDocument(app.contentResolver, input.uri, stage, "cd", cancellation) { fraction ->
                            knownDiskProgress = fraction * 0.5f
                        }
                        cdFile = stagedCd
                        null
                    }
                    is MachineImportSource.DiskRepair -> {
                        if (!stage.mkdirs()) throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_TRANSFER_THE_MACHINE))
                        repairFile = stageDocument(app.contentResolver, input.uri, stage, "disk", cancellation) { fraction ->
                            knownDiskProgress = fraction * 0.5f
                        }
                        null
                    }
                    is MachineImportSource.DiskAdd -> {
                        if (!stage.mkdirs()) throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_TRANSFER_THE_MACHINE))
                        addFile = stageDocument(app.contentResolver, input.uri, stage, "disk", cancellation) { fraction ->
                            knownDiskProgress = fraction * 0.5f
                        }
                        null
                    }
                    is MachineImportSource.Archive -> {
                        MachineArchiveDocuments(app.contentResolver, input.tree, cancellation).importTo(stage)
                        null
                    }
                    is MachineImportSource.FirmwareRepair -> {
                        if (!stage.mkdirs()) throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_TRANSFER_THE_MACHINE))
                        firmwareProm = stageDocument(app.contentResolver, input.prom, stage, "prom", cancellation) { fraction ->
                            knownDiskProgress = if (input.ioProm == null) fraction else fraction * 0.5f
                        }
                        firmwareIoProm = input.ioProm?.let { uri ->
                            stageDocument(app.contentResolver, uri, stage, "io-prom", cancellation) { fraction ->
                                knownDiskProgress = 0.5f + fraction * 0.5f
                            }
                        }
                        null
                    }
                    is MachineImportSource.DiskCheck, is MachineImportSource.DiskCopy -> null
                    is MachineImportSource.Export -> {
                        knownDiskProgress = 0f
                        val parent = stage.parentFile ?: throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_TRANSFER_THE_MACHINE))
                        if (!parent.isDirectory && !parent.mkdirs()) {
                            throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_TRANSFER_THE_MACHINE))
                        }
                        java.nio.file.Files.setPosixFilePermissions(parent.toPath(),
                            java.nio.file.attribute.PosixFilePermissions.fromString("rwx------"))
                        null
                    }
                }
                val binder = requireNotNull(local)
                binder.withCore(onFailure = {
                    if (it is android.os.OperationCanceledException) finish(cancelledResult()) else finish(it.asResult())
                }) { core ->
                    if (input is MachineImportSource.FirmwareRepair) {
                        if (!state.beginFirmwareCommit()) {
                            finish(cancelledResult())
                            return@withCore
                        }
                        firmwareFinishing = true
                        core.upgradeMachineWith(input.key, requireNotNull(firmwareProm).absolutePath, firmwareIoProm?.absolutePath)
                        finish(MachineImportResult.FirmwareRepaired(input.key))
                        return@withCore
                    }
                    val disk = when (input) {
                        is MachineImportSource.DiskAdd -> PendingDiskChoice(binder, input.key, input.target,
                            addFile ?: throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_TRANSFER_THE_MACHINE)))
                        is MachineImportSource.ExternalDisk -> PendingDiskChoice(binder, input.key, input.target, input.file)
                        else -> null
                    }
                    if (disk != null) {
                        val check = core.checkDiskImage(disk.file.absolutePath, disk.key)
                        val verdict = origamiImageVerdict(check, true)
                        if (!verdict.ready) throw IOException(verdict.note ?: check.problem ?: origamiAndroidError(OrigamiAndroidError.COULD_NOT_TRANSFER_THE_MACHINE))
                        if (check.isChd) {
                            if (!state.awaitDiskChoice(runId) { diskChoice = disk }) finish(cancelledResult())
                        } else {
                            launchDisk(core, disk.key, disk.target, disk.file, false)
                        }
                        return@withCore
                    }
                    val started = state.launchNative(
                        start = {
                            when (input) {
                                is MachineImportSource.DiskCheck -> core.checkCachedDisks(input.thorough)
                                is MachineImportSource.DiskCopy -> core.openMachine(input.key).use { it.foldAndMove(input.engine, input.drives) }
                                is MachineImportSource.ExternalCd -> core.openMachine(input.key).use { machine ->
                                    insertCd(machine, input.file, input.drive)
                                }
                                is MachineImportSource.DiskRepair -> core.openMachine(input.key).use { machine ->
                                    val stagedDisk = repairFile ?: throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_TRANSFER_THE_MACHINE))
                                    machine.repairMissingDisk(stagedDisk.absolutePath, input.drive)
                                }
                                is MachineImportSource.Cd -> core.openMachine(input.key).use { machine ->
                                    val stagedCd = cdFile ?: throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_TRANSFER_THE_MACHINE))
                                    insertCd(machine, stagedCd, input.drive)
                                }
                                is MachineImportSource.Archive -> core.importSnapshot(stage.absolutePath, name)
                                is MachineImportSource.Export -> core.openMachine(input.key).use {
                                    it.exportSnapshot(stage.absolutePath)
                                }
                                else -> {
                                    val createRequest = request ?: throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_CREATE_THE_MACHINE))
                                    creationDisk?.let { disk -> createInput(CreateFailureField.DISK) {
                                        val check = core.checkDiskImage(disk.absolutePath, null)
                                        val verdict = origamiImageVerdict(check, true)
                                        if (!verdict.ready) throw IOException(verdict.note ?: check.problem ?: origamiAndroidError(OrigamiAndroidError.COULD_NOT_TRANSFER_THE_MACHINE))
                                    } }
                                    if (state.status.value != MachineImportStatus.Running) throw android.os.OperationCanceledException()
                                    core.setAndroidMemoryInfo(androidHostMemory(app))
                                    core.createMachine(createRequest)
                                }
                            }
                        },
                        cancel = { it.cancel() },
                    ) ?: run {
                        finish(cancelledResult())
                        return@withCore
                    }
                    cancellation.signal.setOnCancelListener { started.cancel() }
                    synchronized(operationLock) { operation = started }
                    worker.execute { waitForCreate(started) }
                }
            } catch (failure: Exception) {
                if (failure is MediaCancelledException || failure is android.os.OperationCanceledException) finish(cancelledResult())
                else finish(failure.asResult())
            }
        }

        private fun waitForCreate(started: OrigamiOperation) {
            val result = try {
                val status = started.wait(null)
                val key = if (status == OrigamiOperationState.Succeeded && source !is MachineImportSource.Export && source !is MachineImportSource.Cd && source !is MachineImportSource.DiskCheck && source !is MachineImportSource.DiskRepair && source !is MachineImportSource.DiskAdd && source !is MachineImportSource.DiskCopy && source !is MachineImportSource.ExternalCd && source !is MachineImportSource.ExternalDisk) {
                    started.resultMachine() ?: throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_CREATE_THE_MACHINE))
                } else null
                cancellation.signal.setOnCancelListener(null)
                synchronized(operationLock) {
                    operation = null
                    started.close()
                }
                if (source is MachineImportSource.DiskCheck) diskCheckTerminalResult(status) else when (status) {
                    OrigamiOperationState.Succeeded -> when (val input = source) {
                        is MachineImportSource.Cd -> MachineImportResult.CdImported(input.key)
                        is MachineImportSource.DiskRepair -> MachineImportResult.DiskRepaired(input.key)
                        is MachineImportSource.DiskAdd -> MachineImportResult.DiskAdded(input.key)
                        is MachineImportSource.DiskCopy -> MachineImportResult.DiskAdded(input.key)
                        is MachineImportSource.ExternalCd -> MachineImportResult.CdImported(input.key)
                        is MachineImportSource.ExternalDisk -> MachineImportResult.DiskAdded(input.key)
                        is MachineImportSource.Export -> {
                            MachineArchiveDocuments(app.contentResolver, input.tree, cancellation).exportFrom(stage, name) {
                                knownDiskProgress = 0.5f + it * 0.5f
                            }
                            MachineImportResult.Exported(input.key, name)
                        }
                        else -> MachineImportResult.Created(key!!)
                    }
                    is OrigamiOperationState.Failed -> MachineImportResult.Failed(status.message)
                    OrigamiOperationState.Cancelled -> cancelledResult()
                    OrigamiOperationState.Running -> MachineImportResult.Failed(origamiAndroidError(OrigamiAndroidError.COULD_NOT_TRANSFER_THE_MACHINE))
                }
            } catch (failure: Exception) {
                when {
                    failure is MediaCancelledException || failure is android.os.OperationCanceledException -> cancelledResult()
                    failure.cause is MediaCancelledException || failure.cause is android.os.OperationCanceledException ->
                        MachineImportResult.Cancelled()
                    else -> failure.asResult()
                }
            } finally {
                cancellation.signal.setOnCancelListener(null)
                synchronized(operationLock) {
                    if (operation != null) {
                        operation = null
                        started.close()
                    }
                }
            }
            finish(result)
        }

        private fun finish(result: MachineImportResult) {
            if (!finishing.compareAndSet(false, true)) return
            var cleanupFailed = false
            for (cleanup in listOf<() -> Unit>(
                { if (stageReserved) removeMediaStage(stage) },
                { externalStage?.let { external.release(it) } },
                { claimedExternal?.let { external.release(it) } },
            )) {
                try { cleanup() } catch (_: IOException) { cleanupFailed = true }
            }
            val finalResult = if (!cleanupFailed) result else cleanupFailure(result)
            cancellation.close()
            worker.shutdown()
            main.post {
                if (active === this) {
                    if (bound) {
                        try { app.unbindService(this) } catch (_: IllegalArgumentException) { }
                        bound = false
                    }
                    active = null
                    state.complete(finalResult)
                }
            }
        }
    }
}

/** Copies [file] into the machine's CD [drive], or into a new CD drive when it has none; the core says if it cannot. */
private fun insertCd(machine: OrigamiMachine, file: File, drive: String?): OrigamiOperation {
    val change = machine.cdChange()
    requireCdInsertable(change)
    if (drive != null) {
        return machine.changeMedia(drive, file.absolutePath)
            ?: throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_TRANSFER_THE_MACHINE))
    }
    val target = change.target
        ?: throw IOException(change.problem?.message ?: origamiAndroidError(OrigamiAndroidError.COULD_NOT_FIND_THE_CD_DRIVE))
    return machine.importDrive(file.absolutePath, OrigamiDriveKind.CDROM, target, false, true)
}
