package fans.irix.origami

import android.Manifest
import android.app.ActivityManager
import android.app.NotificationManager
import android.content.ComponentName
import android.content.BroadcastReceiver
import android.content.IntentFilter
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.Bundle
import android.os.IBinder
import android.provider.Settings
import android.net.Uri
import android.net.ConnectivityManager
import java.io.File
import java.io.IOException
import java.util.concurrent.atomic.AtomicBoolean
import android.view.KeyEvent
import android.content.ServiceConnection
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.compose.BackHandler
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.SnackbarResult
import androidx.compose.material3.SnackbarDuration
import androidx.compose.material3.SnackbarVisuals
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.RadioButton
import androidx.compose.material3.TextButton
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.runtime.structuralEqualityPolicy
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.content.ContextCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.repeatOnLifecycle
import androidx.lifecycle.lifecycleScope
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withContext
import kotlinx.coroutines.launch
import kotlinx.coroutines.suspendCancellableCoroutine
import uniffi.origami_ffi.CoreException
import uniffi.origami_ffi.OrigamiDiagnosticsGroup
import uniffi.origami_ffi.OrigamiScsiAddress
import uniffi.origami_ffi.origamiDiagnosticsGroups
import uniffi.origami_ffi.origamiErrorInfo
import uniffi.origami_ffi.OrigamiActionKind
import uniffi.origami_ffi.OrigamiRemoved
import uniffi.origami_ffi.OrigamiToastKind
import uniffi.origami_ffi.origamiToast
import uniffi.origami_ffi.OrigamiErrorFix
import uniffi.origami_ffi.OrigamiErrorInfo
import uniffi.origami_ffi.OrigamiErrorKind
import uniffi.origami_ffi.OrigamiBootConsole
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.OrigamiDiskChoice
import uniffi.origami_ffi.origamiShowInLabel
import uniffi.origami_ffi.origamiUiString
import uniffi.origami_ffi.origamiDiskLabels
import uniffi.origami_ffi.origamiStateLabel
import uniffi.origami_ffi.origamiShortcutGroups
import uniffi.origami_ffi.origamiCheckShareName
import uniffi.origami_ffi.OrigamiSurface
import uniffi.origami_ffi.OrigamiPlatform
import uniffi.origami_ffi.OrigamiCachedDisk
import uniffi.origami_ffi.OrigamiCdChange
import uniffi.origami_ffi.OrigamiStartProblem
import uniffi.origami_ffi.OrigamiComponent
import uniffi.origami_ffi.OrigamiCommand
import uniffi.origami_ffi.origamiCommandEnabled
import uniffi.origami_ffi.OrigamiIdentityPreview
import uniffi.origami_ffi.OrigamiIdentityRequest
import uniffi.origami_ffi.origamiMachineIdCaption
import uniffi.origami_ffi.OrigamiChange
import uniffi.origami_ffi.OrigamiMachineSettings
import uniffi.origami_ffi.OrigamiMachineSummary
import uniffi.origami_ffi.origamiHostNetworkModes
import uniffi.origami_ffi.OrigamiMachine
import uniffi.origami_ffi.OrigamiMachineState
import uniffi.origami_ffi.OrigamiShownState
import uniffi.origami_ffi.OrigamiMachineView
import uniffi.origami_ffi.OrigamiOsview
import uniffi.origami_ffi.OrigamiNetworkMode
import uniffi.origami_ffi.OrigamiMemoryChoice
import uniffi.origami_ffi.OrigamiOffering
import uniffi.origami_ffi.OrigamiAlertKind
import uniffi.origami_ffi.OrigamiDriveRow
import uniffi.origami_ffi.OrigamiAlertText
import uniffi.origami_ffi.OrigamiAndroidError
import uniffi.origami_ffi.OrigamiGuestLabel
import uniffi.origami_ffi.OrigamiLibraryLabel
import uniffi.origami_ffi.OrigamiSettingsLabel
import uniffi.origami_ffi.OrigamiTransferLabel
import uniffi.origami_ffi.origamiAlertText
import uniffi.origami_ffi.origamiAndroidError
import uniffi.origami_ffi.origamiExported
import uniffi.origami_ffi.origamiGuestLabel
import uniffi.origami_ffi.origamiLibraryLabel
import uniffi.origami_ffi.origamiMachineReady
import uniffi.origami_ffi.origamiSettingsLabel
import uniffi.origami_ffi.origamiTransferLabel
import uniffi.origami_ffi.origamiRequiresLocalProm
import uniffi.origami_ffi.OrigamiEngineRow
import uniffi.origami_ffi.OrigamiModuleAction
import uniffi.origami_ffi.OrigamiModulePane

/** The machine's CD drive as the core says it can be changed. */
private data class CdDetails(val key: String, val change: OrigamiCdChange) {
    val name get() = change.drive
}

private data class SettingsPage(
    val key: String,
    val name: String,
    val model: String,
    val settings: OrigamiMachineSettings,
    val bootConsole: OrigamiBootConsole?,
    val memoryOptions: List<OrigamiMemoryChoice>,
    val driveRows: List<OrigamiDriveRow>,
    /** The engine the machine is on, as a person knows it. */
    val engine: String,
    /** What each engine makes of the machine; empty while it runs, and with why where they could not be asked. */
    val engines: List<OrigamiEngineRow>,
    val enginesProblem: String?,
    /** Null where the machine's modules cannot be changed, and with why where they could not be read. */
    val modules: OrigamiModulePane?,
    val modulesProblem: String?,
)

/** A start on an engine the person chose, with its own [standIns] in place of the machine's parts. */
private class StartOn(val key: String, val engine: String, val standIns: Array<String>)

private val cleanedMediaStages = AtomicBoolean(false)

private class ScreenSession(
    val key: String,
    val machine: OrigamiMachine,
    val handle: Long,
    val owner: SessionService.LocalBinder,
    val initialView: OrigamiMachineView,
) {
    val lease = ScreenLease {
        NativeDisplay.releaseMachine(handle)
        machine.close()
    }
}

internal fun screenMachineUiState(readView: () -> OrigamiMachineView): State<OrigamiMachineView> =
    derivedStateOf(structuralEqualityPolicy()) {
        val view = readView()
        // Frame and console counters do not affect the screen's controls.
        view.copy(heads = view.heads.map { it.copy(seq = 0uL) }, console = view.console.copy(total = 0uL))
    }

internal enum class StartupResult { WAIT, OPEN_GUEST, SHOW_FAILURE }

internal fun startupResult(state: OrigamiMachineState?, observed: Boolean, failed: Boolean): StartupResult = when {
    state == OrigamiMachineState.RUNNING || state == OrigamiMachineState.PAUSED -> StartupResult.OPEN_GUEST
    state == OrigamiMachineState.EXITED || failed || (state == OrigamiMachineState.NOT_RUNNING && observed) -> StartupResult.SHOW_FAILURE
    else -> StartupResult.WAIT
}

internal fun startupAfterCancellation(state: OrigamiMachineState?, observed: Boolean,
    cancelPending: Boolean, sessionReleased: Boolean, failed: Boolean, ownedUnstarted: Boolean = false): StartupResult =
    if (ownedUnstarted && (state == OrigamiMachineState.NOT_RUNNING || state == OrigamiMachineState.EXITED)) StartupResult.WAIT
    else startupResult(state, if (cancelPending) sessionReleased else observed, failed)

internal fun localNetworkAvailable(sdk: Int, granted: Boolean): Boolean = sdk < 37 || granted

/** The model as Settings names it: the core's product label, as the desktop shows it. */
internal fun settingsModelLabel(machines: List<OrigamiMachineSummary>, key: String, product: String): String =
    machines.firstOrNull { it.key == key }?.productLabel ?: product

internal fun shouldExplainLocalNetwork(sdk: Int, mode: OrigamiNetworkMode?, granted: Boolean, asked: Boolean): Boolean =
    sdk >= 37 && mode == OrigamiNetworkMode.USER && !granted && !asked

internal enum class PendingNetworkStart { WAIT, CANCEL, START }

internal fun localNetworkResumeDecision(key: String, selected: String?, loading: Boolean,
    eligible: Boolean, networkReady: Boolean, canStart: Boolean): PendingNetworkStart = when {
    key != selected -> PendingNetworkStart.CANCEL
    loading -> PendingNetworkStart.WAIT
    !eligible -> PendingNetworkStart.CANCEL
    !networkReady -> PendingNetworkStart.WAIT
    canStart -> PendingNetworkStart.START
    else -> PendingNetworkStart.CANCEL
}

@Composable
internal fun ChdDiskChoiceDialog(runId: String, onChoose: (String, Boolean) -> Unit, onCancel: () -> Unit) {
    var keepApart by rememberSaveable(runId) { mutableStateOf(true) }
    val labels = origamiDiskLabels().keep
    AlertDialog(
        onDismissRequest = onCancel,
        title = { Text(origamiUiString(OrigamiUiString.HOW_SHOULD_CHANGES_BE_KEPT)) },
        text = { Column {
            listOf(true, false).forEachIndexed { index, apart ->
                Row(Modifier.fillMaxWidth().selectable(selected = keepApart == apart, role = Role.RadioButton,
                    onClick = { keepApart = apart }), verticalAlignment = androidx.compose.ui.Alignment.CenterVertically) {
                    RadioButton(selected = keepApart == apart, onClick = null)
                    Text(labels[index])
                }
            }
        } },
        confirmButton = { TextButton(onClick = { onChoose(runId, keepApart) }) { Text(origamiUiString(OrigamiUiString.CONTINUE)) } },
        dismissButton = { TextButton(onClick = onCancel) { Text(origamiUiString(OrigamiUiString.CANCEL)) } },
    )
}

/** A display that ends while the machine saves or stops has not failed. */
internal fun displayEndsWithStop(state: OrigamiMachineState, shown: OrigamiShownState): Boolean =
    shown == OrigamiShownState.SAVING || state == OrigamiMachineState.STOPPING ||
        state == OrigamiMachineState.EXITED || state == OrigamiMachineState.NOT_RUNNING

/** What a stopped display tells the user, in the core's words: nothing when the machine is stopping. */
internal fun displayStopNotice(state: OrigamiMachineState, shown: OrigamiShownState): OrigamiAndroidError? =
    if (displayEndsWithStop(state, shown)) null else OrigamiAndroidError.COULD_NOT_OPEN_THE_MACHINE_SCREEN

internal fun shouldShowPortraitHint(ready: Boolean, widthDp: Int, heightDp: Int, seen: Boolean): Boolean =
    ready && widthDp < 600 && heightDp > widthDp && !seen

internal fun effectiveStartError(preStartFailure: String?, coreError: OrigamiErrorInfo?): OrigamiErrorInfo? =
    preStartFailure?.let { OrigamiErrorInfo(OrigamiErrorKind.INTERNAL, it, null, OrigamiErrorFix.NONE) } ?: coreError

class MainActivity : ComponentActivity() {
    private val navigation = LibraryNavigation()
    private var consoleWindowKey: String? = null
    private var consolePanelShown by mutableStateOf(false)
    private var consolePanelHeight by mutableStateOf(240f)
    private val interruption = InterruptionWarning()
    private val networkSettings = NetworkSettings()
    private var setup by mutableStateOf(false)
    private var offerings: List<OrigamiOffering> by mutableStateOf(emptyList())
    private var selectedOffering: OrigamiOffering? by mutableStateOf(null)
    private var newName by mutableStateOf("")
    private var nameProblem by mutableStateOf<String?>(null)
    private var diskProblem by mutableStateOf<String?>(null)
    private var firmwareProblem by mutableStateOf<String?>(null)
    private var nameValidationPending by mutableStateOf(false)
    private var nameValidationGeneration = 0L
    private var identityDraft by mutableStateOf(AndroidIdentityDraft())
    private var identityPreview by mutableStateOf<OrigamiIdentityPreview?>(null)
    private var identityCaption by mutableStateOf<String?>(null)
    private var identityGeneration = 0L
    private var promUri: Uri? by mutableStateOf(null)
    private var diskUri: Uri? by mutableStateOf(null)
    private val readyDisks = ReadyDiskSelection()
    private var readyLookup: LookupCancellation? = null
    private var useReadyDisk by mutableStateOf(false)
    private var noSystemDisk by mutableStateOf(false)
    private var setupMemoryMib by mutableStateOf<UInt?>(null)
    private var diskChoiceTouched = false
    private var restoreReadyDisk: String? = null
    private var pendingMetered: Triple<String, String, Uri?>? by mutableStateOf(null)
    private lateinit var machineImport: MachineImportViewModel
    private var importing by mutableStateOf(false)
    private var archiveNameDialog by mutableStateOf(false)
    private var archiveName by mutableStateOf("")
    private var archiveExportKey: String? = null
    private var archiveExportName: String? = null
    private var archiveImportPending = false
    private var transferVisible by mutableStateOf(false)
    private var diskChoiceRequest by mutableStateOf<String?>(null)
    private val chooseArchiveFolder = registerForActivityResult(ActivityResultContracts.OpenDocumentTree()) { uri ->
        if (uri != null) {
            val key = archiveExportKey
            val name = archiveExportName
            if (key != null && name != null) {
                machineImport.startArchiveExport(key, name, uri)
                transferVisible = true
            } else if (archiveImportPending) {
                machineImport.startArchiveImport(archiveName, uri)
                transferVisible = true
            }
        }
        archiveExportKey = null
        archiveExportName = null
        archiveImportPending = false
    }
    private var setupMessage: String? by mutableStateOf(null)
    private var creationFailed by mutableStateOf(false)
    private var externalSelection by mutableStateOf<ExternalMediaSelection?>(null)
    private var externalDestinationOpen by mutableStateOf(false)
    private var externalForSetup by mutableStateOf(false)
    private var externalCleanup by mutableStateOf(false)
    private var externalRestoring = false
    private var externalCreationInFlight = false
    private var externalStageInFlight = false
    private val chooseProm = registerForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri != null) {
            pendingMetered = null
            promUri = uri
            firmwareProblem = null
        }
    }
    private val chooseDisk = registerForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri != null) {
            diskUri = uri
            diskProblem = null
        }
    }
    private var firmwarePickerKey by mutableStateOf<String?>(null)
    private var firmwareBootUri: Uri? = null
    private var firmwareRepairKey by mutableStateOf<String?>(null)
    private val chooseFirmwareIo = registerForActivityResult(ActivityResultContracts.OpenDocument()) { io ->
        val key = firmwarePickerKey
        val boot = firmwareBootUri
        firmwarePickerKey = null
        firmwareBootUri = null
        if (key != null && boot != null && navigation.selectedKey == key && !importing &&
            machines.any { it.key == key && (it.state == OrigamiMachineState.NOT_RUNNING || it.state == OrigamiMachineState.EXITED) }) {
            if (machineImport.startFirmwareRepair(key, boot, io)) {
                firmwareRepairKey = key
                transferVisible = true
            } else error = origamiAndroidError(OrigamiAndroidError.FINISH_THE_CURRENT_TRANSFER_FIRST)
        }
    }
    private val chooseFirmwareBoot = registerForActivityResult(ActivityResultContracts.OpenDocument()) { boot ->
        if (boot == null) {
            firmwarePickerKey = null
            firmwareBootUri = null
        } else if (firmwarePickerKey != null) {
            firmwareBootUri = boot
            chooseFirmwareIo.launch(arrayOf("*/*"))
        }
    }

    private var cdGeneration = 0L
    private var cdDetails by mutableStateOf<CdDetails?>(null)
    private var cdBusyKey by mutableStateOf<String?>(null)
    private var cdTransferKey by mutableStateOf<String?>(null)
    private var diskRepairKey by mutableStateOf<String?>(null)
    private var diskAddKey by mutableStateOf<String?>(null)
    private var diskAddPickerKey: String? = null
    private var diskAddPickerTarget: OrigamiScsiAddress? = null
    private val chooseAdditionalDisk = registerForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        val key = diskAddPickerKey
        val target = diskAddPickerTarget
        diskAddPickerKey = null
        diskAddPickerTarget = null
        if (key != null && target != null && uri != null && !importing) {
            diskAddKey = key
            machineImport.startDiskAdd(key, target, uri)
            transferVisible = true
        }
    }
    private var repairLookupKey by mutableStateOf<String?>(null)
    private var repairPickerKey: String? = null
    private var repairPickerDrive: String? = null
    private val chooseRepairDisk = registerForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        val key = repairPickerKey
        val drive = repairPickerDrive
        repairPickerKey = null
        repairPickerDrive = null
        if (key != null && drive != null && uri != null && !importing) {
            diskRepairKey = key
            machineImport.startDiskRepair(key, drive, uri)
            transferVisible = true
        }
    }
    private var cdMessage by mutableStateOf<Pair<String, String>?>(null)
    private var cdCancellation: MediaCancellation? = null
    private var cdPickerKey: String? = null
    private var cdPickerDrive: String? = null
    private var pendingCd: Pair<String, Uri>? = null
    private val chooseCd = registerForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        val key = cdPickerKey
        val drive = cdPickerDrive
        cdPickerKey = null
        cdPickerDrive = null
        if (key != null && uri != null) importCd(key, uri, drive)
    }
    private var machines: List<OrigamiMachineSummary> by mutableStateOf(emptyList())
    private var startProblems by mutableStateOf<Map<String, OrigamiStartProblem>>(emptyMap())
    private var pendingStartKeys by mutableStateOf<Set<String>>(emptySet())
    private var sessionOwnedKeys by mutableStateOf<Set<String>>(emptySet())
    private var commands: List<OrigamiCommand> by mutableStateOf(emptyList())
    private var selectedMachineView by mutableStateOf<OrigamiMachineView?>(null)
    private var libraryLoading by mutableStateOf(true)
    private var libraryError by mutableStateOf<OrigamiErrorInfo?>(null)
    private var libraryFailureMessage by mutableStateOf<String?>(null)
    private var displayKeys: Set<String> by mutableStateOf(emptySet())
    private var error: String? by mutableStateOf(null)
    private var notificationNotice by mutableStateOf(false)
    private var notificationHasRun by mutableStateOf(false)
    private var localNetworkGranted by mutableStateOf(false)
    private var localNetworkStart by mutableStateOf<String?>(null)
    private var localNetworkExplanation by mutableStateOf(false)
    private var localNetworkResume = false
    private var localNetworkAfterNotification = false
    private val localNetworkPermission = registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        localNetworkGranted = granted
        prefs().edit().putBoolean(PreferenceKeys.LOCAL_NETWORK_ASKED, true).apply()
        if (localNetworkStart != null) {
            localNetworkResume = true
            resumeLocalNetworkStart()
        }
    }
    private class DiagnosticsPage(val key: String?, val service: SessionService.LocalBinder?) {
        var identity: List<Pair<String, String>>? = null
        var facts: Pair<String, String>? = null
    }

    private var diagnosticsPage by mutableStateOf<DiagnosticsPage?>(null)
    private var diagnostics: List<OrigamiDiagnosticsGroup>? by mutableStateOf(null)
    private var diagnosticsFailure: String? by mutableStateOf(null)
    private var preferences by mutableStateOf(AndroidPreferencesState())
    private var preferencesOpen by mutableStateOf(false)
    private var aboutOpen by mutableStateOf(false)
    private var settingsKey by mutableStateOf<String?>(null)
    private data class GuestReturn(val key: String, val surface: OrigamiSurface, val panel: Boolean,
        val fullScreen: Boolean, val serialReturnKey: String?)
    private var guestReturn: GuestReturn? = null
    private var settingsPage by mutableStateOf<SettingsPage?>(null)
    /** The machine to start with stand-ins, and the engine, while the notices before a start are up. */
    private var startOn: StartOn? = null
    private var settingsBusy by mutableStateOf(false)
    private var upgradeKey by mutableStateOf<String?>(null)
    private var removeBusy by mutableStateOf(false)
    private var removeConfirmation by mutableStateOf<Pair<String, OrigamiRemoved>?>(null)
    private var downloadedDisks by mutableStateOf<List<OrigamiCachedDisk>?>(null)
    private var storageUsage by mutableStateOf<AndroidStorageUsage?>(null)
    private var checkProgress by mutableStateOf<String?>(null)
    private var checkFraction by mutableStateOf<Float?>(null)
    private var checkError by mutableStateOf<String?>(null)
    private var lowStorageFree by mutableStateOf<ULong?>(null)
    private var preferencesStorage by mutableStateOf(false)
    private var touchOverrides by mutableStateOf<Map<String, AndroidTouchMode?>>(emptyMap())
    private var mouseOverrides by mutableStateOf<Map<String, AndroidMouseMode?>>(emptyMap())
    private var fullScreen by mutableStateOf(false)
    private var librarySidebarHidden by mutableStateOf(false)
    private var libraryExpanded = false
    private var windowFocused by mutableStateOf(false)
    private val guestFullscreenKeys = GuestFullscreenKeys()
    private var powerKey by mutableStateOf<String?>(null)
    private var resetKey by mutableStateOf<String?>(null)
    private var forceConfirmation by mutableStateOf<Pair<String, StopFailure>?>(null)
    private var liveForcePendingKey by mutableStateOf<String?>(null)
    private var liveForceConfirmation by mutableStateOf<Pair<String, LiveForceQuitConfirmation>?>(null)
    private var stopFailures by mutableStateOf<Map<String, StopFailure>>(emptyMap())
    private var askNotifications by mutableStateOf<String?>(null)
    private var powerNote by mutableStateOf<String?>(null)
    private var serialKey by mutableStateOf<String?>(null)
    private var serialReturnKey: String? = null
    private var screenReadyOffered: String? = null
    private var screenReadyOffer: Job? = null
    private var openOnStart: String? = null
    private var startingOverlayKey by mutableStateOf<String?>(null)
    private var startingProduct by mutableStateOf<String?>(null)
    private var startingFailed by mutableStateOf(false)
    private var startingCancelPending by mutableStateOf(false)
    private var startingObserved by mutableStateOf(false)
    private var thermalNotices by mutableStateOf<Map<String, String>>(emptyMap())
    private var setupProgress by mutableStateOf<Float?>(null)
    private var setupLoading by mutableStateOf(false)
    private var setupCatalogueError by mutableStateOf<String?>(null)
    private var setupLoadGeneration = 0L
    private var discardSetup by mutableStateOf(false)
    private var restoreOfferingKey: String? = null
    private var capturingScreenshot by mutableStateOf(false)
    private val snackbars = SnackbarHostState()
    private var screen: ScreenSession? by mutableStateOf(null)
    private var serial: OrigamiMachine? by mutableStateOf(null)
    private var serialOwner: SerialMachineOwner? = null
    private var serialGeneration = 0L
    private var serialLoading by mutableStateOf(false)
    private var serialPendingKey: String? = null
    private var screenView: FrameSurface? = null
    private var screenReady by mutableStateOf(false)
    private var surfaceAnnouncement by mutableStateOf<String?>(null)
    private var surfaceAnnouncementKey: String? = null
    private var screenError: String? by mutableStateOf(null)
    private var screenLoading by mutableStateOf(false)
    private var screenGeneration = 0L
    private var guestOpenGeneration = 0L
    private var restoreScreenKey: String? = null
    private var restoreSerialKey: String? = null
    private var restoreSerialReturnKey: String? = null
    private var restorePanelKey: String? = null
    private var bound = false
    private var session by mutableStateOf<SessionService.LocalBinder?>(null)
    private var pendingStart: String? = null
    private var pendingNetworkStart: String? = null
    private val permission = registerForActivityResult(ActivityResultContracts.RequestPermission()) { _ ->
        notificationNotice = !getSystemService(NotificationManager::class.java).areNotificationsEnabled()
        val key = pendingStart
        pendingStart = null
        if (key != null) {
            localNetworkStart = key
            localNetworkResume = true
            localNetworkAfterNotification = true
            resumeLocalNetworkStart()
        }
    }
    private var notificationAwaitingService: Intent? = null
    private val libraryRefresh = CoalescedRefresh()
    private val listener: () -> Unit = { refresh() }
    private val storageReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) { refreshDeviceWarnings() }
    }
    private val connection = object : ServiceConnection {
        override fun onServiceConnected(name: ComponentName, binder: IBinder) {
            val local = binder as SessionService.LocalBinder
            session = local
            local.addListener(listener)
            notificationAwaitingService?.let { notificationAwaitingService = null; handleNotification(it) }
            if (lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED)) local.onUiVisible(this@MainActivity) else local.onUiHidden(this@MainActivity)
            refresh()
            consoleWindowKey?.let { showSerial(it) }
            if (consoleWindowKey == null) restoreSerialKey?.let { key ->
                restoreSerialKey = null
                showSerial(key)
                serialReturnKey = restoreSerialReturnKey
                restoreSerialReturnKey = null
            }
            settingsKey?.let(::loadSettings)
            if (diagnosticsPage?.service == null && diagnosticsPage != null) {
                diagnosticsPage = DiagnosticsPage(diagnosticsPage?.key, local)
                diagnosticsFailure = null
            }
            if (setup && !importing) {
                loadSetupOfferings()
                if (newName.isNotBlank()) validateMachineName(newName)
            }
            if (preferencesOpen) loadDownloads()
            pendingCd?.let { (key, uri) ->
                pendingCd = null
                importCd(key, uri)
            }
            restoreScreenKey?.let { key ->
                restoreScreenKey = null
                if (!setup) openGuest(key)
            }
        }

        override fun onServiceDisconnected(name: ComponentName) {
            readyLookup?.cancel()
            restoreReadyDisk = readyDisks.selectedName ?: restoreReadyDisk
            readyDisks.clear()
            session = null
            diagnosticsPage?.let { diagnosticsPage = DiagnosticsPage(it.key, null) }
            diagnostics = null
            diagnosticsFailure = origamiAndroidError(OrigamiAndroidError.COULD_NOT_OPEN_THE_MACHINE_SERVICE)
            pendingNetworkStart = null
            startProblems = emptyMap()
            pendingStartKeys = emptySet()
            sessionOwnedKeys = emptySet()
            nameValidationGeneration++
            nameValidationPending = false
            libraryLoading = false
            libraryError = null
            libraryFailureMessage = origamiAndroidError(OrigamiAndroidError.COULD_NOT_OPEN_THE_MACHINE_SERVICE)
        }
    }

    private fun refresh() {
        if (!isDestroyed && session != null && libraryRefresh.request()) refreshLibrary()
    }

    private fun refreshLibrary() {
        if (!libraryRefresh.begin()) return
        val local = session ?: run {
            libraryRefresh.complete()
            return
        }
        val selectedKey = navigation.selectedKey
        val selectedScreenGeneration = screenGeneration
        local.withCore(
            onFailure = { failure ->
                finishLibraryRefresh {
                    if (!isDestroyed && local === session) {
                        libraryLoading = false
                        libraryError = (failure as? CoreException)?.let(::origamiErrorInfo)
                        libraryFailureMessage = if (failure is CoreException) null else failureText(failure, OrigamiAndroidError.COULD_NOT_LOAD_THE_MACHINE_LIBRARY)
                    }
                }
            },
        ) { core ->
            if (libraryRefresh.cancelled) return@withCore
            core.setAndroidMemoryInfo(androidHostMemory(this))
            val list = core.listMachines()
            val idle = list.filter { it.state == OrigamiMachineState.NOT_RUNNING || it.state == OrigamiMachineState.EXITED }
            val problems = idle.mapNotNull { row -> row.startProblem?.let { row.key to it } }.toMap()
            val availableCommands = core.commands()
            val details = list.firstOrNull { it.key == selectedKey }?.let { row ->
                runCatching {
                    core.openMachine(row.key).use { machine ->
                        val view = machine.view()
                        val tab = if (view.state == OrigamiMachineState.RUNNING || view.state == OrigamiMachineState.PAUSED) {
                            machine.stage(OrigamiPlatform.ANDROID)
                        } else null
                        view to tab
                    }
                }.getOrNull()
            }
            val selectedView = details?.first
            val selectedTab = details?.second
            val displays = list.filter {
                !it.hasDisplay && (it.state == OrigamiMachineState.RUNNING || it.state == OrigamiMachineState.PAUSED)
            }.filter { summary ->
                core.openMachine(summary.key).use { it.androidHasFrameSource() }
            }.map { it.key }.toSet()
            finishLibraryRefresh {
                if (!isDestroyed && local === session) {
                    machines = list
                    notificationHasRun = prefs().getBoolean(PreferenceKeys.NOTIFICATION_HAS_RUN, false)
                    pendingStartKeys = list.filter { local.startCancellation(it.key) != null }.map { it.key }.toSet()
                    sessionOwnedKeys = list.filter { local.owns(it.key) }.map { it.key }.toSet()
                    startProblems = problems
                    libraryError = null
                    libraryFailureMessage = null
                    commands = availableCommands
                    if (navigation.selectedKey == selectedKey && screenGeneration == selectedScreenGeneration) {
                        selectedMachineView = selectedView?.let { view ->
                            if (view.state == OrigamiMachineState.NOT_RUNNING || view.state == OrigamiMachineState.EXITED) {
                                view.copy(startError = effectiveStartError(local.startFailureFor(view.key), view.startError))
                            } else view
                        }
                    }
                    stopFailures = list.mapNotNull { row ->
                        session?.stopFailureFor(row.key)?.let { row.key to it }
                    }.toMap()
                    if (forceConfirmation?.let { (key, failure) -> stopFailures[key] !== failure } == true) {
                        forceConfirmation = null
                    }
                    displayKeys = displays
                    if (consoleWindowKey == null && selectedKey == navigation.selectedKey &&
                        screenGeneration == selectedScreenGeneration && !consolePanelShown && selectedTab != null) {
                        if (screen?.key == selectedKey && selectedTab.surface == OrigamiSurface.CONSOLE) {
                            showSerial(selectedKey!!, returnToScreen = true)
                        } else if (serialKey == selectedKey && screen == null && selectedTab.surface == OrigamiSurface.SCREEN) {
                            retireSerial()
                            serialReturnKey = null
                            showScreen(selectedKey!!)
                        }
                    }
                    if (lifecycle.currentState.isAtLeast(Lifecycle.State.STARTED) &&
                        screenGeneration == selectedScreenGeneration &&
                        consoleWindowKey == null && selectedKey != null && serialKey == selectedKey &&
                        screen == null && selectedTab?.screenReady == true && screenReadyOffered != selectedKey) {
                        offerReadyScreen(selectedKey)
                    }
                    thermalNotices = list.mapNotNull { row ->
                        session?.thermalNoticeFor(row.key)?.let { row.key to it }
                    }.toMap()
                    libraryLoading = false
                    resumeLocalNetworkStart()
                    val presentedKey = screen?.key ?: serialKey
                    val presented = list.firstOrNull { it.key == presentedKey }
                    if (presented?.state == OrigamiMachineState.NOT_RUNNING ||
                        presented?.state == OrigamiMachineState.EXITED) closeDetail()
                    val ready = list.firstOrNull { it.key == openOnStart }
                    if (ready?.state == OrigamiMachineState.STARTING) startingObserved = true
                    val sessionReleased = ready?.key?.let { local.owns(it) } != true
                    when (startupAfterCancellation(ready?.state, startingObserved, startingCancelPending, sessionReleased,
                        ready?.key?.let(local::startFailureFor) != null || ready?.problem != null,
                        ready != null && ready.key in pendingStartKeys)) {
                        StartupResult.OPEN_GUEST -> {
                            openOnStart = null
                            if (ready != null && navigation.selectedKey == ready.key) openGuest(ready)
                        }
                        StartupResult.SHOW_FAILURE -> {
                            startingFailed = true
                            openOnStart = null
                        }
                        StartupResult.WAIT -> Unit
                    }
                }
            }
        }
    }

    private fun finishLibraryRefresh(apply: () -> Unit) {
        runOnUiThread {
            try {
                apply()
            } finally {
                if (libraryRefresh.complete()) refreshLibrary()
            }
        }
    }

    private fun retryLibrary() {
        if (libraryLoading) return
        libraryLoading = true
        if (session != null) {
            refresh()
        } else {
            if (bound) unbindService(connection)
            bound = bindService(Intent(this, SessionService::class.java), connection, Context.BIND_AUTO_CREATE)
            if (!bound) libraryLoading = false
        }
    }

    private fun requestSurface(key: String, surface: OrigamiSurface) {
        val local = session ?: return
        local.withCore(onFailure = { failure -> runOnUiThread {
            if (!isDestroyed) error = failureText(failure, OrigamiAndroidError.COULD_NOT_OPEN_THE_MACHINE_SCREEN)
        } }) { core ->
            core.openMachine(key).use { it.showSurface(surface) }
            runOnUiThread {
                if (!isDestroyed && navigation.selectedKey == key) {
                    if (surface == OrigamiSurface.SCREEN) {
                        retireSerial()
                        serialReturnKey = null
                        showScreen(key)
                    } else {
                        showSerial(key, returnToScreen = screen?.key == key)
                    }
                }
            }
        }
    }

    private fun showScreen(key: String) {
        val local = session ?: return
        if (screen != null || screenLoading) return
        if (!local.owns(key)) {
            error = origamiAndroidError(OrigamiAndroidError.COULD_NOT_OPEN_THE_MACHINE_SCREEN)
            return
        }
        screenLoading = true
        val generation = ++screenGeneration
        local.withCore(onFailure = { failure ->
            runOnUiThread {
                if (generation != screenGeneration) return@runOnUiThread
                screenLoading = false
                if (!isDestroyed && local === session && navigation.selectedKey == key) {
                    error = failureText(failure, OrigamiAndroidError.COULD_NOT_OPEN_THE_MACHINE_SCREEN)
                }
            }
        }) { core ->
            val machine = core.openMachine(key)
            val (view, handle) = try {
                machine.view() to machine.framePlaneHandle().toLong()
            } catch (failure: Exception) {
                machine.close()
                throw failure
            }
            runOnUiThread {
                if (generation == screenGeneration) screenLoading = false
                if (generation != screenGeneration || isDestroyed || local !== session || navigation.selectedKey != key) {
                    NativeDisplay.releaseMachine(handle)
                    machine.close()
                    return@runOnUiThread
                }
                screenReady = false
                screenError = null
                selectedMachineView = view
                screen = ScreenSession(key, machine, handle, local, view)
                screenReadyOffer?.cancel()
                surfaceAnnouncementKey = key
                surfaceAnnouncement = origamiUiString(OrigamiUiString.SHOWING_THE_SCREEN)
                if (restorePanelKey == key) {
                    restorePanelKey = null
                    toggleConsolePanel(key)
                }
            }
        }
    }

    private fun showSerial(key: String, returnToScreen: Boolean = false) {
        if (returnToScreen) {
            serialReturnKey = key
            retireScreen()
            fullScreen = false
        } else {
            serialReturnKey = null
        }
        val local = session ?: return
        if (serial != null || serialLoading) {
            if (serialKey == key && screen == null) {
                surfaceAnnouncementKey = key
                surfaceAnnouncement = origamiUiString(OrigamiUiString.SHOWING_THE_CONSOLE)
            }
            return
        }
        serialLoading = true
        serialPendingKey = key
        val generation = ++serialGeneration
        local.withCore(onFailure = { failure ->
            runOnUiThread {
                if (generation != serialGeneration) return@runOnUiThread
                serialLoading = false
                serialPendingKey = null
                consolePanelShown = false
                if (!isDestroyed) error = failureText(failure, OrigamiAndroidError.COULD_NOT_OPEN_THE_SERIAL_CONSOLE)
            }
        }) { core ->
            val machine = core.openMachine(key)
            runOnUiThread {
                if (isDestroyed || generation != serialGeneration || navigation.selectedKey != key) {
                    machine.close()
                } else {
                    serialLoading = false
                    serialPendingKey = null
                    serialKey = key
                    serialOwner = SerialMachineOwner { machine.close() }
                    serial = machine
                    if (screen == null) {
                        surfaceAnnouncementKey = key
                        surfaceAnnouncement = origamiUiString(OrigamiUiString.SHOWING_THE_CONSOLE)
                    }
                }
            }
        }
    }

    private fun showDiagnostics(key: String?) {
        openOnStart = null
        val previous = key?.let(::guestReturnFor)
        closeDetail()
        guestReturn = previous
        if (key != null) navigation.select(key)
        diagnosticsPage = DiagnosticsPage(key, session)
        if (session == null) diagnosticsFailure = origamiAndroidError(OrigamiAndroidError.COULD_NOT_OPEN_THE_MACHINE_SERVICE)
    }

    private fun visibleDiagnosticsPage(): DiagnosticsPage? = diagnosticsPage?.takeIf {
        (it.key == null || it.key == navigation.selectedKey) && !setup && screen == null && serial == null &&
            settingsKey == null && !preferencesOpen && !aboutOpen
    }

    private suspend fun refreshDiagnostics(page: DiagnosticsPage) {
        if (page.service == null) return
        try {
            lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
                val identity = page.identity ?: readDeviceIdentity(applicationContext).also { page.identity = it }
                pollDeviceDiagnostics(
                    sample = { sampleDiagnostics(page, identity) },
                    publish = { if (visibleDiagnosticsPage() === page) diagnostics = it },
                )
            }
        } catch (cancelled: CancellationException) {
            throw cancelled
        } catch (failure: Exception) {
            if (visibleDiagnosticsPage() === page) {
                diagnostics = null
                diagnosticsFailure = failureText(failure, OrigamiAndroidError.COULD_NOT_LOAD_DIAGNOSTICS)
            }
        }
    }

    private suspend fun sampleDiagnostics(
        page: DiagnosticsPage,
        identity: List<Pair<String, String>>,
    ): List<OrigamiDiagnosticsGroup> = suspendCancellableCoroutine { continuation ->
        requireNotNull(page.service).withCore(onFailure = { continuation.resumeWith(Result.failure(it)) }) { core ->
            if (!continuation.isActive) return@withCore
            val facts = page.facts ?: (core.versionText() to core.hostText()).also { page.facts = it }
            val (device, machine) = page.key?.let { key ->
                core.openMachine(key).use { opened ->
                    val view = opened.view()
                    val report = opened.diagnosticsReportWithoutFrameCounts(origamiStateLabel(view.shown).word)
                    deviceDiagnosticsReport(identity, opened) to report
                }
            } ?: (deviceDiagnosticsReport(identity, null) to null)
            val groups = origamiDiagnosticsGroups(facts.first, facts.second + "\n" + device, machine)
            continuation.resumeWith(Result.success(groups))
        }
    }

    private fun openSetup() {
        openOnStart = null
        closeDetail()
        setup = true
        if (importing) return
        setupMessage = null
        loadSetupOfferings()
    }

    private fun loadSetupOfferings() {
        val local = session ?: return
        val generation = ++setupLoadGeneration
        setupLoading = true
        setupCatalogueError = null
        local.withCore(onFailure = { failure -> runOnUiThread {
            if (!isDestroyed && setup && setupLoadGeneration == generation) {
                offerings = emptyList()
                setupLoading = false
                setupCatalogueError = failureText(failure, OrigamiAndroidError.COULD_NOT_PREPARE_THE_MACHINE)
            }
        } }) { core ->
            core.setAndroidMemoryInfo(androidHostMemory(this))
            val available = core.catalogue()
            runOnUiThread {
                if (!isDestroyed && setup && setupLoadGeneration == generation) {
                    offerings = available
                    setupLoading = false
                    val saved = restoreOfferingKey ?: selectedOffering?.let { it.engine + ":" + it.id }
                    // An empty list leaves the error null so the dialog says no machines are available.
                    if (available.isNotEmpty()) {
                        selectedOffering = available.firstOrNull { it.engine + ":" + it.id == saved }
                        if (setupMemoryMib == null) setupMemoryMib = selectedOffering?.memoryDefaultMib
                        restoreOfferingKey = null
                        selectedOffering?.let { loadReadyDisks(it, restoreReadyDisk) }
                        restoreReadyDisk = null
                    }
                }
            }
        }
    }

    private fun selectSetupOffering(offering: OrigamiOffering) {
        if (selectedOffering?.let { it.id == offering.id && it.engine == offering.engine } == true) return
        selectedOffering = offering
        setupMemoryMib = offering.memoryDefaultMib
        identityDraft = AndroidIdentityDraft()
        identityPreview = null
        identityCaption = null
        identityGeneration++
        pendingMetered = null
        diskProblem = null
        firmwareProblem = null
        useReadyDisk = false
        noSystemDisk = false
        diskChoiceTouched = externalForSetup
        loadReadyDisks(offering)
    }

    private fun loadReadyDisks(offering: OrigamiOffering, restore: String? = null) {
        val local = session ?: return
        val key = offering.engine + ":" + offering.id
        val request = readyDisks.load(key, restore)
        readyLookup?.cancel()
        readyLookup = local.readyDisks(offering.id) { result ->
            runOnUiThread {
                if (!isDestroyed && setup && selectedOffering?.let { it.engine + ":" + it.id } == key && readyDisks.isCurrent(request)) {
                    result.fold(onSuccess = { disks ->
                        readyDisks.complete(request, disks)
                        if (!diskChoiceTouched) useReadyDisk = disks.isNotEmpty()
                        if (disks.isEmpty()) useReadyDisk = false
                    }, onFailure = { failure ->
                        readyDisks.fail(request, failureText(failure, OrigamiAndroidError.COULD_NOT_PREPARE_THE_MACHINE))
                    })
                }
            }
        }
    }

    private fun validateMachineName(name: String) {
        val local = session ?: return
        val generation = ++nameValidationGeneration
        nameValidationPending = true
        nameProblem = null
        local.withCore(onFailure = { failure -> runOnUiThread {
            if (!isDestroyed && local === session && generation == nameValidationGeneration && newName == name) {
                nameValidationPending = false
                nameProblem = failureText(failure, OrigamiAndroidError.COULD_NOT_PREPARE_THE_MACHINE)
            }
        } }) { core ->
            val problem = core.machineNameProblem(name)
            runOnUiThread {
                if (!isDestroyed && local === session && generation == nameValidationGeneration && newName == name) {
                    nameValidationPending = false
                    nameProblem = problem
                }
            }
        }
    }

    private fun previewIdentity(draft: AndroidIdentityDraft) {
        val offering = selectedOffering ?: return
        val local = session ?: return
        val generation = ++identityGeneration
        identityPreview = null
        identityCaption = null
        local.withCore(onFailure = { failure -> runOnUiThread {
            if (generation == identityGeneration && !isDestroyed) setupMessage = failureText(failure, OrigamiAndroidError.COULD_NOT_PREPARE_THE_MACHINE)
        } }) { core ->
            val (id, address) = draft.previewInput()
            val preview = core.previewNewIdentity(offering.id, offering.engine, id, address)
            val next = core.previewNewIdentity(offering.id, offering.engine, "", null)
            runOnUiThread {
                if (generation == identityGeneration && !isDestroyed && identityDraft == draft && selectedOffering == offering) {
                    identityPreview = preview
                    identityCaption = origamiMachineIdCaption(next.emuId)
                }
            }
        }
    }

    private fun identityRequest(): OrigamiIdentityRequest? = when (identityDraft.mode) {
        AndroidIdentityMode.AUTOMATIC -> null
        AndroidIdentityMode.MANUAL -> {
            val (id, address) = identityDraft.previewInput()
            OrigamiIdentityRequest(id.takeIf { it.isNotBlank() }, address)
        }
    }

    private fun selectedMemoryAllowed(offering: OrigamiOffering): Boolean {
        val selected = setupMemoryMib ?: offering.memoryDefaultMib
        return offering.memoryChoices.firstOrNull { it.mib == selected }?.allowed == true
    }

    private fun createMachine() {
        val offering = selectedOffering ?: return
        if (session == null || importing || newName.isBlank() || nameValidationPending || nameProblem != null ||
            firmwareProblem != null || (!useReadyDisk && !noSystemDisk && diskProblem != null) ||
            identityPreview == null || identityPreview?.problem != null ||
            !selectedMemoryAllowed(offering)) return
        creationFailed = false
        val staged = externalSelection?.takeIf { externalForSetup }
        if (staged != null) {
            val prom = if (origamiRequiresLocalProm(offering.engine)) promUri ?: return else null
            val started = try {
                machineImport.startExternalMachine(newName, offering.id, offering.engine, prom, staged.id,
                    identityRequest(), setupMemoryMib)
            } catch (failure: Exception) {
                error = failureText(failure, OrigamiAndroidError.COULD_NOT_TRANSFER_THE_MACHINE)
                false
            }
            if (started) {
                externalSelection = null
                externalForSetup = false
                externalCreationInFlight = true
                importing = true
                setupProgress = null
                setupMessage = origamiTransferLabel(OrigamiTransferLabel.IMPORTING_MACHINE)
            } else if (error == null) error = origamiAndroidError(OrigamiAndroidError.THE_COPIED_FILE_IS_NO_LONGER)
        } else if (noSystemDisk) {
            val prom = if (origamiRequiresLocalProm(offering.engine)) promUri ?: return else null
            if (machineImport.start(newName, offering.id, offering.engine, prom, null, identityRequest(), setupMemoryMib)) {
                importing = true
                setupProgress = null
                setupMessage = origamiTransferLabel(OrigamiTransferLabel.IMPORTING_MACHINE)
            } else error = origamiAndroidError(OrigamiAndroidError.COULD_NOT_TRANSFER_THE_MACHINE)
        } else if (useReadyDisk) {
            val disk = readyDisks.selected ?: return
            val prom = if (origamiRequiresLocalProm(offering.engine)) promUri ?: return else null
            val metered = getSystemService(ConnectivityManager::class.java)?.isActiveNetworkMetered != false
            if (readyDisks.needsConfirmation(metered)) {
                pendingMetered = Triple(offering.engine + ":" + offering.id, disk.name, prom)
                return
            }
            startReadyMachine(offering, disk.name, prom)
        } else {
            val rom = if (origamiRequiresLocalProm(offering.engine)) promUri ?: return else null
            val disk = diskUri ?: return
            importing = true
            setupProgress = null
            setupMessage = origamiTransferLabel(OrigamiTransferLabel.IMPORTING_MACHINE)
            machineImport.start(newName, offering.id, offering.engine, rom, disk, identityRequest(), setupMemoryMib)
        }
    }

    private fun startReadyMachine(offering: OrigamiOffering, disk: String, prom: Uri?) {
        if (!setup || importing || session == null || !useReadyDisk ||
            selectedOffering?.let { it.engine + ":" + it.id } != offering.engine + ":" + offering.id ||
            !selectedMemoryAllowed(offering) || readyDisks.selected?.name != disk || newName.isBlank() ||
            nameValidationPending || nameProblem != null || firmwareProblem != null || identityPreview?.problem != null || identityPreview == null ||
            (origamiRequiresLocalProm(offering.engine) && (prom == null || promUri != prom))) return
        importing = true
        setupProgress = null
        setupMessage = origamiTransferLabel(OrigamiTransferLabel.IMPORTING_MACHINE)
        machineImport.startReady(newName, offering.id, offering.engine, disk, prom, identityRequest(), setupMemoryMib)
    }

    private fun showTransferWarning(warning: String) {
        lifecycleScope.launch { snackbars.showSnackbar(warning) }
    }

    private fun observeMachineImport() {
        lifecycleScope.launch {
            repeatOnLifecycle(Lifecycle.State.STARTED) {
                machineImport.status.collect { status ->
                    importing = status.active
                    diskChoiceRequest = (status as? MachineImportStatus.AwaitingDiskChoice)?.runId
                    if (status == MachineImportStatus.Cancelling) {
                        setupProgress = null
                        setupMessage = origamiTransferLabel(OrigamiTransferLabel.CANCELLING)
                    }
                    if (status is MachineImportStatus.Finished && machineImport.consume(status)) {
                        setupProgress = null
                        when (val result = status.result) {
                            is MachineImportResult.Created -> {
                                val wasVisible = setup || transferVisible
                                clearSetupDraft()
                                transferVisible = false
                                if (wasVisible) navigation.select(result.key)
                                result.warning?.let(::showTransferWarning)
                                refresh()
                            }
                            is MachineImportResult.CdImported -> {
                                cdTransferKey = null
                                transferVisible = false
                                loadCd(result.key)
                                result.warning?.let(::showTransferWarning)
                                refresh()
                            }
                            is MachineImportResult.Exported -> {
                                transferVisible = false
                                lifecycleScope.launch { snackbars.showSnackbar(result.warning ?: origamiExported(result.name)) }
                                refresh()
                            }
                            is MachineImportResult.DiskAdded -> {
                                diskAddKey = null
                                transferVisible = false
                                result.warning?.let(::showTransferWarning)
                                if (settingsKey == result.key) loadSettings(result.key)
                                refresh()
                            }
                            is MachineImportResult.FirmwareRepaired -> {
                                firmwareRepairKey = null
                                transferVisible = false
                                result.warning?.let(::showTransferWarning)
                                refresh()
                            }
                            is MachineImportResult.DiskRepaired -> {
                                diskRepairKey = null
                                transferVisible = false
                                result.warning?.let(::showTransferWarning)
                                refresh()
                            }
                            is MachineImportResult.ExternalStaged -> {
                                externalStageInFlight = false
                                transferVisible = false
                                externalSelection = result.selection
                                externalDestinationOpen = true
                                result.warning?.let(::showTransferWarning)
                            }
                            is MachineImportResult.Cancelled -> {
                                if (status.kind == MachineTransferKind.EXTERNAL_STAGE) externalStageInFlight = false
                                result.warning?.let(::showTransferWarning)
                                externalCreationInFlight = false
                                transferVisible = false
                                cdTransferKey = null
                                diskRepairKey = null
                                diskAddKey = null
                                firmwareRepairKey = null
                                if (setup) setupMessage = null
                            }
                            is MachineImportResult.DiskCheckCancelled -> {
                                result.warning?.let(::showTransferWarning)
                                checkError = null
                                if (preferencesOpen) loadDownloads()
                            }
                            is MachineImportResult.DiskChecked -> {
                                checkError = null
                                result.warning?.let(::showTransferWarning)
                                if (preferencesOpen) loadDownloads()
                            }
                            is MachineImportResult.Failed -> {
                                if (status.kind == MachineTransferKind.EXTERNAL_STAGE) externalStageInFlight = false
                                val checkingDisks = status.kind == MachineTransferKind.DISK_CHECK
                                // The copies may be in use although the move was refused.
                                diskAddKey?.takeIf { it == settingsKey }?.let(::loadSettings)
                                cdTransferKey = null
                                diskRepairKey = null
                                diskAddKey = null
                                firmwareRepairKey = null
                                transferVisible = false
                                if (checkingDisks && preferencesOpen) {
                                    checkError = result.message
                                } else if (setup && status.kind == MachineTransferKind.CREATE) {
                                    creationFailed = !externalCreationInFlight
                                    when (result.field) {
                                        CreateFailureField.NAME -> nameProblem = result.message
                                        CreateFailureField.DISK -> diskProblem = result.message
                                        CreateFailureField.FIRMWARE -> firmwareProblem = result.message
                                        null -> Unit
                                    }
                                    setupMessage = if (externalCreationInFlight)
                                        result.message + "\n" + origamiAndroidError(OrigamiAndroidError.THE_COPIED_FILE_IS_NO_LONGER)
                                    else result.message.takeIf { result.field == null }
                                    externalCreationInFlight = false
                                    if (offerings.isEmpty()) loadSetupOfferings()
                                } else {
                                    error = if (status.kind == MachineTransferKind.CREATE && externalCreationInFlight)
                                        result.message + "\n" + origamiAndroidError(OrigamiAndroidError.THE_COPIED_FILE_IS_NO_LONGER) else result.message
                                    if (status.kind == MachineTransferKind.CREATE) externalCreationInFlight = false
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    private fun cancelSetup() {
        if (importing) {
            machineImport.cancel()
            setupMessage = origamiTransferLabel(OrigamiTransferLabel.CANCELLING)
        } else {
            dismissSetup()
        }
    }

    private fun hasSetupDraft(): Boolean = newName.isNotBlank() || promUri != null || diskUri != null ||
        selectedOffering != null || restoreOfferingKey != null || restoreReadyDisk != null ||
        identityDraft != AndroidIdentityDraft() || setupMemoryMib != null || diskChoiceTouched ||
        noSystemDisk || useReadyDisk || externalForSetup

    private fun dismissSetup() {
        if (importing) {
            setup = false
        } else if (hasSetupDraft()) {
            discardSetup = true
        } else {
            clearSetupDraft()
        }
    }

    private fun clearSetupDraft() {
        if (externalForSetup) discardExternalSelection()
        setup = false
        readyLookup?.cancel()
        readyLookup = null
        readyDisks.clear()
        useReadyDisk = false
        noSystemDisk = false
        diskChoiceTouched = false
        restoreReadyDisk = null
        pendingMetered = null
        setupLoadGeneration++
        setupLoading = false
        setupCatalogueError = null
        discardSetup = false
        selectedOffering = null
        restoreOfferingKey = null
        newName = ""
        nameValidationGeneration++
        nameValidationPending = false
        nameProblem = null
        diskProblem = null
        firmwareProblem = null
        creationFailed = false
        externalCreationInFlight = false
        identityDraft = AndroidIdentityDraft()
        identityPreview = null
        identityCaption = null
        identityGeneration++
        setupMemoryMib = null
        promUri = null
        diskUri = null
        setupMessage = null
    }

    private fun loadNetwork(key: String) {
        val local = session ?: return
        val request = networkSettings.load(key)
        local.withCore(onFailure = { failure ->
            runOnUiThread {
                if (!isDestroyed && local === session) {
                    val current = networkSettings.fail(request, (failure as? CoreException)?.let { origamiErrorInfo(it).message })
                    if (current && pendingNetworkStart == key) pendingNetworkStart = null
                }
            }
        }) { core ->
            val mode = core.openMachine(key).use { it.settings().network.mode }
            val outboundAvailable = origamiHostNetworkModes().any { it.mode == OrigamiNetworkMode.USER }
            runOnUiThread {
                if (!isDestroyed && local === session) {
                    networkSettings.complete(request, mode, outboundAvailable)
                    resumeLocalNetworkStart()
                    if (pendingNetworkStart == key && navigation.selectedKey == key &&
                        networkSettings.forMachine(key)?.pending == false) {
                        pendingNetworkStart = null
                        if (networkSettings.canStart(key)) requestStart(key)
                    }
                }
            }
        }
    }

    private fun saveNetwork(key: String, mode: OrigamiNetworkMode) {
        val local = session ?: return
        val outboundAvailable = networkSettings.forMachine(key)?.outboundAvailable == true
        if (mode == OrigamiNetworkMode.USER && !outboundAvailable) return
        val request = networkSettings.save(key) ?: return
        local.withCore(onFailure = { failure ->
            runOnUiThread { networkSettings.fail(request, (failure as? CoreException)?.let { origamiErrorInfo(it).message }) }
        }) { core ->
            val saved = core.openMachine(key).use { machine ->
                machine.setNetwork(mode, "", null, null)
                machine.settings().network.mode
            }
            if (saved != mode) throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_SAVE_NETWORK_SETTINGS))
            runOnUiThread { if (!isDestroyed) networkSettings.complete(request, saved, outboundAvailable) }
        }
    }

    private fun loadCd(key: String) {
        val generation = ++cdGeneration
        cdDetails = null
        session?.withCore(onFailure = { failure ->
            runOnUiThread {
                if (!isDestroyed && cdGeneration == generation && navigation.selectedKey == key) {
                    cdDetails = null
                    cdMessage = key to (failureText(failure, OrigamiAndroidError.COULD_NOT_LOAD_CD_SETTINGS))
                }
            }
        }) { core ->
            val details = core.openMachine(key).use { CdDetails(key, it.cdChange()) }
            runOnUiThread {
                if (!isDestroyed && cdGeneration == generation && navigation.selectedKey == key) cdDetails = details
            }
        }
    }

    private fun editCd(key: String, cancellation: MediaCancellation? = null, edit: (OrigamiMachine) -> Unit) {
        val local = session
        if (local == null || cdBusyKey != null || diskRepairKey != null || diskAddKey != null) {
            cancellation?.close()
            return
        }
        cdGeneration++
        cdBusyKey = key
        cdCancellation = cancellation
        cdMessage = null
        fun finish(failure: Exception?) {
            cancellation?.close()
            runOnUiThread {
                if (!isDestroyed) {
                    cdBusyKey = null
                    cdCancellation = null
                    cdMessage = failure?.let { key to (failureText(it, OrigamiAndroidError.COULD_NOT_CHANGE_THE_CD)) }
                    if (navigation.selectedKey == key) loadCd(key)
                    if (settingsKey == key) loadSettings(key)
                }
            }
        }
        local.withCore(onFailure = ::finish) { core ->
            val machine = core.openMachine(key)
            Thread({
                val failure = try {
                    machine.use(edit)
                    null
                } catch (problem: Exception) {
                    problem
                }
                finish(failure)
            }, "Origami CD media").start()
        }
    }

    private fun importCd(key: String, uri: Uri, drive: String? = null) {
        if (importing) return
        cdTransferKey = key
        if (drive == null) machineImport.startCdImport(key, uri)
        else machineImport.startCdReplace(key, drive, uri)
        transferVisible = true
    }

    @Composable
    private fun cdControls(key: String) {
        val details = cdDetails?.takeIf { it.key == key }
        val busy = cdBusyKey != null || cdTransferKey != null || diskRepairKey != null || diskAddKey != null
        if (details != null) {
            RemovableMedia(details.change, busy = busy,
                onChoose = { chooseCdFor(key, details.name) },
                onDetach = { name -> editCd(key) { it.changeMedia(name, null) } })
        }
        if (cdBusyKey == key && cdCancellation != null) {
            TextButton(onClick = { cdCancellation?.cancel() }) { Text(origamiUiString(OrigamiUiString.CANCEL)) }
        }
        cdMessage?.takeIf { it.first == key }?.second?.let { Text(it) }
    }

    private fun prefs() = getSharedPreferences(PreferenceKeys.FILE, MODE_PRIVATE)

    private fun savePreferences(value: AndroidPreferencesState) {
        preferences = value
        prefs().edit()
            .putString(PreferenceKeys.TOUCH_MODE, value.touchMode.name)
            .putString(PreferenceKeys.MOUSE_MODE, value.mouseMode.name)
            .putBoolean(PreferenceKeys.PAUSE_IN_BACKGROUND, value.pauseInBackground)
            .putBoolean(PreferenceKeys.EXTRA_KEYS, value.extraKeys)
            .putBoolean(PreferenceKeys.THOROUGH_CHECK, value.thoroughCheck)
            .apply()
    }

    private fun touchOverride(key: String): AndroidTouchMode? {
        if (touchOverrides.containsKey(key)) return touchOverrides[key]
        return prefs().getString(PreferenceKeys.touchOverride(key), null)?.let { name ->
            AndroidTouchMode.entries.firstOrNull { it.name == name }
        }
    }

    private fun setTouchOverride(key: String, value: AndroidTouchMode?) {
        touchOverrides = touchOverrides + (key to value)
        prefs().edit().putString(PreferenceKeys.touchOverride(key), value?.name).apply()
    }

    private fun mouseOverride(key: String): AndroidMouseMode? {
        if (mouseOverrides.containsKey(key)) return mouseOverrides[key]
        return prefs().getString(PreferenceKeys.mouseOverride(key), null)?.let { name -> AndroidMouseMode.entries.firstOrNull { it.name == name } }
    }

    private fun setMouseOverride(key: String, value: AndroidMouseMode?) {
        mouseOverrides = mouseOverrides + (key to value)
        prefs().edit().putString(PreferenceKeys.mouseOverride(key), value?.name).apply()
    }

    private fun retireSerial() {
        serialGeneration++
        serialLoading = false
        serialPendingKey = null
        serial = null
        serialKey = null
        serialOwner?.retire()
        serialOwner = null
        consolePanelShown = false
    }

    private fun retireScreen() {
        screenGeneration++
        screenLoading = false
        val old = screen
        screen = null
        old?.lease?.retire()
    }

    private fun closeDetail() {
        pendingNetworkStart = null
        startingOverlayKey = null
        guestReturn = null
        liveForcePendingKey = null
        liveForceConfirmation = null
        restorePanelKey = null
        guestOpenGeneration++
        retireScreen()
        retireSerial()
        serialReturnKey = null
        fullScreen = false
        settingsKey = null
        settingsPage = null
        settingsBusy = false
        diagnosticsPage = null
        diagnostics = null
        diagnosticsFailure = null
        preferencesOpen = false
        aboutOpen = false
    }

    private fun guestReturnFor(key: String): GuestReturn? = when {
        screen?.key == key -> GuestReturn(key, OrigamiSurface.SCREEN, consolePanelShown, fullScreen, null)
        serialKey == key && serial != null -> GuestReturn(key, OrigamiSurface.CONSOLE, false, fullScreen, serialReturnKey)
        else -> null
    }

    private fun closeGuestSubpage() {
        val previous = guestReturn
        closeDetail()
        if (previous == null || navigation.selectedKey != previous.key) return
        val local = session ?: return
        val generation = ++guestOpenGeneration
        local.withCore(onFailure = { failure -> runOnUiThread {
            if (generation == guestOpenGeneration && !isDestroyed && local === session) {
                error = failureText(failure, OrigamiAndroidError.COULD_NOT_OPEN_THE_MACHINE_SCREEN)
            }
        } }) { core ->
            val state = core.openMachine(previous.key).use { it.view().state }
            runOnUiThread {
                if (generation != guestOpenGeneration || isDestroyed || local !== session ||
                    navigation.selectedKey != previous.key ||
                    (state != OrigamiMachineState.RUNNING && state != OrigamiMachineState.PAUSED)) return@runOnUiThread
                fullScreen = previous.fullScreen
                if (previous.surface == OrigamiSurface.SCREEN) {
                    restorePanelKey = previous.key.takeIf { previous.panel }
                    showScreen(previous.key)
                } else {
                    showSerial(previous.key)
                    serialReturnKey = previous.serialReturnKey
                }
            }
        }
    }

    private fun closeGuest() {
        closeDetail()
        navigation.showLibrary()
    }

    private fun backFromGuest(expanded: Boolean) {
        if (consoleWindowKey != null) finish()
        else if (expanded && fullScreen) fullScreen = false
        else closeGuest()
    }

    private fun openGuest(row: OrigamiMachineSummary) = openGuest(row.key)

    private fun openGuest(key: String) {
        val local = session ?: return
        val generation = ++guestOpenGeneration
        local.withCore(onFailure = { failure -> runOnUiThread {
            if (generation == guestOpenGeneration && !isDestroyed) error = failureText(failure, OrigamiAndroidError.COULD_NOT_OPEN_THE_MACHINE_SCREEN)
        } }) { core ->
            val tab = core.openMachine(key).use { it.stage(OrigamiPlatform.ANDROID) }
            runOnUiThread {
                if (generation == guestOpenGeneration && !isDestroyed && navigation.selectedKey == key) {
                    if (tab.surface == OrigamiSurface.SCREEN) showScreen(key) else showSerial(key)
                }
            }
        }
    }

    private fun changeMachineSelection(key: String, closeCurrent: Boolean = false) {
        if (navigation.selectedKey != key) {
            pendingNetworkStart = null
            pendingStart = null
            localNetworkStart = null
            localNetworkExplanation = false
            localNetworkResume = false
            localNetworkAfterNotification = false
            openOnStart = null
            restoreScreenKey = null
            restoreSerialKey = null
            restoreSerialReturnKey = null
            closeDetail()
        } else if (closeCurrent) {
            closeDetail()
        }
        navigation.select(key)
    }

    private fun selectMachine(key: String) {
        changeMachineSelection(key)
        val row = machines.find { it.key == key } ?: return
        if (row.state == OrigamiMachineState.RUNNING || row.state == OrigamiMachineState.PAUSED) {
            openGuest(row)
        }
    }

    private fun refreshDeviceWarnings() {
        lifecycleScope.launch {
            val result = withContext(Dispatchers.IO) {
                val manager = getSystemService(android.os.storage.StorageManager::class.java)
                val free = runCatching { manager.getAllocatableBytes(android.os.storage.StorageManager.UUID_DEFAULT) }
                    .getOrElse { filesDir.usableSpace }.coerceAtLeast(0)
                val storageLow = registerReceiver(null, android.content.IntentFilter(Intent.ACTION_DEVICE_STORAGE_LOW)) != null
                if (storageLow || free < 2_000_000_000L) free.toULong() else null
            }
            lowStorageFree = result
        }
    }

    private fun openStoragePreferences() {
        openPreferences()
        preferencesStorage = true
    }

    private fun openPreferences() {
        preferencesStorage = false
        openOnStart = null
        closeDetail()
        preferencesOpen = true
        loadDownloads()
    }

    private fun loadDownloads() {
        val local = session ?: return
        local.withCore(onFailure = { failure ->
            runOnUiThread { if (!isDestroyed) error = failureText(failure, OrigamiAndroidError.COULD_NOT_LOAD_MACHINE_SETTINGS) }
        }) { core ->
            val disks = core.cachedDisks()
            val machineBytes = File(filesDir, "machines").walkTopDown().filter { it.isFile }.sumOf { it.length() }
            val usage = AndroidStorageUsage(machineBytes.toULong(), disks.sumOf { it.bytes.toLong() }.toULong(),
                filesDir.usableSpace.toULong())
            runOnUiThread {
                if (!isDestroyed && preferencesOpen) {
                    downloadedDisks = disks
                    storageUsage = usage
                }
            }
        }
    }

    private fun removeDownload(key: String) {
        session?.withCore(onFailure = { failure ->
            runOnUiThread { if (!isDestroyed) error = failureText(failure, OrigamiAndroidError.COULD_NOT_SAVE_MACHINE_SETTINGS) }
        }) { core ->
            core.removeCachedDisk(key)
            runOnUiThread { if (!isDestroyed && preferencesOpen) loadDownloads() }
        }
    }

    private fun refreshLocalNetworkPermission() {
        localNetworkGranted = localNetworkAvailable(Build.VERSION.SDK_INT,
            Build.VERSION.SDK_INT < 37 || checkSelfPermission(Manifest.permission.ACCESS_LOCAL_NETWORK) == PackageManager.PERMISSION_GRANTED)
    }

    private fun allowLocalNetwork() {
        if (Build.VERSION.SDK_INT < 37) return
        if (prefs().getBoolean(PreferenceKeys.LOCAL_NETWORK_ASKED, false) &&
            !shouldShowRequestPermissionRationale(Manifest.permission.ACCESS_LOCAL_NETWORK)) {
            startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS).setData(Uri.fromParts("package", packageName, null)))
        } else {
            localNetworkPermission.launch(Manifest.permission.ACCESS_LOCAL_NETWORK)
        }
    }

    private fun openNotificationSettings() {
        startActivity(Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS)
            .putExtra(Settings.EXTRA_APP_PACKAGE, packageName))
    }

    private fun openSettings(key: String) {
        openOnStart = null
        val previous = guestReturnFor(key)
        closeDetail()
        guestReturn = previous
        settingsKey = key
        loadSettings(key)
    }

    /** [modules] is the page a change of modules came back with, which says what was refused. */
    private fun loadSettings(key: String, modules: OrigamiModulePane? = null) {
        session?.withCore(onFailure = { failure ->
            runOnUiThread {
                if (!isDestroyed && settingsKey == key) {
                    settingsBusy = false
                    error = failureText(failure, OrigamiAndroidError.COULD_NOT_LOAD_MACHINE_SETTINGS)
                }
            }
        }) { core ->
            core.setAndroidMemoryInfo(androidHostMemory(this))
            val machines = core.listMachines()
            var rowsFailure: Exception? = null
            val page = core.openMachine(key).use { machine ->
                val view = machine.view()
                val settings = machine.settings()
                val rows = try {
                    machine.driveRows()
                } catch (failure: Exception) {
                    rowsFailure = failure
                    android.util.Log.w("Origami", "Could not read the drive titles", failure)
                    emptyList()
                }
                fun problem(result: Result<*>) = result.exceptionOrNull()?.let {
                    failureText(it, OrigamiAndroidError.COULD_NOT_LOAD_MACHINE_SETTINGS)
                }
                val stopped = view.state == OrigamiMachineState.NOT_RUNNING || view.state == OrigamiMachineState.EXITED
                val engines = runCatching { if (stopped) machine.engineRows() else emptyList() }
                val modulePane = runCatching { modules ?: machine.modulePane() }
                SettingsPage(key, view.name, settingsModelLabel(machines, key, view.product), settings,
                    runCatching { machine.bootConsole() }.getOrNull(),
                    settings.memoryChoices, rows,
                    core.engines().firstOrNull { it.id == view.engine }?.name ?: view.engine,
                    engines.getOrDefault(emptyList()), problem(engines), modulePane.getOrNull(), problem(modulePane))
            }
            runOnUiThread {
                if (!isDestroyed && settingsKey == key) {
                    settingsPage = page
                    settingsBusy = false
                    rowsFailure?.let { error = failureText(it, OrigamiAndroidError.COULD_NOT_LOAD_MACHINE_SETTINGS) }
                }
            }
        }
    }

    private fun changeModules(key: String, action: OrigamiModuleAction) {
        var modules: OrigamiModulePane? = null
        editSettings(key, reload = { loadSettings(key, modules) }) { modules = it.changeModules(action) }
    }

    private fun editSettings(key: String, reload: () -> Unit = { loadSettings(key) }, edit: (OrigamiMachine) -> Unit) {
        val local = session ?: return
        if (settingsBusy) return
        settingsBusy = true
        local.withCore(onFailure = { failure ->
            runOnUiThread {
                settingsBusy = false
                if (!isDestroyed && settingsKey == key) error = failureText(failure, OrigamiAndroidError.COULD_NOT_SAVE_MACHINE_SETTINGS)
            }
        }) { core ->
            core.openMachine(key).use(edit)
            runOnUiThread {
                // The page stays locked until it is read again.
                if (!isDestroyed && settingsKey == key) reload() else settingsBusy = false
            }
        }
    }

    private fun copyAndMove(key: String, to: OrigamiEngineRow) {
        if (importing || !machineImport.startDiskCopy(key, to.id, to.drives.map { it.id })) return
        diskAddKey = key
        transferVisible = true
    }

    private fun addSharedFolder(key: String, name: String) {
        editSettings(key) { machine ->
            origamiCheckShareName(name)
            val root = File(filesDir, "shared").toPath()
            fun ensureDirectory(path: java.nio.file.Path) {
                try {
                    java.nio.file.Files.createDirectory(path)
                } catch (_: java.nio.file.FileAlreadyExistsException) {
                    if (!java.nio.file.Files.isDirectory(path, java.nio.file.LinkOption.NOFOLLOW_LINKS)) throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_SAVE_MACHINE_SETTINGS))
                }
            }
            ensureDirectory(root)
            val folder = root.resolve(name)
            ensureDirectory(folder)
            machine.applyChange(OrigamiChange.AddShare(name, folder.toString()))
        }
    }

    private fun chooseMissingDisk(key: String) {
        val local = session ?: return
        if (importing || diskRepairKey != null || repairLookupKey != null) return
        repairLookupKey = key
        local.withCore(onFailure = { failure -> runOnUiThread {
            repairLookupKey = null
            if (!isDestroyed) error = failureText(failure, OrigamiAndroidError.COULD_NOT_LOAD_THE_MACHINE_LIBRARY)
        } }) { core ->
            val drive = core.openMachine(key).use { it.missingDiskForRepair() }
            runOnUiThread {
                repairLookupKey = null
                if (!isDestroyed && navigation.selectedKey == key && !importing) {
                    if (drive == null) refresh() else {
                        repairPickerKey = key
                        repairPickerDrive = drive
                        chooseRepairDisk.launch(arrayOf("*/*"))
                    }
                }
            }
        }
    }

    private fun chooseCdFor(key: String, drive: String? = null) {
        cdPickerKey = key
        cdPickerDrive = drive
        chooseCd.launch(arrayOf("*/*"))
    }

    private fun sendSessionAction(key: String, action: String) {
        when (action) {
            SessionService.ACTION_STOP -> { powerKey = key; return }
            SessionService.ACTION_RESET -> { resetKey = key; return }
        }
        dispatchSessionAction(key, action)
    }

    private fun requestLiveForceQuit(key: String) {
        val local = session ?: return
        val active = screen?.takeIf { it.key == key } ?: return
        if (navigation.selectedKey != key || liveForcePendingKey != null || liveForceConfirmation != null) return
        liveForcePendingKey = key
        local.liveForceQuitConfirmation(key) { confirmation ->
            if (isDestroyed || local !== session || screen !== active || liveForcePendingKey != key) return@liveForceQuitConfirmation
            liveForcePendingKey = null
            if (confirmation != null && navigation.selectedKey == key && screen === active &&
                powerKey == null && resetKey == null && forceConfirmation == null && error == null && !setup && settingsKey == null) {
                liveForceConfirmation = key to confirmation
            }
        }
    }

    private fun dispatchSessionAction(key: String, action: String) {
        startService(Intent(this, SessionService::class.java).apply {
            this.action = action
            putExtra(SessionService.EXTRA_MACHINE, key)
        })
    }

    private fun canStartMachine(key: String): Boolean {
        if (machines.none { it.key == key }) return false
        val allowed = startProblems[key] == null
        return key !in sessionOwnedKeys && session?.owns(key) != true && networkSettings.canStart(key) && allowed && cdBusyKey != key && cdTransferKey != key &&
            diskRepairKey != key && diskAddKey != key && firmwareRepairKey != key && firmwarePickerKey != key
    }

    private fun requestStartFromLibrary(key: String) = requestStartOn(key, null)

    /** A null [engine] starts the machine on its own; another start in between forgets the choice. */
    private fun requestStartOn(key: String, engine: OrigamiEngineRow?) {
        startOn = engine?.let { on -> StartOn(key, on.id, on.standIns.map { it.id }.toTypedArray()) }
        if (session == null) return
        val row = machines.firstOrNull { it.key == key } ?: return
        if ((row.state == OrigamiMachineState.NOT_RUNNING || row.state == OrigamiMachineState.EXITED) &&
            startProblems[key] != null) return
        if (cdBusyKey == key || cdTransferKey == key || diskRepairKey == key || diskAddKey == key ||
            firmwareRepairKey == key || firmwarePickerKey == key) return
        if (navigation.selectedKey != key) selectMachine(key)
        if (networkSettings.canStart(key)) requestStart(key)
        else {
            pendingNetworkStart = key
            loadNetwork(key)
        }
    }

    private fun requestStart(key: String) {
        if (!canStartMachine(key)) return
        interruption.start()
        if (!prefs().getBoolean(PreferenceKeys.POWER_NOTE_SEEN, false)) {
            powerNote = key
        } else {
            offerNotificationPermission(key)
        }
    }

    private fun offerNotificationPermission(key: String) {
        val enabled = getSystemService(NotificationManager::class.java).areNotificationsEnabled()
        if (Build.VERSION.SDK_INT >= 33 &&
            checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED &&
            !prefs().getBoolean(PreferenceKeys.NOTIFICATION_EXPLAINED, false)) {
            askNotifications = key
        } else {
            notificationNotice = !enabled
            offerLocalNetworkPermission(key)
        }
    }

    private fun resumeLocalNetworkStart() {
        val key = localNetworkStart ?: return
        if (!localNetworkResume) return
        val row = machines.firstOrNull { it.key == key }
        val eligible = row?.state == OrigamiMachineState.NOT_RUNNING || row?.state == OrigamiMachineState.EXITED
        val network = networkSettings.forMachine(key)
        when (localNetworkResumeDecision(key, navigation.selectedKey, libraryLoading, eligible,
            network != null && !network.pending, canStartMachine(key))) {
            PendingNetworkStart.WAIT -> return
            PendingNetworkStart.CANCEL -> {
                localNetworkStart = null
                localNetworkResume = false
                localNetworkAfterNotification = false
            }
            PendingNetworkStart.START -> {
                val afterNotification = localNetworkAfterNotification
                localNetworkStart = null
                localNetworkResume = false
                localNetworkAfterNotification = false
                if (afterNotification) offerLocalNetworkPermission(key) else startMachine(key)
            }
        }
    }

    private fun offerLocalNetworkPermission(key: String) {
        if (!canStartMachine(key) || navigation.selectedKey != key) return
        refreshLocalNetworkPermission()
        if (shouldExplainLocalNetwork(Build.VERSION.SDK_INT, networkSettings.forMachine(key)?.mode,
                localNetworkGranted, prefs().getBoolean(PreferenceKeys.LOCAL_NETWORK_ASKED, false))) {
            localNetworkStart = key
            localNetworkExplanation = true
        } else {
            startMachine(key)
        }
    }

    private fun startMachine(key: String) {
        if (!canStartMachine(key)) return
        navigation.select(key)
        openOnStart = key
        startingOverlayKey = key
        startingFailed = false
        startingCancelPending = false
        startingObserved = false
        startingProduct = machines.firstOrNull { it.key == key }?.product
        startForegroundService(Intent(this, SessionService::class.java).apply {
            action = SessionService.ACTION_START
            putExtra(SessionService.EXTRA_MACHINE, key)
            startOn?.takeIf { it.key == key }?.let { on ->
                putExtra(SessionService.EXTRA_ENGINE, on.engine)
                putExtra(SessionService.EXTRA_STAND_INS, on.standIns)
            }
        })
        startOn = null
    }

    private fun handleNotification(intent: Intent) {
        if (intent.action == MachineImportService.OPEN_IMPORT) {
            if (machineImport.status.value.active) {
                if (machineImport.isDiskCheck()) openStoragePreferences()
                else if (machineImport.titleString() == OrigamiTransferLabel.CREATING_MACHINE) openSetup() else transferVisible = true
            }
            return
        }
        val key = intent.getStringExtra(SessionService.EXTRA_MACHINE) ?: return
        // Only the service's own notification carries the token of a live session.
        val local = session
        if (local == null) {
            notificationAwaitingService = intent
            return
        }
        if (!local.isCurrentSession(key, intent.getStringExtra(SessionService.EXTRA_SESSION))) return
        if (intent.getBooleanExtra(SessionService.EXTRA_STOP_FAILURE, false)) {
            changeMachineSelection(key, closeCurrent = true)
            setup = false
            discardSetup = false
            restoreScreenKey = null
        } else if (intent.getBooleanExtra(SessionService.EXTRA_POWER_OFF, false)) {
            changeMachineSelection(key, closeCurrent = true)
            powerKey = key
        } else {
            changeMachineSelection(key)
            restoreScreenKey = key
            if (session != null) {
                restoreScreenKey = null
                openGuest(key)
            }
        }
    }

    private fun discardExternalSelection() {
        val selection = externalSelection ?: return
        externalSelection = null
        externalDestinationOpen = false
        externalForSetup = false
        externalCleanup = true
        machineImport.discardExternalAsync(selection.id) { result ->
            if (!isDestroyed) {
                externalCleanup = false
                result.exceptionOrNull()?.let { error = failureText(it, OrigamiAndroidError.COULD_NOT_TRANSFER_THE_MACHINE) }
            }
        }
    }

    private fun restoreExternalSelection(id: String?, forSetup: Boolean) {
        externalRestoring = true
        lifecycleScope.launch {
            val result = withContext(Dispatchers.IO) { runCatching { machineImport.pendingExternal() } }
            if (isDestroyed) return@launch
            externalRestoring = false
            result.fold(onSuccess = { selection ->
                if (selection != null && (id == null || selection.id == id)) {
                    externalSelection = selection
                    externalForSetup = forSetup
                    externalDestinationOpen = !forSetup
                } else if (id != null && !machineImport.status.value.active) {
                    error = origamiAndroidError(OrigamiAndroidError.THE_COPIED_FILE_IS_NO_LONGER)
                }
            }, onFailure = { failure -> error = failureText(failure, OrigamiAndroidError.COULD_NOT_TRANSFER_THE_MACHINE) })
        }
    }

    private fun stageExternalMedia(reference: ExternalMediaReference): Boolean {
        if (externalSelection != null || externalCleanup || externalRestoring) {
            error = origamiAndroidError(OrigamiAndroidError.FINISH_OR_DISCARD_THE_COPIED_FILE)
            return false
        }
        if (machineImport.status.value.active) {
            error = origamiAndroidError(OrigamiAndroidError.FINISH_THE_CURRENT_TRANSFER_FIRST)
            return false
        }
        return try {
            val started = machineImport.startExternalStage(reference)
            if (started) {
                externalStageInFlight = true
                transferVisible = true
            } else error = origamiAndroidError(OrigamiAndroidError.COULD_NOT_TRANSFER_THE_MACHINE)
            started
        } catch (failure: Exception) {
            error = failureText(failure, OrigamiAndroidError.COULD_NOT_TRANSFER_THE_MACHINE)
            false
        }
    }

    private fun acceptExternalIntent(intent: Intent) {
        if (intent.action != Intent.ACTION_VIEW && intent.action != Intent.ACTION_SEND &&
            intent.action != Intent.ACTION_SEND_MULTIPLE) return
        when (val result = ExternalMediaIntent.read(intent)) {
            is ExternalMediaIntentResult.Accepted -> stageExternalMedia(result.reference)
            is ExternalMediaIntentResult.TooMany -> error = origamiAndroidError(OrigamiAndroidError.OPEN_ONE_FILE_AT_A_TIME)
            ExternalMediaIntentResult.MissingReadGrant -> error = origamiAndroidError(OrigamiAndroidError.ORIGAMI_DOESNT_HAVE_PERMISSION_TO_READ)
            ExternalMediaIntentResult.Unsupported -> error = origamiTransferLabel(OrigamiTransferLabel.CHOOSE_AN_ORIGAMI_MACHINE_FOLDER_DISK)
        }
    }

    private fun acceptExternalDrop(event: android.view.DragEvent) {
        when (val result = readExternalMediaDrop(event)) {
            is ExternalMediaDropResult.Accepted -> result.lease.use { stageExternalMedia(it.reference) }
            is ExternalMediaDropResult.TooMany -> error = origamiAndroidError(OrigamiAndroidError.OPEN_ONE_FILE_AT_A_TIME)
            ExternalMediaDropResult.MissingReadGrant -> error = origamiAndroidError(OrigamiAndroidError.ORIGAMI_DOESNT_HAVE_PERMISSION_TO_READ)
            ExternalMediaDropResult.Unsupported -> error = origamiTransferLabel(OrigamiTransferLabel.CHOOSE_AN_ORIGAMI_MACHINE_FOLDER_DISK)
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        // Keep the launch intent of this separate console document task.
        if (consoleWindowKey != null) return
        setIntent(intent)
        handleNotification(intent)
        acceptExternalIntent(intent)
    }

    private fun captureGuest(active: ScreenSession) {
        val view = screenView ?: return
        if (capturingScreenshot || !screenReady) return
        capturingScreenshot = true
        val name = active.machine.name()
        lifecycleScope.launch {
            try {
                val result = saveGuestScreenshot(view, name)
                if (snackbars.showSnackbar(origamiAlertText(OrigamiAlertText.SAVED_TO_PICTURES_ORIGAMI),
                        origamiShowInLabel(OrigamiPlatform.ANDROID)) == SnackbarResult.ActionPerformed) {
                    try {
                        startActivity(screenshotShowIntent(result))
                    } catch (_: android.content.ActivityNotFoundException) {
                        error = origamiAndroidError(OrigamiAndroidError.THE_SCREENSHOT_WAS_SAVED_BUT_NO)
                    }
                }
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (failure: Exception) {
                android.util.Log.w("OrigamiScreenshot", "Could not save screenshot", failure)
                error = origamiAndroidError(OrigamiAndroidError.COULD_NOT_SAVE_THE_SCREENSHOT)
            } finally {
                capturingScreenshot = false
            }
        }
    }

    @Composable
    private fun SetupContent() {
        LaunchedEffect(importing) {
            while (importing) {
                val snapshot = withContext(Dispatchers.IO) {
                    machineImport.progress()
                }
                if (machineImport.status.value == MachineImportStatus.Running) {
                    setupProgress = snapshot?.first
                    snapshot?.second?.takeIf { it.isNotBlank() }?.let { setupMessage = it }
                }
                delay(250)
            }
        }
        MediaSetup(offerings, selectedOffering, newName, promUri, diskUri, importing, setupMessage,
            onSelect = ::selectSetupOffering, onName = { newName = it },
            nameProblem = nameProblem, nameValidationPending = nameValidationPending,
            diskProblem = diskProblem, firmwareProblem = firmwareProblem,
            onValidateName = ::validateMachineName,
            retryCreation = if (creationFailed && !importing) ::createMachine else null,
            onProm = { chooseProm.launch(arrayOf("*/*")) }, onDisk = {
                if (externalForSetup) discardExternalSelection()
                chooseDisk.launch(arrayOf("*/*"))
            },
            externalDiskName = externalSelection?.takeIf { externalForSetup }?.displayName,
            diskChoice = when {
                noSystemDisk -> OrigamiDiskChoice.NO_DISK
                useReadyDisk -> OrigamiDiskChoice.READY
                else -> OrigamiDiskChoice.IMAGE
            },
            onDiskChoice = { choice ->
                if (choice != OrigamiDiskChoice.IMAGE && externalForSetup) discardExternalSelection()
                diskProblem = null
                noSystemDisk = choice == OrigamiDiskChoice.NO_DISK
                useReadyDisk = choice == OrigamiDiskChoice.READY
                diskChoiceTouched = true
                pendingMetered = null
            },
            onCreate = ::createMachine, onCancel = ::cancelSetup, progress = setupProgress,
            loading = setupLoading, catalogueError = setupCatalogueError, onRetry = ::loadSetupOfferings,
            ready = readyDisks, useReady = useReadyDisk,
            onDiskMode = { useReadyDisk = it; diskChoiceTouched = true; pendingMetered = null },
            onReadyDisk = { readyDisks.select(it); pendingMetered = null },
            onReadyRetry = { selectedOffering?.let { loadReadyDisks(it, readyDisks.selectedName) } },
            identityDraft = identityDraft, identityPreview = identityPreview, identityCaption = identityCaption,
            onIdentityDraftChange = { identityDraft = it; identityPreview = null; identityGeneration++ },
            onPreviewIdentity = ::previewIdentity,
            onCreateWithIdentity = { draft -> if (draft == identityDraft) createMachine() },
            memoryPerNodeMib = setupMemoryMib,
            onMemoryPerNode = { setupMemoryMib = it; pendingMetered = null },
            onCreateWithOptions = { draft, memory ->
                if (draft == identityDraft && memory == (setupMemoryMib ?: selectedOffering?.memoryDefaultMib)) createMachine()
            })
    }

    private suspend fun sampleCpuLoad(service: SessionService.LocalBinder, key: String): OrigamiOsview =
        suspendCancellableCoroutine { continuation ->
            service.withCore(onFailure = { continuation.resumeWith(Result.failure(it)) }) { core ->
                if (!continuation.isActive) return@withCore
                val report = core.openMachine(key).use { it.osview() }
                continuation.resumeWith(Result.success(report))
            }
        }

    private suspend fun readStartingConsole(key: String): ByteArray {
        val local = session ?: return byteArrayOf()
        return suspendCancellableCoroutine { continuation ->
            local.withCore(onFailure = { failure ->
                if (continuation.isActive) continuation.resumeWith(Result.failure(failure))
            }) { core ->
                if (!continuation.isActive) return@withCore
                val bytes = core.openMachine(key).use { machine ->
                    val end = machine.consoleRead(ULong.MAX_VALUE, 0u).next
                    machine.consoleRead(end - minOf(end, 4096uL), 4096u).bytes
                }
                continuation.resumeWith(Result.success(bytes))
            }
        }
    }

    /** Material has no custom duration: Indefinite [visuals] are dismissed the toast time after they show. */
    private suspend fun showForToastTime(visuals: SnackbarVisuals): SnackbarResult = coroutineScope {
        val timeout = launch {
            snapshotFlow { snackbars.currentSnackbarData?.visuals }.first { it === visuals }
            delay(Tokens.Motion.toastMs.toLong())
            snackbars.currentSnackbarData?.takeIf { it.visuals === visuals }?.dismiss()
        }
        snackbars.showSnackbar(visuals).also { timeout.cancel() }
    }

    private fun offerReadyScreen(key: String) {
        val local = session ?: return
        screenReadyOffered = key
        local.withCore { it.openMachine(key).use { machine -> machine.screenReadyShown() } }
        val toast = origamiToast(OrigamiToastKind.ScreenReady, OrigamiPlatform.ANDROID)
        val visuals = object : SnackbarVisuals {
            override val message = toast.text
            override val actionLabel = toast.action
            override val withDismissAction = false
            override val duration = SnackbarDuration.Indefinite
        }
        screenReadyOffer = lifecycleScope.launch {
            try {
                val result = showForToastTime(visuals)
                if (result == SnackbarResult.ActionPerformed && serialKey == key && navigation.selectedKey == key) {
                    serial?.showSurface(OrigamiSurface.SCREEN)
                    retireSerial()
                    serialReturnKey = null
                    showScreen(key)
                }
            } finally {
                if (screenReadyOffered == key) screenReadyOffered = null
            }
        }
    }

    private fun toggleConsolePanel(key: String) {
        if (consolePanelShown) {
            retireSerial()
        } else {
            consolePanelHeight = prefs().getFloat(PreferenceKeys.consolePanelHeight(key), 240f)
            consolePanelShown = true
            showSerial(key)
        }
    }

    private fun openConsoleWindow(key: String) {
        startActivity(Intent(this, MainActivity::class.java).apply {
            action = "fans.irix.origami.CONSOLE_WINDOW"
            data = Uri.Builder().scheme("origami-console").authority(packageName).appendPath(key).build()
            putExtra(SessionService.EXTRA_MACHINE, key)
            addFlags(Intent.FLAG_ACTIVITY_LAUNCH_ADJACENT or Intent.FLAG_ACTIVITY_NEW_TASK or
                Intent.FLAG_ACTIVITY_NEW_DOCUMENT or Intent.FLAG_ACTIVITY_MULTIPLE_TASK)
        })
    }

    private fun supportsConsoleWindow(): Boolean {
        if (resources.configuration.smallestScreenWidthDp < 600) return false
        val id = resources.getIdentifier("config_supportsMultiWindow", "bool", "android")
        return id != 0 && resources.getBoolean(id)
    }

    private fun commandEnabled(id: String, state: OrigamiMachineState): Boolean =
        commands.firstOrNull { it.id == id }?.let { origamiCommandEnabled(it.enabledWhen, state) } == true

    @Composable
    private fun TrackedSerialConsole(key: String, machine: OrigamiMachine, owner: SerialMachineOwner?) {
        val local = session
        val token = remember(machine, owner) { Any() }
        val attached = remember(machine, owner) { AtomicBoolean(true) }
        var use by remember(machine, owner) { mutableStateOf(ConsoleUse(key, false, false, false, false)) }
        DisposableEffect(local, token) {
            attached.set(true)
            onDispose {
                attached.set(false)
                local?.onConsoleClosed(token)
            }
        }
        LaunchedEffect(local, token, use, windowFocused) {
            if (attached.get()) local?.onConsoleUse(token, key, use.focused && windowFocused, use.selected, use.scrolled, use.waiting)
        }
        SerialConsole(machine, owner = owner, inputOrderKey = key,
            onConsoleUse = { focused, selected, scrolled, waiting ->
                use = ConsoleUse(key, focused, selected, scrolled, waiting)
            },
            onConsoleKeyed = { if (attached.get()) local?.onConsoleKeyed(key) },
        )
    }

    private fun hasPhysicalKeyboard(): Boolean = android.view.InputDevice.getDeviceIds().any { id ->
        android.view.InputDevice.getDevice(id)?.let { device ->
            !device.isVirtual && device.keyboardType == android.view.InputDevice.KEYBOARD_TYPE_ALPHABETIC
        } == true
    }

    private fun hasPhysicalMouse(): Boolean = android.view.InputDevice.getDeviceIds().any { id ->
        android.view.InputDevice.getDevice(id)?.let { device ->
            !device.isVirtual && device.supportsSource(android.view.InputDevice.SOURCE_MOUSE) &&
                !device.supportsSource(android.view.InputDevice.SOURCE_TOUCHPAD)
        } == true
    }

    private fun currentScreenView(active: ScreenSession): OrigamiMachineView =
        selectedMachineView?.takeIf { session === active.owner && it.key == active.key } ?: active.initialView

    @Composable
    private fun LiveGuest(active: ScreenSession, expanded: Boolean) {
        val inactiveInput = remember(active) { GuestInput(active.machine, isCurrent = { false }) }
        var input by remember(active) { mutableStateOf<GuestInput?>(null) }
        var pointerCaptured by remember(active) { mutableStateOf(false) }
        var mousePresent by remember { mutableStateOf(hasPhysicalMouse()) }
        var keyboardPresent by remember { mutableStateOf(hasPhysicalKeyboard()) }
        DisposableEffect(Unit) {
            val manager = getSystemService(android.hardware.input.InputManager::class.java)
            val listener = object : android.hardware.input.InputManager.InputDeviceListener {
                private fun refreshDevices() {
                    mousePresent = hasPhysicalMouse()
                    keyboardPresent = hasPhysicalKeyboard()
                }
                override fun onInputDeviceAdded(deviceId: Int) = refreshDevices()
                override fun onInputDeviceRemoved(deviceId: Int) = refreshDevices()
                override fun onInputDeviceChanged(deviceId: Int) = refreshDevices()
            }
            manager.registerInputDeviceListener(listener, android.os.Handler(android.os.Looper.getMainLooper()))
            onDispose { manager.unregisterInputDeviceListener(listener) }
        }
        var captureHint by remember(active) { mutableStateOf<String?>(null) }
        LaunchedEffect(captureHint) {
            if (captureHint != null) { delay(3000); captureHint = null }
        }
        val configuration = LocalConfiguration.current
        LaunchedEffect(active.key, screenReady, configuration.screenWidthDp, configuration.screenHeightDp) {
            if (shouldShowPortraitHint(screenReady, configuration.screenWidthDp, configuration.screenHeightDp,
                    prefs().getBoolean(PreferenceKeys.PORTRAIT_HINT_SEEN, false))) {
                lifecycle.repeatOnLifecycle(Lifecycle.State.RESUMED) {
                    if (screen === active && screenReady && !prefs().getBoolean(PreferenceKeys.PORTRAIT_HINT_SEEN, false)) {
                        val visuals = object : SnackbarVisuals {
                            override val message = origamiAlertText(OrigamiAlertText.TURN_THE_PHONE_SIDEWAYS_FOR_A)
                            override val actionLabel: String? = null
                            override val withDismissAction = false
                            override val duration = SnackbarDuration.Short
                        }
                        coroutineScope {
                            launch {
                                snapshotFlow { snackbars.currentSnackbarData?.visuals }
                                    .first { it === visuals }
                                prefs().edit().putBoolean(PreferenceKeys.PORTRAIT_HINT_SEEN, true).apply()
                            }
                            snackbars.showSnackbar(visuals)
                        }
                    }
                }
            }
        }
        val local = session
        val cpuLoadSample: (suspend () -> OrigamiOsview)? = remember(active.key, local) {
            if (local == null) null else suspend { sampleCpuLoad(local, active.key) }
        }
        val machineView by remember(active) { screenMachineUiState { currentScreenView(active) } }
        val tab = active.machine.stage(OrigamiPlatform.ANDROID)
        val head = machineView.heads.firstOrNull { it.active }
        val saving = machineView.shown == OrigamiShownState.SAVING
        val pointer = preferences.touchModeFor(touchOverride(active.key))
        val mouseMode = mouseOverride(active.key) ?: preferences.mouseMode
        val statusBar = active.machine.statusBar(mouseMode == AndroidMouseMode.FOLLOW && !pointerCaptured, pointerCaptured, OrigamiPlatform.ANDROID)
        val paused = machineView.shown == OrigamiShownState.PAUSED
        val cd = cdDetails?.takeIf { it.key == active.key && it.name != null && it.change.canInsert }
            ?.takeIf { cdBusyKey == null && cdTransferKey == null && !importing }
        val backMotion = predictivePaneBack(previewLibrary = !expanded || !fullScreen) { backFromGuest(expanded) }
        Column(Modifier.fillMaxSize().then(backMotion)) {
            Box(Modifier.weight(1f).fillMaxWidth()) {
                GuestScreen(
                    notices = {
                        thermalNotices[active.key]?.let { message ->
                            GuestThermalNotice(
                                message,
                                onPause = if (machineView.state == OrigamiMachineState.RUNNING) {
                                    { dispatchSessionAction(active.key, SessionService.ACTION_PAUSE) }
                                } else null,
                            )
                        }
                        GuestStorageNotice(machineView) { key -> sendSessionAction(key, SessionService.ACTION_STOP) }
                        ShowStopFailure(active.key)
                        screenError?.takeUnless { displayEndsWithStop(machineView.state, machineView.shown) }?.let { message ->
                            OrigamiBanner(message, R.drawable.ic_warning, Modifier.padding(horizontal = 8.dp, vertical = 4.dp),
                                tone = BannerTone.CRITICAL)
                        }
                    },
                    input = input ?: inactiveInput,
                    extraKeysEnabled = preferences.extraKeys,
                    hardwareMousePresent = mousePresent,
                    machineStateWord = origamiStateLabel(machineView.shown).word,
                    surfaceAnnouncement = surfaceAnnouncement.takeIf { surfaceAnnouncementKey == active.key },
                    muted = machineView.hostAudioMuted,
                    onMute = local?.let { binder -> { value -> binder.setMuted(active.key, value) } },
                    onSettings = { openSettings(active.key) },
                    onDiagnostics = { showDiagnostics(active.key) },
                    onPause = if (machineView.state == OrigamiMachineState.RUNNING) {
                        { dispatchSessionAction(active.key, SessionService.ACTION_PAUSE) }
                    } else null,
                    onReset = if (commandEnabled("machine.reset", machineView.state)) {
                        { sendSessionAction(active.key, SessionService.ACTION_RESET) }
                    } else null,
                    onForceQuit = if (commandEnabled("machine.force-quit", machineView.state)) {
                        { requestLiveForceQuit(active.key) }
                    } else null,
                    forceQuitLabel = commands.firstOrNull { it.id == "machine.force-quit" }?.title,
                    guestName = machineView.name,
                    guestKey = active.key,
                    compactLayout = !expanded,
                    onKeyboardShortcuts = if (keyboardPresent) ::requestShowKeyboardShortcuts else null,
                    onPictureCommand = if (screenReady) ({ command ->
                        if (screen === active) screenView?.pictureCommand(command)
                    }) else null,
                    pointerMode = pointer,
                    mouseMode = mouseMode,
                    pictureStatus = statusBar?.picture,
                    pointerStatus = statusBar?.pointer,
                    captureHint = captureHint,
                    onPointerModeChange = { setTouchOverride(active.key, it) },
                    guestWidth = head?.width?.toInt() ?: 0,
                    guestHeight = head?.height?.toInt() ?: 0,
                    fullScreen = fullScreen,
                    onFullScreenChange = { fullScreen = it },
                    onBack = { backFromGuest(expanded) },
                    onConsole = {
                        active.machine.showSurface(OrigamiSurface.CONSOLE)
                        showSerial(active.key, returnToScreen = true)
                    },
                    consoleToggleLabel = tab.toggle,
                    consoleToggleEnabled = tab.hasScreen && commandEnabled("view.console", machineView.state),
                    panelShown = consolePanelShown,
                    onPanelToggle = if (commandEnabled("view.console-panel", machineView.state)) ({ toggleConsolePanel(active.key) }) else null,
                    onConsoleWindow = if (supportsConsoleWindow() && commandEnabled("window.console", machineView.state)) ({ openConsoleWindow(active.key) }) else null,
                    onChangeCd = cd?.name?.let { drive -> { chooseCdFor(active.key, drive) } },
                    onEjectCd = cd?.name?.let { drive -> { editCd(active.key) { it.changeMedia(drive, null) } } },
                    onCaptureMouse = if (mousePresent && input != null && !pointerCaptured &&
                        commandEnabled("machine.capture-mouse", machineView.state)) ({
                        screenView?.requestFocus()
                        input?.requestPointerCapture()
                    }) else null,
                    panelHeight = consolePanelHeight,
                    onPanelHeightChange = { consolePanelHeight = it },
                    onPanelHeightCommit = { height ->
                        prefs().edit().putFloat(PreferenceKeys.consolePanelHeight(active.key), height).apply()
                    },
                    panel = { serial?.let { TrackedSerialConsole(active.key, it, serialOwner) } },
                    onPower = { powerKey = active.key },
                    waitingForPicture = machineView.shown == OrigamiShownState.NO_PICTURE && screenError == null,
                    saving = saving,
                    onResume = if (paused) ({ dispatchSessionAction(active.key, SessionService.ACTION_RESUME) }) else null,
                    onScreenshot = if (screenReady && !capturingScreenshot) ({ captureGuest(active) }) else null,
                    cpuLoadSample = cpuLoadSample,
                    onKeyboard = {
                        screenView?.let { view ->
                            view.requestFocus()
                            getSystemService(android.view.inputmethod.InputMethodManager::class.java)
                                .showSoftInput(view, android.view.inputmethod.InputMethodManager.SHOW_IMPLICIT)
                        }
                    },
                ) { modifier ->
                    AndroidView(
                        modifier = modifier.testTag("machine-screen").semantics {
                            stateDescription = origamiGuestLabel(if (screenReady) OrigamiGuestLabel.SCREEN_READY else OrigamiGuestLabel.CONNECTING_TO_THE_SCREEN)
                        },
                        factory = { context ->
                            check(active.lease.attach())
                            lateinit var viewInput: GuestInput
                            viewInput = GuestInput(active.machine, onError = { failure ->
                                if (screen === active && ScreenInputHandoff.accepts(active.key, viewInput)) error = failureText(failure, OrigamiAndroidError.COULD_NOT_SEND_INPUT_TO_THE_MACHINE)
                            }, isCurrent = { ScreenInputHandoff.accepts(active.key, viewInput) },
                                onCaptureChange = { pointerCaptured = it },
                                onPointerCaptureHint = { captureHint = it },
                            )
                            ScreenInputHandoff.attach(active.key, viewInput)
                            lateinit var currentView: FrameSurface
                            FrameSurface(context, active.handle,
                                onPresented = {
                                    if (screen === active && screenView === currentView) {
                                        screenReady = true
                                        screenError = null
                                    }
                                },
                                onSurfaceLost = {
                                    if (screen === active && screenView === currentView) screenReady = false
                                },
                                onPictureUnsupported = {
                                    if (screen === active && screenView === currentView) {
                                        lifecycleScope.launch { snackbars.showSnackbar(origamiAndroidError(OrigamiAndroidError.THIS_PICTURE_SIZE_IS_NOT_SUPPORTED)) }
                                    }
                                },
                                onError = { status ->
                                    if (screen === active && screenView === currentView) {
                                        screenReady = false
                                        // The status is a native code for the log, never for the user.
                                        android.util.Log.w("OrigamiScreen", "display for ${active.key} stopped with status $status")
                                        val view = currentScreenView(active)
                                        displayStopNotice(view.state, view.shown)?.let { screenError = origamiAndroidError(it) }
                                    }
                                },
                            ) { attached ->
                                if (!attached && screen === active && screenView === currentView) {
                                    screenReady = false
                                    screenError = origamiAndroidError(OrigamiAndroidError.COULD_NOT_OPEN_THE_MACHINE_SCREEN)
                                }
                            }.also { view ->
                                currentView = view
                                screenReady = false
                                screenError = null
                                screenView = view
                                view.guestInput = viewInput
                                input = viewInput
                                viewInput.attach(view)
                            }
                        },
                        update = { view -> view.guestInput?.setSuspended(saving) },
                        onRelease = { view ->
                            view.close()
                            if (screenView === view) screenView = null
                            val viewInput = view.guestInput
                            view.guestInput = null
                            if (input === viewInput) input = null
                            viewInput?.detach {
                                ScreenInputHandoff.drained(active.key, viewInput)
                                active.lease.detach()
                            }
                        },
                    )
                }
            }
        }
    }

    @OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)
    @Composable
    private fun DetailContent(expanded: Boolean) {
        val active = screen
        val console = serial
        val page = settingsPage
        when {
            active != null -> key(active) { LiveGuest(active, expanded) }
            console != null -> {
                val backMotion = predictivePaneBack(previewLibrary = consoleWindowKey == null && (!expanded || !fullScreen)) { backFromGuest(expanded) }
                Column(Modifier.fillMaxSize().then(backMotion)) {
                    GuestScreenAnnouncements(origamiStateLabel(console.view().shown).word,
                        surfaceAnnouncement.takeIf { surfaceAnnouncementKey == serialKey })
                    OrigamiTopBar(
                        title = origamiUiString(OrigamiUiString.CONSOLE),
                        subtitle = machines.firstOrNull { it.key == serialKey }?.name,
                        navigation = TopBarNavigation.BACK,
                        onNavigate = { backFromGuest(expanded) },
                        actions = {
                            serialKey?.takeIf { key ->
                                consoleWindowKey == null && console.stage(OrigamiPlatform.ANDROID).hasScreen &&
                                    machines.firstOrNull { it.key == key }?.let { commandEnabled("view.console", it.state) } == true
                            }?.let { key ->
                                TextButton(onClick = {
                                    console.showSurface(OrigamiSurface.SCREEN)
                                    retireSerial()
                                    serialReturnKey = null
                                    showScreen(key)
                                }, modifier = Modifier.padding(end = 8.dp).testTag("show-screen")) {
                                    ButtonIcon(R.drawable.ic_monitor)
                                    Text(console.stage(OrigamiPlatform.ANDROID).toggle)
                                }
                            }
                        },
                    )
                    serialKey?.let { ShowStopFailure(it) }
                    serialKey?.let { TrackedSerialConsole(it, console, serialOwner) }
                }
            }
            settingsKey != null -> {
                BackHandler { closeGuestSubpage() }
                if (page == null) {
                    Box(Modifier.fillMaxSize(), contentAlignment = androidx.compose.ui.Alignment.Center) {
                        androidx.compose.material3.CircularProgressIndicator()
                    }
                } else {
                    val state = machines.firstOrNull { it.key == page.key }?.state
                    Column {
                        ShowStopFailure(page.key)
                        AndroidMachineSettings(
                            name = page.name, model = page.model, settings = page.settings,
                            locked = state != OrigamiMachineState.NOT_RUNNING && state != OrigamiMachineState.EXITED,
                            busy = importing || settingsBusy || cdBusyKey == page.key || cdTransferKey == page.key || diskRepairKey == page.key || diskAddKey == page.key, expanded = expanded,
                            networkModes = origamiHostNetworkModes(),
                            bootConsole = page.bootConsole,
                            onChange = { change -> editSettings(page.key) { it.applyChange(change) } },
                            onNetwork = { mode -> editSettings(page.key) { it.setNetwork(mode, "", null, null) } },
                            onPowerOff = { powerKey = page.key }, onBack = ::closeGuestSubpage,
                            onAddDisk = page.settings.diskTarget?.let { target -> {
                                diskAddPickerKey = page.key
                                diskAddPickerTarget = target
                                chooseAdditionalDisk.launch(arrayOf("*/*"))
                            } },
                            onInsertCd = { chooseCdFor(page.key) },
                            onChangeCd = if (cdDetails?.key == page.key && cdDetails?.change?.canInsert == true)
                                ({ drive -> chooseCdFor(page.key, drive) }) else null,
                            onEjectCd = if (cdDetails?.key == page.key && cdDetails?.change?.canEject == true)
                                ({ drive -> editCd(page.key) { it.changeMedia(drive, null) } }) else null,
                            onDetachCd = { name -> editCd(page.key) { it.changeMedia(name, null) } },
                            touchMode = touchOverride(page.key), onTouchMode = { setTouchOverride(page.key, it) },
                            mouseMode = mouseOverride(page.key), onMouseMode = { setMouseOverride(page.key, it) },
                            onShareFolder = { name -> addSharedFolder(page.key, name) },
                            localNetworkAvailable = localNetworkGranted,
                            onAllowLocalNetwork = ::allowLocalNetwork,
                            memoryChoices = page.memoryOptions,
                            driveRows = page.driveRows,
                            engine = page.engine, engines = page.engines, enginesProblem = page.enginesProblem,
                            onEngine = { engine -> editSettings(page.key) { it.setEngine(engine) } },
                            onFoldAndMove = { to -> copyAndMove(page.key, to) },
                            onStartWithStandIns = { engine ->
                                closeDetail()
                                requestStartOn(page.key, engine)
                            },
                            modules = page.modules, modulesProblem = page.modulesProblem, onModules = { changeModules(page.key, it) },
                        )
                    }
                }
            }
            preferencesOpen -> {
                BackHandler { closeDetail() }
                val checkingDisks = importing && machineImport.isDiskCheck()
                LaunchedEffect(checkingDisks) {
                    while (checkingDisks) {
                        val progress = withContext(Dispatchers.IO) { machineImport.progress() }
                        checkFraction = progress?.first
                        checkProgress = progress?.second
                        delay(250)
                    }
                }
                AndroidPreferences(preferences, expanded, ::savePreferences, ::closeDetail,
                    extraKeysSupported = true,
                    notificationsEnabled = getSystemService(NotificationManager::class.java).areNotificationsEnabled(),
                    onNotifications = ::openNotificationSettings, storageUsage = storageUsage,
                    cachedDisks = downloadedDisks, onRemoveDownload = ::removeDownload,
                    initialPane = if (preferencesStorage) 2 else null,
                    checkInProgress = checkingDisks, checkProgress = checkProgress,
                    checkFraction = checkFraction, checkError = checkError,
                    onCheckNow = if (importing) null else ({
                        checkError = null
                        checkProgress = null
                        checkFraction = null
                        machineImport.startDiskCheck(preferences.thoroughCheck)
                    }),
                    onCancelCheck = { machineImport.cancel() },
                    releaseMouse = remember { origamiShortcutGroups(OrigamiPlatform.ANDROID).firstOrNull()?.items?.firstOrNull() })
            }
            aboutOpen -> AndroidAbout(false, ::closeDetail, ::loadAboutInventory,
                onVersions = if (session == null) null else ::loadAboutVersions)
            visibleDiagnosticsPage() != null -> ShowDiagnostics(expanded = false)
        }
    }

    @Composable
    private fun ShowDiagnostics(expanded: Boolean) {
        val page = visibleDiagnosticsPage() ?: return
        AndroidDiagnostics(machines.firstOrNull { it.key == page.key }, diagnostics, expanded, ::closeGuestSubpage, diagnosticsFailure)
    }

    private fun loadAboutVersions(complete: (List<OrigamiComponent>, String) -> Unit) {
        session?.withCore { core ->
            val components = core.versions()
            val report = core.versionText()
            runOnUiThread { if (!isDestroyed && aboutOpen) complete(components, report) }
        }
    }

    private fun loadAboutInventory(complete: (String) -> Unit) {
        session?.withCore { core ->
            val report = core.hinv()
            runOnUiThread { if (!isDestroyed && aboutOpen) complete(report) }
        }
    }

    @Composable
    private fun ShowStopFailure(key: String) {
        stopFailures[key]?.let { failure ->
            val name = machines.firstOrNull { it.key == key }?.name ?: key
            Box(Modifier.padding(horizontal = 16.dp, vertical = 8.dp)) {
                StopFailureNotice(name, failure) { forceConfirmation = key to failure }
            }
        }
    }

    @Composable
    private fun Confirmations() {
        // A failure is transient: it shows as a snackbar and clears when that goes.
        error?.let { failure ->
            LaunchedEffect(failure) {
                showForToastTime(object : SnackbarVisuals {
                    override val message = failure
                    override val actionLabel: String? = null
                    override val withDismissAction = true
                    override val duration = SnackbarDuration.Indefinite
                })
                if (error == failure) error = null
            }
        }
        if (discardSetup) {
            AlertDialog(onDismissRequest = { discardSetup = false },
                title = { Text(origamiAlertText(OrigamiAlertText.DISCARD_THIS_MACHINE)) },
                dismissButton = {
                    TextButton(onClick = { discardSetup = false }) { Text(origamiUiString(OrigamiUiString.CANCEL)) }
                },
                confirmButton = {
                    TextButton(onClick = ::clearSetupDraft) { Text(origamiUiString(OrigamiUiString.DELETE)) }
                })
        }
        pendingMetered?.let { (offeringKey, disk, prom) ->
            AlertDialog(onDismissRequest = { pendingMetered = null },
                title = { Text(origamiAlertText(OrigamiAlertText.DOWNLOAD_REQUIRED_FILES_OVER_MOBILE_DATA)) },
                dismissButton = { TextButton(onClick = { pendingMetered = null }) { Text(origamiUiString(OrigamiUiString.CANCEL)) } },
                confirmButton = { TextButton(onClick = {
                    pendingMetered = null
                    selectedOffering?.takeIf { it.engine + ":" + it.id == offeringKey }?.let { startReadyMachine(it, disk, prom) }
                }) { Text(origamiUiString(OrigamiUiString.DOWNLOAD)) } })
        }
        powerKey?.let { key ->
            val name = machines.firstOrNull { it.key == key }?.name.orEmpty()
            CoreAlertDialog(OrigamiAlertKind.PowerOff(name), onDismiss = { powerKey = null }, onConfirm = {
                powerKey = null
                dispatchSessionAction(key, SessionService.ACTION_STOP)
            })
        }
        resetKey?.let { key ->
            val name = machines.firstOrNull { it.key == key }?.name.orEmpty()
            CoreAlertDialog(OrigamiAlertKind.Reset(name), onDismiss = { resetKey = null }, onConfirm = {
                resetKey = null
                dispatchSessionAction(key, SessionService.ACTION_RESET)
            })
        }
        forceConfirmation?.let { (key, failure) ->
            val name = machines.firstOrNull { it.key == key }?.name ?: key
            ForceQuitDialog(
                name = name,
                onDismiss = { forceConfirmation = null },
                onConfirm = {
                    forceConfirmation = null
                    session?.forceQuit(key, failure)
                },
            )
        }
        liveForceConfirmation?.let { (key, confirmation) ->
            val name = machines.firstOrNull { it.key == key }?.name ?: key
            ForceQuitDialog(name, onDismiss = { liveForceConfirmation = null }, onConfirm = {
                liveForceConfirmation = null
                session?.forceQuit(key, confirmation)
            })
        }
        powerNote?.let { key ->
            AlertDialog(onDismissRequest = { powerNote = null },
                title = { Text(origamiAlertText(OrigamiAlertText.MACHINES_USE_A_LOT_OF_POWER)) }, text = { Text(origamiAlertText(OrigamiAlertText.IRIX_KEEPS_THE_EMULATED_PROCESSORS_BUSY)) },
                confirmButton = {
                    TextButton(onClick = {
                        powerNote = null
                        prefs().edit().putBoolean(PreferenceKeys.POWER_NOTE_SEEN, true).apply()
                        offerNotificationPermission(key)
                    }) { Text(origamiUiString(OrigamiUiString.OK)) }
                })
        }
        externalSelection?.takeIf { externalDestinationOpen }?.let { selection ->
            val selected = machines.firstOrNull { it.key == navigation.selectedKey && it.state == OrigamiMachineState.RUNNING }
            val cd = cdDetails?.takeIf { it.key == selected?.key && it.change.canInsert &&
                cdBusyKey == null && cdTransferKey == null && diskRepairKey == null && diskAddKey == null }
            AlertDialog(onDismissRequest = ::discardExternalSelection,
                title = { Text(origamiTransferLabel(OrigamiTransferLabel.FILE_COPIED)) },
                text = { Text(origamiMachineReady(selection.displayName)) },
                dismissButton = { TextButton(onClick = ::discardExternalSelection) { Text(origamiUiString(OrigamiUiString.CANCEL)) } },
                confirmButton = { Column {
                    TextButton(onClick = {
                        externalDestinationOpen = false
                        openSetup()
                        externalForSetup = true
                        useReadyDisk = false
                        noSystemDisk = false
                        diskChoiceTouched = true
                        diskUri = null
                    }) { Text(origamiUiString(OrigamiUiString.NEW_MACHINE_FROM_THIS_DISK)) }
                    if (selected != null && cd != null) TextButton(onClick = {
                        val started = try {
                            val drive = cd.change.drive
                            if (drive != null) machineImport.startExternalCdReplace(selected.key, drive, selection.id)
                            else machineImport.startExternalCdImport(selected.key, selection.id)
                        } catch (failure: Exception) {
                            error = failureText(failure, OrigamiAndroidError.COULD_NOT_TRANSFER_THE_MACHINE)
                            false
                        }
                        if (started) {
                            cdTransferKey = selected.key
                            transferVisible = true
                            externalSelection = null
                            externalDestinationOpen = false
                        } else if (error == null) error = origamiAndroidError(OrigamiAndroidError.THE_COPIED_FILE_IS_NO_LONGER)
                    }) { Text(origamiTransferLabel(OrigamiTransferLabel.INSERT_AS_CD)) }
                } })
        }
        if (localNetworkExplanation && localNetworkStart != null) {
            AlertDialog(onDismissRequest = {
                localNetworkExplanation = false
                localNetworkStart = null
            }, title = { Text(origamiAlertText(OrigamiAlertText.LET_MACHINES_REACH_YOUR_LOCAL_NETWORK)) },
                text = { Text(origamiAlertText(OrigamiAlertText.IRIX_CAN_USE_THE_INTERNET_WITHOUT)) },
                dismissButton = {
                    TextButton(onClick = {
                        val key = localNetworkStart
                        localNetworkExplanation = false
                        localNetworkStart = null
                        prefs().edit().putBoolean(PreferenceKeys.LOCAL_NETWORK_ASKED, true).apply()
                        if (key != null && navigation.selectedKey == key && canStartMachine(key)) startMachine(key)
                    }) { Text(origamiAlertText(OrigamiAlertText.NOT_NOW)) }
                }, confirmButton = {
                    TextButton(onClick = {
                        localNetworkExplanation = false
                        prefs().edit().putBoolean(PreferenceKeys.LOCAL_NETWORK_ASKED, true).apply()
                        localNetworkPermission.launch(Manifest.permission.ACCESS_LOCAL_NETWORK)
                    }) { Text(origamiUiString(OrigamiUiString.CONTINUE)) }
                })
        }
        askNotifications?.let { key ->
            AlertDialog(onDismissRequest = { askNotifications = null },
                title = { Text(origamiAlertText(OrigamiAlertText.SHOW_RUNNING_MACHINES_IN_NOTIFICATIONS)) },
                text = { Text(origamiAlertText(OrigamiAlertText.ANDROID_SHOWS_A_NOTIFICATION_WHILE_A)) },
                dismissButton = {
                    TextButton(onClick = {
                        askNotifications = null
                        prefs().edit().putBoolean(PreferenceKeys.NOTIFICATION_EXPLAINED, true).apply()
                        notificationNotice = true
                        offerLocalNetworkPermission(key)
                    }) { Text(origamiAlertText(OrigamiAlertText.NOT_NOW)) }
                },
                confirmButton = {
                    TextButton(onClick = {
                        askNotifications = null
                        prefs().edit().putBoolean(PreferenceKeys.NOTIFICATION_EXPLAINED, true).apply()
                        pendingStart = key
                        permission.launch(Manifest.permission.POST_NOTIFICATIONS)
                    }) { Text(origamiUiString(OrigamiUiString.CONTINUE)) }
                })
        }
    }

    private fun planRemoveMachine(key: String) {
        val local = session ?: return
        if (removeBusy || importing) return
        removeBusy = true
        local.withCore(onFailure = { failure -> runOnUiThread {
            removeBusy = false
            if (!isDestroyed) error = failureText(failure, OrigamiAndroidError.COULD_NOT_LOAD_THE_MACHINE_LIBRARY)
        } }) { core ->
            val plan = core.removePlan(key)
            runOnUiThread {
                removeBusy = false
                if (!isDestroyed) removeConfirmation = key to plan
            }
        }
    }

    private fun removeMachine(key: String) {
        val local = session ?: return
        if (removeBusy) return
        removeBusy = true
        local.withCore(onFailure = { failure -> runOnUiThread {
            removeBusy = false
            if (!isDestroyed) error = failureText(failure, OrigamiAndroidError.COULD_NOT_LOAD_THE_MACHINE_LIBRARY)
        } }) { core ->
            val removed = core.removeMachine(key)
            runOnUiThread {
                removeBusy = false
                if (!isDestroyed) {
                    if (navigation.selectedKey == key) {
                        closeDetail()
                        navigation.showLibrary()
                    }
                    refresh()
                    lifecycleScope.launch {
                        snackbars.showSnackbar(origamiToast(OrigamiToastKind.Removed(removed.name), OrigamiPlatform.ANDROID).text)
                    }
                }
            }
        }
    }

    private fun upgradeMachine(key: String) {
        val local = session ?: return
        if (upgradeKey != null) return
        upgradeKey = key
        local.withCore(onFailure = { failure -> runOnUiThread {
            upgradeKey = null
            if (!isDestroyed) error = failureText(failure, OrigamiAndroidError.COULD_NOT_LOAD_THE_MACHINE_LIBRARY)
        } }) { core ->
            core.upgradeMachine(key)
            runOnUiThread { upgradeKey = null; if (!isDestroyed) refresh() }
        }
    }

    private fun importMachine() {
        if (!importing) { archiveName = ""; archiveNameDialog = true }
    }

    private fun exportMachine(key: String) {
        val name = machines.firstOrNull { it.key == key }?.name ?: return
        if (!importing) {
            archiveExportKey = key
            archiveExportName = name
            archiveImportPending = false
            chooseArchiveFolder.launch(null)
        }
    }

    @Composable
    private fun RemoveMachineConfirmation() {
        removeConfirmation?.let { (key, plan) ->
            RemoveMachineDialog(plan, onDismiss = { removeConfirmation = null }, onConfirm = {
                removeConfirmation = null
                removeMachine(key)
            })
        }
    }

    @Composable
    private fun ArchiveDialogs() {
        if (archiveNameDialog) AlertDialog(
            onDismissRequest = { archiveNameDialog = false },
            title = { Text(origamiLibraryLabel(OrigamiLibraryLabel.IMPORT_A_MACHINE)) },
            text = { OutlinedTextField(archiveName, { archiveName = it }, label = { Text(origamiUiString(OrigamiUiString.NAME)) }, singleLine = true) },
            confirmButton = { TextButton(enabled = archiveName.isNotBlank(), onClick = {
                archiveNameDialog = false
                archiveImportPending = true
                archiveExportKey = null
                archiveExportName = null
                chooseArchiveFolder.launch(null)
            }) { Text(origamiLibraryLabel(OrigamiLibraryLabel.IMPORT_A_MACHINE)) } },
            dismissButton = { TextButton(onClick = { archiveNameDialog = false }) { Text(origamiUiString(OrigamiUiString.CANCEL)) } },
        )
        diskChoiceRequest?.let { runId ->
            ChdDiskChoiceDialog(runId, onChoose = { id, apart -> machineImport.chooseDiskOverlay(id, apart) },
                onCancel = { machineImport.cancel(runId) })
        }
        if (transferVisible && importing && diskChoiceRequest == null) {
            var progress by remember { mutableStateOf<Pair<Float?, String>?>(null) }
            var canCancel by remember { mutableStateOf(machineImport.canCancel()) }
            LaunchedEffect(Unit) {
                while (true) {
                    progress = withContext(Dispatchers.IO) { machineImport.progress() }
                    canCancel = machineImport.canCancel()
                    delay(250)
                }
            }
            AlertDialog(
                onDismissRequest = { transferVisible = false },
                title = { Text(origamiTransferLabel(machineImport.titleString())) },
                text = { Column(verticalArrangement = androidx.compose.foundation.layout.Arrangement.spacedBy(12.dp)) {
                    val fraction = progress?.first
                    if (fraction == null) LinearProgressIndicator(Modifier.fillMaxWidth())
                    else LinearProgressIndicator(progress = { fraction }, modifier = Modifier.fillMaxWidth())
                    progress?.second?.takeIf { it.isNotBlank() }?.let {
                        Text(it, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                } },
                confirmButton = { if (canCancel) TextButton(onClick = { machineImport.cancel() }) { Text(origamiUiString(OrigamiUiString.CANCEL)) } },
            )
        }
    }

    @Composable
    private fun GuestStartingOverlay(key: String, cancelStart: (() -> Unit)?) {
        val active = screen?.takeIf { it.key == key }
        val shown by remember(active) {
            derivedStateOf(structuralEqualityPolicy()) { active?.let { currentScreenView(it).shown } }
        }
        val row = machines.firstOrNull { it.key == key }
        val finished = navigation.selectedKey != key || setup || error != null ||
            (startingFailed && (row?.state == OrigamiMachineState.EXITED || row?.problem != null ||
                (row?.state == OrigamiMachineState.NOT_RUNNING && selectedMachineView?.key == key))) ||
            serialKey == key || (active != null && (screenError != null || screenReady)) ||
            shown == OrigamiShownState.NO_PICTURE || shown == OrigamiShownState.PAUSED || shown == OrigamiShownState.SAVING
        StartingOverlay(key, startingProduct, finished,
            onFinished = { if (startingOverlayKey == key) startingOverlayKey = null },
            onCancel = cancelStart?.let { cancel -> {
                startingCancelPending = true
                cancel()
                refresh()
            } }, readConsole = ::readStartingConsole)
    }

    @Composable
    private fun PredictiveLibraryBackdrop() {
        if (LocalPredictiveLibraryPreview.current?.visible != true) return
        Box(Modifier.fillMaxSize().clearAndSetSemantics {}.focusProperties { canFocus = false }
            .pointerInput(Unit) {
                awaitEachGesture {
                    do {
                        val event = awaitPointerEvent()
                        event.changes.forEach { it.consume() }
                    } while (event.changes.any { it.pressed })
                }
            }) {
            Column(Modifier.fillMaxSize()) {
                MachineLibrary(machines, expanded = false, loading = libraryLoading,
                    libraryError = libraryError, libraryFailureMessage = libraryFailureMessage,
                    storageWarningFreeBytes = lowStorageFree, onSelect = {},
                    onNotifications = if (notificationNotice && notificationHasRun) ({}) else null)
            }
        }
    }

    @Composable
    private fun AppContent() {
        var keyboardPresent by remember { mutableStateOf(hasPhysicalKeyboard()) }
        DisposableEffect(Unit) {
            val manager = getSystemService(android.hardware.input.InputManager::class.java)
            val listener = object : android.hardware.input.InputManager.InputDeviceListener {
                override fun onInputDeviceAdded(deviceId: Int) { keyboardPresent = hasPhysicalKeyboard() }
                override fun onInputDeviceRemoved(deviceId: Int) { keyboardPresent = hasPhysicalKeyboard() }
                override fun onInputDeviceChanged(deviceId: Int) { keyboardPresent = hasPhysicalKeyboard() }
            }
            manager.registerInputDeviceListener(listener, android.os.Handler(android.os.Looper.getMainLooper()))
            onDispose { manager.unregisterInputDeviceListener(listener) }
        }
        val guestOpen = screen != null
        DisposableEffect(fullScreen, guestOpen) {
            val controller = WindowCompat.getInsetsController(window, window.decorView)
            if (!guestOpen) {
                controller.systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
                if (fullScreen) controller.hide(WindowInsetsCompat.Type.systemBars())
                else controller.show(WindowInsetsCompat.Type.systemBars())
            }
            onDispose { if (!guestOpen) controller.show(WindowInsetsCompat.Type.systemBars()) }
        }
        Surface(Modifier.fillMaxSize()) {
            // Top bars take the status bar inset themselves, so their colour runs under it.
            val padding = if (fullScreen || guestOpen) Modifier
                else Modifier.windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal + WindowInsetsSides.Bottom))
            BoxWithConstraints(Modifier.fillMaxSize().then(padding)) {
                val expanded = maxWidth >= 600.dp
                SideEffect {
                    libraryExpanded = expanded
                    if (navigation.selectedKey == null) librarySidebarHidden = false
                }
                if (consoleWindowKey != null) {
                    if (serial != null) DetailContent(expanded) else {
                        BackHandler { finish() }
                        Box(Modifier.fillMaxSize(), contentAlignment = androidx.compose.ui.Alignment.Center) {
                            val failure = libraryError?.message ?: libraryFailureMessage
                            if (failure == null) androidx.compose.material3.CircularProgressIndicator()
                            else Column(Modifier.padding(24.dp), horizontalAlignment = androidx.compose.ui.Alignment.CenterHorizontally) {
                                Text(failure, style = MaterialTheme.typography.bodyLarge)
                                TextButton(onClick = ::retryLibrary) { Text(origamiUiString(OrigamiUiString.CHECK_AGAIN)) }
                            }
                        }
                    }
                    SnackbarHost(snackbars, Modifier.align(androidx.compose.ui.Alignment.BottomCenter))
                    Confirmations()
                    return@BoxWithConstraints
                }
                val selected = machines.find { it.key == navigation.selectedKey }
                val local = session
                LaunchedEffect(selected?.key, local) {
                    if (selected?.key != selectedMachineView?.key && selected != null) refresh()
                }
                DisposableEffect(selected?.key, selected?.state, local) {
                    if (local != null && selected != null &&
                        (selected.state == OrigamiMachineState.NOT_RUNNING || selected.state == OrigamiMachineState.EXITED)) {
                        val request = interruption.select(selected.key)
                        local.withCore(onFailure = {}) { core ->
                            val record = core.openMachine(selected.key).use { it.interruption() }
                            val evidence = record?.let { observed -> runCatching {
                                val manager = getSystemService(ActivityManager::class.java)
                                val state = if (selected.state == OrigamiMachineState.EXITED)
                                    AndroidExitMachineState.EXITED else AndroidExitMachineState.NOT_RUNNING
                                matchAndroidProcessExits(
                                    AndroidExitEvidenceStore(applicationContext).liveReceipts(),
                                    historicalAndroidProcessExits(manager, packageName),
                                    listOf(AndroidCoreInterruption(selected.key, state, observed.detail, observed.count)),
                                ).firstOrNull()
                            }.getOrNull() }
                            runOnUiThread { if (!isDestroyed) interruption.complete(request, record?.detail, evidence) }
                        }
                        loadNetwork(selected.key)
                    } else {
                        interruption.start()
                        networkSettings.clear()
                    }
                    if (local != null && selected != null) loadCd(selected.key) else cdDetails = null
                    onDispose {
                        interruption.start()
                        networkSettings.clear()
                        cdGeneration++
                        cdDetails = null
                    }
                }
                val openDiagnostics = visibleDiagnosticsPage()
                LaunchedEffect(openDiagnostics) {
                    if (openDiagnostics != null) refreshDiagnostics(openDiagnostics)
                }
                val detail = screen != null || serial != null || settingsKey != null ||
                    (!expanded && openDiagnostics != null) || preferencesOpen || (aboutOpen && !expanded)
                val startingKey = startingOverlayKey?.takeIf { it == navigation.selectedKey && !setup }
                val cancelStart = startingKey?.takeIf { it == openOnStart && it in pendingStartKeys }
                    ?.let { local?.startCancellation(it) }
                if (setup && !expanded) {
                    val clean = importing || !hasSetupDraft()
                    val backMotion = predictivePaneBack(previewLibrary = clean && navigation.selectedKey == null) { dismissSetup() }
                    Box(Modifier.fillMaxSize()) {
                        PredictiveLibraryBackdrop()
                        Box(Modifier.fillMaxSize().then(backMotion)) { SetupContent() }
                    }
                } else if (!expanded && (detail || startingKey != null)) {
                    val backMotion = if (startingKey != null && !detail) predictivePaneBack(previewLibrary = true) {
                        openOnStart = null
                        startingOverlayKey = null
                        navigation.showLibrary()
                    } else Modifier
                    Box(Modifier.fillMaxSize()) {
                        PredictiveLibraryBackdrop()
                        Box(Modifier.fillMaxSize().then(backMotion)) {
                            if (detail) DetailContent(expanded)
                            if (startingKey != null) GuestStartingOverlay(startingKey, cancelStart)
                        }
                    }
                } else {
                    Column(Modifier.fillMaxSize()) {
                        val detailContent: (@Composable () -> Unit)? = when {
                            expanded && (detail || startingKey != null) -> ({
                                Box(Modifier.fillMaxSize()) {
                                    if (detail) DetailContent(true)
                                    if (startingKey != null) GuestStartingOverlay(startingKey, cancelStart)
                                }
                            })
                            else -> null
                        }
                        MachineLibrary(
                            machines, expanded = expanded, loading = libraryLoading, displayKeys = displayKeys,
                            libraryError = libraryError, libraryFailureMessage = libraryFailureMessage,
                            onLibraryRetry = ::retryLibrary,
                            interruption = interruption.forMachine(selected?.key, selected?.state),
                            network = networkSettings.forMachine(selected?.key), onNetwork = ::saveNetwork,
                            networkModes = origamiHostNetworkModes(),
                            onNetworkRetry = ::loadNetwork, navigation = navigation, onNew = ::openSetup,
                            onStart = ::requestStartFromLibrary, onScreen = { requestSurface(it, OrigamiSurface.SCREEN) },
                            onSerial = { requestSurface(it, OrigamiSurface.CONSOLE) },
                            onDiagnostics = ::showDiagnostics, onGlobalDiagnostics = { showDiagnostics(navigation.selectedKey) }, startBlockedKey = cdBusyKey ?: cdTransferKey ?: diskRepairKey ?: diskAddKey ?: firmwareRepairKey ?: firmwarePickerKey,
                            pendingStartKeys = pendingStartKeys + sessionOwnedKeys,
                            removableMedia = { cdControls(it.key) },
                            onPreferences = ::openPreferences, onAbout = { openOnStart = null; closeDetail(); aboutOpen = true },
                            onKeyboardShortcuts = if (keyboardPresent) ::requestShowKeyboardShortcuts else null,
                            onSettings = ::openSettings, detailContent = detailContent, onSelect = ::selectMachine,
                            hideList = fullScreen || (librarySidebarHidden && selected != null), onAction = ::sendSessionAction,
                            onImportMachine = ::importMachine, onExportMachine = ::exportMachine,
                            onDeleteMachine = if (!removeBusy && !importing) ::planRemoveMachine else null,
                            deleteEnabledKeys = machines.filter { commandEnabled("machine.remove", it.state) }.map { it.key }.toSet(),
                            onFailureFix = { key, action ->
                                when (action) {
                                    OrigamiActionKind.CHOOSE_DISK -> chooseMissingDisk(key)
                                    OrigamiActionKind.CHOOSE_FIRMWARE -> {
                                        if (!importing && firmwareRepairKey == null && firmwarePickerKey == null) {
                                            firmwarePickerKey = key
                                            chooseFirmwareBoot.launch(arrayOf("*/*"))
                                        }
                                    }
                                    else -> openSettings(key)
                                }
                            },
                            supportedFailureFixes = if (!importing && diskRepairKey == null && repairLookupKey == null &&
                                firmwareRepairKey == null && firmwarePickerKey == null)
                                setOf(OrigamiActionKind.OPEN_SETTINGS, OrigamiActionKind.CHOOSE_DISK, OrigamiActionKind.CHOOSE_FIRMWARE)
                                else setOf(OrigamiActionKind.OPEN_SETTINGS),
                            onUpgradeMachine = if (upgradeKey == null) ::upgradeMachine else null,
                            onReconnectMachine = ::requestStartFromLibrary,
                            startProblems = startProblems,
                            startCommand = commands.firstOrNull { it.id == "machine.start" },
                            storageWarningFreeBytes = lowStorageFree,
                            onManageStorage = ::openStoragePreferences,
                            onNotifications = if (notificationNotice && notificationHasRun && !fullScreen) ::openNotificationSettings else null,
                            machineView = if (selected?.state == OrigamiMachineState.NOT_RUNNING ||
                                selected?.state == OrigamiMachineState.EXITED) selectedMachineView else null,
                            stopFailure = selected?.key?.let(stopFailures::get),
                            onForceQuit = { key, failure -> forceConfirmation = key to failure },
                        )
                    }
                    if (expanded && openDiagnostics != null) {
                        ShowDiagnostics(expanded = true)
                    }
                    if (setup && expanded) {
                        MediaSetupDialog(onDismiss = ::dismissSetup) { SetupContent() }
                    }
                    if (aboutOpen && expanded) {
                        AndroidAbout(true, ::closeDetail, ::loadAboutInventory,
                            onVersions = if (session == null) null else ::loadAboutVersions)
                    }
                }
                SnackbarHost(snackbars, Modifier.align(androidx.compose.ui.Alignment.BottomCenter)
                    .then(if (screen != null) Modifier.windowInsetsPadding(WindowInsets.safeDrawing) else Modifier)
                    .padding(bottom = if (screen != null) 64.dp else 0.dp))
                Confirmations()
                RemoveMachineConfirmation()
                ArchiveDialogs()
            }
        }
    }

    private fun restoreDiagnostics(savedInstanceState: Bundle?) {
        if (savedInstanceState?.getBoolean("diagnostics-open") == true) {
            diagnosticsPage = DiagnosticsPage(savedInstanceState.getString("diagnostics-machine"), null)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        machineImport = MachineImportViewModel.get(application)
        val importStatus = machineImport.status.value
        importing = importStatus.active
        if (importing) {
            setupMessage = origamiTransferLabel(if (importStatus == MachineImportStatus.Cancelling) OrigamiTransferLabel.CANCELLING else OrigamiTransferLabel.IMPORTING_MACHINE)
        }
        if (cleanedMediaStages.compareAndSet(false, true)) {
            val abandoned = abandonedMediaStages(File(filesDir, "media-staging"))
            Thread({ abandoned.forEach { try { removeMediaStage(it) } catch (_: IOException) { } } }, "Origami media cleanup").start()
        }
        consoleWindowKey = if (intent.action == "fans.irix.origami.CONSOLE_WINDOW")
            intent.getStringExtra(SessionService.EXTRA_MACHINE) else null
        (consoleWindowKey ?: savedInstanceState?.getString("selected-machine"))?.let(navigation::select)
        libraryShortcutReturnKey = savedInstanceState?.getString("library-shortcut-return")
        librarySidebarHidden = savedInstanceState?.getBoolean("library-sidebar-hidden") == true
        pendingStart = savedInstanceState?.getString("notification-start")?.takeIf { it == navigation.selectedKey }
        localNetworkStart = savedInstanceState?.getString("local-network-start")
            ?.takeIf { it == navigation.selectedKey }
        localNetworkExplanation = localNetworkStart != null && savedInstanceState?.getBoolean("local-network-explanation") == true
        localNetworkResume = localNetworkStart != null && savedInstanceState?.getBoolean("local-network-resume") == true
        localNetworkAfterNotification = localNetworkResume && savedInstanceState?.getBoolean("local-network-after-notification") == true
        openOnStart = savedInstanceState?.getString("starting-machine")
        startOn = savedInstanceState?.getStringArray("start-on")?.let { StartOn(it[0], it[1], it.copyOfRange(2, it.size)) }
        startingOverlayKey = savedInstanceState?.getString("starting-overlay-machine") ?: openOnStart
        startingProduct = savedInstanceState?.getString("starting-overlay-product")
        startingObserved = savedInstanceState?.getBoolean("starting-observed") == true
        startingCancelPending = savedInstanceState?.getBoolean("starting-cancel-pending") == true
        restoreScreenKey = savedInstanceState?.getString("screen-machine")
        restoreSerialKey = savedInstanceState?.getString("serial-machine")
        fullScreen = savedInstanceState?.getBoolean("guest-fullscreen") == true &&
            (restoreScreenKey != null || restoreSerialKey != null)
        restoreSerialReturnKey = savedInstanceState?.getString("serial-return-machine")
        restorePanelKey = if (savedInstanceState?.getBoolean("console-panel-shown") == true) restoreScreenKey else null
        restoreDiagnostics(savedInstanceState)
        guestReturn = savedInstanceState?.getString("guest-return-key")?.let { key ->
            val surface = savedInstanceState.getString("guest-return-surface")
                ?.let { value -> OrigamiSurface.entries.firstOrNull { it.name == value } }
            surface?.let { GuestReturn(key, it, savedInstanceState.getBoolean("guest-return-panel"),
                savedInstanceState.getBoolean("guest-return-fullscreen"), savedInstanceState.getString("guest-return-serial")) }
        }
        setup = savedInstanceState?.getBoolean("setup-open") == true
        newName = savedInstanceState?.getString("setup-name").orEmpty()
        if (!importing) {
            setupMessage = savedInstanceState?.getString("setup-failure")
            diskProblem = savedInstanceState?.getString("setup-disk-problem")
            firmwareProblem = savedInstanceState?.getString("setup-firmware-problem")
            creationFailed = savedInstanceState?.getBoolean("setup-create-failed") == true
        }
        setupMemoryMib = savedInstanceState?.takeIf { it.containsKey("setup-memory-mib") }
            ?.getLong("setup-memory-mib")?.toUInt()
        identityDraft = AndroidIdentityDraft(
            mode = AndroidIdentityMode.entries.firstOrNull { it.name == savedInstanceState?.getString("identity-mode") } ?: AndroidIdentityMode.AUTOMATIC,
            id = savedInstanceState?.getString("identity-id").orEmpty(),
            addressMode = AndroidAddressMode.entries.firstOrNull { it.name == savedInstanceState?.getString("identity-address-mode") } ?: AndroidAddressMode.FROM_ID,
            address = savedInstanceState?.getString("identity-address").orEmpty(),
        )
        promUri = savedInstanceState?.getString("setup-prom")?.let(Uri::parse)
        diskUri = savedInstanceState?.getString("setup-disk")?.let(Uri::parse)
        restoreOfferingKey = savedInstanceState?.getString("setup-offering")
        restoreReadyDisk = savedInstanceState?.getString("setup-ready-disk")
        useReadyDisk = savedInstanceState?.getBoolean("setup-use-ready") == true
        noSystemDisk = savedInstanceState?.getBoolean("setup-no-system-disk") == true
        externalCreationInFlight = savedInstanceState?.getBoolean("external-create-active") == true &&
            (machineImport.activeExternalMachine() ||
                (importStatus is MachineImportStatus.Finished && importStatus.kind == MachineTransferKind.CREATE))
        diskChoiceTouched = savedInstanceState?.getBoolean("setup-disk-touched") == true
        archiveName = savedInstanceState?.getString("archive-name").orEmpty()
        archiveNameDialog = savedInstanceState?.getBoolean("archive-name-dialog") == true
        archiveExportKey = savedInstanceState?.getString("archive-export-key")
        archiveExportName = savedInstanceState?.getString("archive-export-name")
        archiveImportPending = savedInstanceState?.getBoolean("archive-import-pending") == true
        transferVisible = savedInstanceState?.getBoolean("transfer-visible") == true
        if (savedInstanceState?.getBoolean("external-stage-active") == true) {
            if (machineImport.activeExternalStage() ||
                (importStatus is MachineImportStatus.Finished && importStatus.kind == MachineTransferKind.EXTERNAL_STAGE)) {
                externalStageInFlight = true
            } else {
                transferVisible = false
                error = origamiAndroidError(OrigamiAndroidError.THE_COPIED_FILE_IS_NO_LONGER)
            }
        }
        diskAddKey = machineImport.activeDiskAddKey()
        diskAddPickerKey = savedInstanceState?.getString("disk-add-picker-machine")
        diskAddPickerTarget = savedInstanceState?.getIntArray("disk-add-picker-target")
            ?.let { (bus, target) -> OrigamiScsiAddress(bus.toUInt(), target.toUInt()) }
        diskRepairKey = machineImport.activeDiskRepairKey()
        firmwareRepairKey = machineImport.activeFirmwareRepairKey()
        firmwarePickerKey = savedInstanceState?.getString("firmware-picker-machine")
        firmwareBootUri = savedInstanceState?.getString("firmware-picker-boot")?.let(Uri::parse)
        repairPickerKey = savedInstanceState?.getString("repair-picker-machine")
        repairPickerDrive = savedInstanceState?.getString("repair-picker-drive")
        cdTransferKey = machineImport.activeCdKey()
        cdPickerKey = savedInstanceState?.getString("cd-picker-machine")
        cdPickerDrive = savedInstanceState?.getString("cd-picker-drive")
        pendingCd = savedInstanceState?.getString("cd-import-machine")?.let { key ->
            savedInstanceState.getString("cd-import-uri")?.let { key to Uri.parse(it) }
        }
        preferences = AndroidPreferencesState(
            touchMode = prefs().getString(PreferenceKeys.TOUCH_MODE, null)?.let { name ->
                AndroidTouchMode.entries.firstOrNull { it.name == name }
            } ?: AndroidTouchMode.TRACKPAD,
            mouseMode = prefs().getString(PreferenceKeys.MOUSE_MODE, null)?.let { name ->
                AndroidMouseMode.entries.firstOrNull { it.name == name }
            } ?: AndroidMouseMode.FOLLOW,
            pauseInBackground = prefs().getBoolean(PreferenceKeys.PAUSE_IN_BACKGROUND, false),
            extraKeys = prefs().getBoolean(PreferenceKeys.EXTRA_KEYS, false),
            thoroughCheck = prefs().getBoolean(PreferenceKeys.THOROUGH_CHECK, false),
        )
        preferencesOpen = savedInstanceState?.getBoolean("preferences-open") == true
        preferencesStorage = savedInstanceState?.getBoolean("preferences-storage") == true
        aboutOpen = savedInstanceState?.getBoolean("about-open") == true
        settingsKey = savedInstanceState?.getString("settings-machine")
        if (consoleWindowKey == null) {
            val savedExternal = savedInstanceState?.getString("external-selection-id")
            if (savedExternal != null) {
                restoreExternalSelection(savedExternal, savedInstanceState?.getBoolean("external-for-setup") == true)
            } else if (intent.action != Intent.ACTION_VIEW && intent.action != Intent.ACTION_SEND &&
                intent.action != Intent.ACTION_SEND_MULTIPLE) {
                restoreExternalSelection(null, false)
            }
            handleNotification(intent)
            if (savedInstanceState == null) acceptExternalIntent(intent)
            window.decorView.setOnDragListener { _, event ->
                when (event.action) {
                    android.view.DragEvent.ACTION_DRAG_STARTED -> true
                    android.view.DragEvent.ACTION_DROP -> { acceptExternalDrop(event); true }
                    android.view.DragEvent.ACTION_DRAG_ENDED -> true
                    else -> true
                }
            }
        }
        setContent {
            val preview = remember { PredictiveLibraryPreview() }
            CompositionLocalProvider(
                LocalPredictiveLibraryPreview provides preview,
                LocalPredictiveReturnsToLibrary provides (navigation.selectedKey == null),
            ) {
                OrigamiTheme { AppContent() }
            }
        }
        if (consoleWindowKey == null) observeMachineImport()
        bound = bindService(Intent(this, SessionService::class.java), connection, Context.BIND_AUTO_CREATE)
        if (!bound) {
            libraryLoading = false
            libraryError = null
            libraryFailureMessage = origamiAndroidError(OrigamiAndroidError.COULD_NOT_OPEN_THE_MACHINE_SERVICE)
            if (diagnosticsPage != null) diagnosticsFailure = origamiAndroidError(OrigamiAndroidError.COULD_NOT_OPEN_THE_MACHINE_SERVICE)
        }
    }

    private val heldAppShortcuts = mutableSetOf<Pair<Int, Int>>()

    override fun onProvideKeyboardShortcuts(
        data: MutableList<android.view.KeyboardShortcutGroup>, menu: android.view.Menu?, deviceId: Int,
    ) {
        super.onProvideKeyboardShortcuts(data, menu, deviceId)
        try {
            data.addAll(androidKeyboardShortcutGroups())
        } catch (failure: IllegalArgumentException) {
            android.util.Log.e("OrigamiShortcuts", "Cannot publish Core shortcuts", failure)
        }
    }

    private fun appShortcutBlocked(): Boolean = !hasWindowFocus() || setup || preferencesOpen || aboutOpen ||
        settingsKey != null || error != null || powerKey != null || resetKey != null || forceConfirmation != null ||
        liveForcePendingKey != null || liveForceConfirmation != null ||
        askNotifications != null || powerNote != null || localNetworkExplanation || externalDestinationOpen ||
        transferVisible || diskChoiceRequest != null || archiveNameDialog || discardSetup || removeConfirmation != null || pendingMetered != null ||
        startingOverlayKey != null

    private var libraryShortcutReturnKey: String? = null

    private fun runAppShortcut(id: String, keyCode: Int): Boolean {
        if (appShortcutBlocked()) return false
        val row = machines.firstOrNull { it.key == navigation.selectedKey }
        val command = commands.firstOrNull { it.id == id } ?: return false
        if (!origamiCommandEnabled(command.enabledWhen, row?.state)) return false
        val key = row?.key
        when (id) {
            "machine.new" -> if (session != null && !importing && consoleWindowKey == null) openSetup() else return false
            "window.next-machine", "window.previous-machine" -> {
                val running = machines.filter { it.state == OrigamiMachineState.RUNNING || it.state == OrigamiMachineState.PAUSED }
                if (running.size < 2) return false
                val current = running.indexOfFirst { it.key == navigation.selectedKey }
                val index = if (id == "window.next-machine") (current + 1) % running.size
                    else if (current < 0) running.lastIndex else (current - 1 + running.size) % running.size
                selectMachine(running[index].key)
            }
            "window.show-machine" -> {
                val index = keyCode - KeyEvent.KEYCODE_1
                val target = machines.getOrNull(index) ?: return false
                selectMachine(target.key)
            }
            "window.library" -> {
                val selected = navigation.selectedKey
                if (libraryExpanded) {
                    if (selected == null || fullScreen) return false
                    librarySidebarHidden = !librarySidebarHidden
                } else if (selected != null) {
                    libraryShortcutReturnKey = selected
                    closeGuest()
                } else {
                    val target = machines.firstOrNull { it.key == libraryShortcutReturnKey } ?: return false
                    selectMachine(target.key)
                }
            }
            "view.shortcuts" -> requestShowKeyboardShortcuts()
            "machine.start" -> if (key != null && key !in sessionOwnedKeys && session?.owns(key) != true)
                requestStartFromLibrary(key) else return false
            "machine.stop" -> if (key != null) sendSessionAction(key, SessionService.ACTION_STOP) else return false
            "machine.pause" -> if (key != null) dispatchSessionAction(key, SessionService.ACTION_PAUSE) else return false
            "machine.resume" -> if (key != null) dispatchSessionAction(key, SessionService.ACTION_RESUME) else return false
            "machine.settings" -> if (key != null) openSettings(key) else return false
            "window.diagnostics" -> showDiagnostics(key)
            "machine.remove" -> if (key != null && !removeBusy && !importing) planRemoveMachine(key) else return false
            "machine.eject-cd" -> {
                val cd = cdDetails?.takeIf { it.key == key && it.name != null && it.change.canEject } ?: return false
                if (cdBusyKey != null || cdTransferKey != null || diskRepairKey != null || diskAddKey != null || importing) return false
                editCd(cd.key) { it.changeMedia(requireNotNull(cd.name), null) }
            }
            "machine.release-keys" -> {
                if (key == null) return false
                val input = screenView?.guestInput?.takeIf { screen?.key == key }
                if (input != null) input.releaseAllKeys() else {
                    val local = session ?: return false
                    local.withCore(onFailure = { failure -> runOnUiThread {
                        if (!isDestroyed) error = failureText(failure, OrigamiAndroidError.COULD_NOT_SEND_INPUT_TO_THE_MACHINE)
                    } }) { core -> core.openMachine(key).use { it.releaseAllKeys() } }
                }
            }
            "view.console" -> {
                if (key == null) return false
                val local = session ?: return false
                local.withCore(onFailure = { failure -> runOnUiThread {
                    if (!isDestroyed) error = failureText(failure, OrigamiAndroidError.COULD_NOT_OPEN_THE_MACHINE_SCREEN)
                } }) { core ->
                    val surface = core.openMachine(key).use { it.stage(OrigamiPlatform.ANDROID).surface }
                    runOnUiThread {
                        if (!isDestroyed && navigation.selectedKey == key) {
                            requestSurface(key, if (surface == OrigamiSurface.SCREEN) OrigamiSurface.CONSOLE else OrigamiSurface.SCREEN)
                        }
                    }
                }
            }
            else -> return false
        }
        return true
    }

    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        val active = hasWindowFocus() && powerKey == null && resetKey == null && forceConfirmation == null && error == null && screen != null
        if (guestFullscreenKeys.handle(event, active) { fullScreen = !fullScreen }) return true
        val physical = event.flags and KeyEvent.FLAG_SOFT_KEYBOARD == 0 && event.deviceId >= 0
        val key = event.deviceId to event.keyCode
        if (physical && event.action == KeyEvent.ACTION_UP && heldAppShortcuts.remove(key)) return true
        if (physical && event.action == KeyEvent.ACTION_DOWN) {
            if (event.repeatCount != 0 && key in heldAppShortcuts) return true
            if (event.repeatCount == 0) {
                heldAppShortcuts.remove(key)
                val command = androidShortcutCommandIds(event, commands).firstOrNull { runAppShortcut(it, event.keyCode) }
                if (command != null) {
                    if (command != "machine.release-keys" && !(command == "window.library" && libraryExpanded)) {
                        screenView?.guestInput?.releaseAllKeys()
                    }
                    heldAppShortcuts.add(key)
                    return true
                }
            }
        }
        return super.dispatchKeyEvent(event)
    }

    override fun onSaveInstanceState(outState: Bundle) {
        outState.putString("selected-machine", navigation.selectedKey)
        outState.putString("library-shortcut-return", libraryShortcutReturnKey)
        outState.putBoolean("library-sidebar-hidden", librarySidebarHidden)
        outState.putString("external-selection-id", externalSelection?.id)
        outState.putBoolean("external-for-setup", externalForSetup)
        outState.putBoolean("external-create-active", externalCreationInFlight)
        outState.putBoolean("external-stage-active", externalStageInFlight)
        outState.putString("notification-start", pendingStart)
        outState.putString("local-network-start", localNetworkStart)
        outState.putBoolean("local-network-explanation", localNetworkExplanation)
        outState.putBoolean("local-network-resume", localNetworkResume)
        outState.putBoolean("local-network-after-notification", localNetworkAfterNotification)
        outState.putString("starting-machine", openOnStart)
        startOn?.let { outState.putStringArray("start-on", arrayOf(it.key, it.engine, *it.standIns)) }
        outState.putString("starting-overlay-machine", startingOverlayKey)
        outState.putString("starting-overlay-product", startingProduct)
        outState.putBoolean("starting-observed", startingObserved)
        outState.putBoolean("starting-cancel-pending", startingCancelPending)
        outState.putString("screen-machine", screen?.key ?: restoreScreenKey)
        outState.putBoolean("guest-fullscreen", fullScreen)
        outState.putString("serial-machine", if (screen == null && consoleWindowKey == null) serialKey ?: serialPendingKey ?: restoreSerialKey else null)
        outState.putString("serial-return-machine", serialReturnKey ?: restoreSerialReturnKey)
        outState.putBoolean("console-panel-shown", consolePanelShown || restorePanelKey != null)
        guestReturn?.let { previous ->
            outState.putString("guest-return-key", previous.key)
            outState.putString("guest-return-surface", previous.surface.name)
            outState.putBoolean("guest-return-panel", previous.panel)
            outState.putBoolean("guest-return-fullscreen", previous.fullScreen)
            outState.putString("guest-return-serial", previous.serialReturnKey)
        }
        outState.putBoolean("preferences-open", preferencesOpen)
        outState.putBoolean("preferences-storage", preferencesStorage)
        outState.putBoolean("about-open", aboutOpen)
        outState.putString("settings-machine", settingsKey)
        outState.putBoolean("diagnostics-open", diagnosticsPage != null)
        outState.putString("diagnostics-machine", diagnosticsPage?.key)
        outState.putBoolean("setup-open", setup)
        outState.putString("setup-name", newName)
        if (!importing) {
            outState.putString("setup-failure", setupMessage)
            outState.putString("setup-disk-problem", diskProblem)
            outState.putString("setup-firmware-problem", firmwareProblem)
            outState.putBoolean("setup-create-failed", creationFailed)
        }
        setupMemoryMib?.let { outState.putLong("setup-memory-mib", it.toLong()) }
        outState.putString("identity-mode", identityDraft.mode.name)
        outState.putString("identity-id", identityDraft.id)
        outState.putString("identity-address-mode", identityDraft.addressMode.name)
        outState.putString("identity-address", identityDraft.address)
        outState.putString("setup-prom", promUri?.toString())
        outState.putString("setup-disk", diskUri?.toString())
        outState.putString("setup-offering", selectedOffering?.let { it.engine + ":" + it.id } ?: restoreOfferingKey)
        outState.putString("setup-ready-disk", readyDisks.selectedName ?: restoreReadyDisk)
        outState.putBoolean("setup-use-ready", useReadyDisk)
        outState.putBoolean("setup-no-system-disk", noSystemDisk)
        outState.putBoolean("setup-disk-touched", diskChoiceTouched)
        outState.putString("archive-name", archiveName)
        outState.putBoolean("archive-name-dialog", archiveNameDialog)
        outState.putString("archive-export-key", archiveExportKey)
        outState.putString("archive-export-name", archiveExportName)
        outState.putBoolean("archive-import-pending", archiveImportPending)
        outState.putBoolean("transfer-visible", transferVisible)
        outState.putString("disk-add-picker-machine", diskAddPickerKey)
        diskAddPickerTarget?.let { outState.putIntArray("disk-add-picker-target", intArrayOf(it.bus.toInt(), it.target.toInt())) }
        outState.putString("repair-picker-machine", repairPickerKey)
        outState.putString("firmware-picker-machine", firmwarePickerKey)
        outState.putString("firmware-picker-boot", firmwareBootUri?.toString())
        outState.putString("repair-picker-drive", repairPickerDrive)
        outState.putString("cd-picker-machine", cdPickerKey)
        outState.putString("cd-picker-drive", cdPickerDrive)
        pendingCd?.let { (key, uri) ->
            outState.putString("cd-import-machine", key)
            outState.putString("cd-import-uri", uri.toString())
        }
        super.onSaveInstanceState(outState)
    }

    override fun onStart() {
        super.onStart()
        ContextCompat.registerReceiver(this, storageReceiver, IntentFilter().apply {
            addAction(Intent.ACTION_DEVICE_STORAGE_LOW)
            addAction(Intent.ACTION_DEVICE_STORAGE_OK)
        }, ContextCompat.RECEIVER_NOT_EXPORTED)
        session?.onUiVisible(this)
        refresh()
        refreshDeviceWarnings()
        refreshLocalNetworkPermission()
    }

    override fun onResume() {
        super.onResume()
        notificationHasRun = prefs().getBoolean(PreferenceKeys.NOTIFICATION_HAS_RUN, false)
        notificationNotice = !getSystemService(NotificationManager::class.java).areNotificationsEnabled()
    }

    override fun onStop() {
        // A rotation or theme change recreates the activity; hiding here would pause the guest in between.
        if (isChangingConfigurations) session?.onUiReplaced(this) else session?.onUiHidden(this)
        unregisterReceiver(storageReceiver)
        super.onStop()
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        windowFocused = hasFocus
        if (!hasFocus) {
            heldAppShortcuts.clear()
            screenView?.guestInput?.onWindowFocusLost()
        }
    }

    override fun onDestroy() {
        libraryRefresh.cancel()
        localNetworkStart = null
        localNetworkExplanation = false
        localNetworkResume = false
        localNetworkAfterNotification = false
        pendingStart = null
        liveForcePendingKey = null
        liveForceConfirmation = null
        retireScreen()
        retireSerial()
        readyLookup?.cancel()
        cdCancellation?.cancel()
        session?.removeListener(listener)
        if (bound) unbindService(connection)
        super.onDestroy()
    }
}
