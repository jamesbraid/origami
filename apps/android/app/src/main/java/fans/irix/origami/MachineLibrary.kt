package fans.irix.origami

import android.content.ClipData
import android.content.ClipboardManager
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ExtendedFloatingActionButton
import androidx.compose.material3.IconButton
import androidx.compose.material3.LargeTopAppBar
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.Scaffold
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.material3.Card
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ElevatedCard
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.FilledTonalButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.isShiftPressed
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.PointerEventType
import androidx.compose.ui.input.pointer.isSecondaryPressed
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import uniffi.origami_ffi.OrigamiActionKind
import uniffi.origami_ffi.OrigamiAndroidMemoryAdmission
import uniffi.origami_ffi.OrigamiCard
import uniffi.origami_ffi.OrigamiCardAction
import uniffi.origami_ffi.OrigamiCommand
import uniffi.origami_ffi.OrigamiEmptyKind
import uniffi.origami_ffi.OrigamiErrorInfo
import uniffi.origami_ffi.OrigamiExitReason
import uniffi.origami_ffi.OrigamiMachineState
import uniffi.origami_ffi.OrigamiMachineSummary
import uniffi.origami_ffi.OrigamiMachineView
import uniffi.origami_ffi.OrigamiNetworkChoice
import uniffi.origami_ffi.OrigamiNetworkMode
import uniffi.origami_ffi.OrigamiShownState
import uniffi.origami_ffi.OrigamiTone
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.OrigamiAlertKind
import uniffi.origami_ffi.OrigamiPlatform
import uniffi.origami_ffi.origamiAlert
import uniffi.origami_ffi.origamiCommandEnabled
import uniffi.origami_ffi.origamiEmptyState
import uniffi.origami_ffi.origamiMachineCard
import uniffi.origami_ffi.origamiSummaryCard
import uniffi.origami_ffi.origamiRow
import uniffi.origami_ffi.origamiStateLabel
import uniffi.origami_ffi.origamiUiString
import uniffi.origami_ffi.OrigamiAndroidError
import uniffi.origami_ffi.OrigamiLibraryLabel
import uniffi.origami_ffi.origamiAndroidClosedOrigami
import uniffi.origami_ffi.origamiAndroidError
import uniffi.origami_ffi.origamiCloseOtherApps
import uniffi.origami_ffi.origamiLibraryLabel
import uniffi.origami_ffi.origamiStoppedByAndroid

sealed interface NetworkProblem {
    data object OutboundUnavailable : NetworkProblem
    data object InvalidMode : NetworkProblem
    data object Load : NetworkProblem
    data object Save : NetworkProblem
    data class Core(val message: String) : NetworkProblem
}

data class NetworkSetting(val key: String, val mode: OrigamiNetworkMode?, val pending: Boolean, val error: NetworkProblem?, val outboundAvailable: Boolean = true)

internal class NetworkSettings {
    data class Request(val key: String, val generation: Long, val saving: Boolean)
    private var generation = 0L
    private var request: Request? = null
    var value: NetworkSetting? by mutableStateOf(null)
        private set

    fun load(key: String): Request {
        val next = Request(key, ++generation, false)
        request = next
        value = NetworkSetting(key, null, true, null, false)
        return next
    }

    fun save(key: String): Request? {
        if (value?.key != key || value?.pending != false) return null
        val next = Request(key, ++generation, true)
        request = next
        value = value?.copy(pending = true, error = null)
        return next
    }

    fun complete(completed: Request, mode: OrigamiNetworkMode, outboundAvailable: Boolean = true) {
        if (request != completed) return
        value = when {
            mode == OrigamiNetworkMode.NONE || mode == OrigamiNetworkMode.PRIVATE ||
                (mode == OrigamiNetworkMode.USER && outboundAvailable) ->
                NetworkSetting(completed.key, mode, false, null, outboundAvailable)
            mode == OrigamiNetworkMode.USER -> NetworkSetting(completed.key, null, false, NetworkProblem.OutboundUnavailable, false)
            else -> NetworkSetting(completed.key, null, false, NetworkProblem.InvalidMode, outboundAvailable)
        }
    }

    fun fail(completed: Request, coreMessage: String?): Boolean {
        if (request != completed) return false
        val problem = coreMessage?.let { NetworkProblem.Core(it) }
            ?: if (completed.saving) NetworkProblem.Save else NetworkProblem.Load
        value = NetworkSetting(completed.key, null, false, problem, value?.outboundAvailable == true)
        return true
    }

    fun forMachine(key: String?): NetworkSetting? = value?.takeIf { it.key == key }
    fun canStart(key: String, privateNetworkEnabled: Boolean = false): Boolean =
        forMachine(key)?.let {
            !it.pending && it.mode != null &&
                (it.mode != OrigamiNetworkMode.PRIVATE || privateNetworkEnabled)
        } == true

    fun clear() {
        request = null
        value = null
    }
}

@Composable
internal fun MachineLibrary(
    machines: List<OrigamiMachineSummary>,
    expanded: Boolean,
    loading: Boolean = false,
    libraryError: OrigamiErrorInfo? = null,
    libraryFailureMessage: String? = null,
    onLibraryRetry: (() -> Unit)? = null,
    displayKeys: Set<String> = emptySet(),
    interruption: InterruptionWarning.Notice? = null,
    network: NetworkSetting? = NetworkSetting("", OrigamiNetworkMode.NONE, false, null),
    onNetwork: (String, OrigamiNetworkMode) -> Unit = { _, _ -> },
    onNetworkRetry: (String) -> Unit = {},
    networkModes: List<OrigamiNetworkChoice> = emptyList(),
    privateNetworkEnabled: Boolean = false,
    privateNetworkKeys: Set<String> = emptySet(),
    knownNetworkKeys: Set<String>? = null,
    navigation: LibraryNavigation = remember { LibraryNavigation() },
    onNew: () -> Unit = {},
    onStart: (String) -> Unit = {},
    onScreen: (String) -> Unit = {},
    onSerial: (String) -> Unit = {},
    onDiagnostics: (String) -> Unit = {},
    onGlobalDiagnostics: () -> Unit = {},
    startBlockedKey: String? = null,
    pendingStartKeys: Set<String> = emptySet(),
    removableMedia: @Composable (OrigamiMachineSummary) -> Unit = {},
    onPreferences: () -> Unit = {},
    onAbout: () -> Unit = {},
    onKeyboardShortcuts: (() -> Unit)? = null,
    onImportMachine: (() -> Unit)? = null,
    onExportMachine: ((String) -> Unit)? = null,
    deleteEnabledKeys: Set<String> = emptySet(),
    onDeleteMachine: ((String) -> Unit)? = null,
    startCommand: OrigamiCommand? = null,
    onSettings: (String) -> Unit = {},
    detailContent: (@Composable () -> Unit)? = null,
    hideList: Boolean = false,
    onSelect: (String) -> Unit = navigation::select,
    onAction: (String, String) -> Unit = { _, _ -> },
    stopFailure: StopFailure? = null,
    onForceQuit: (String, StopFailure) -> Unit = { _, _ -> },
    machineView: OrigamiMachineView? = null,
    onFailureFix: (String, OrigamiActionKind) -> Unit = { key, _ -> onSettings(key) },
    supportedFailureFixes: Set<OrigamiActionKind> = setOf(OrigamiActionKind.OPEN_SETTINGS),
    onUpgradeMachine: ((String) -> Unit)? = null,
    onReconnectMachine: ((String) -> Unit)? = null,
    storageWarningFreeBytes: ULong? = null,
    machineMemoryAdmissions: Map<String, OrigamiAndroidMemoryAdmission>? = null,
    onManageStorage: (() -> Unit)? = null,
) {
    if (libraryError != null || libraryFailureMessage != null) {
        LibraryFailurePage(libraryError, libraryFailureMessage.orEmpty(), onLibraryRetry, loading)
    } else {
        val selected = machines.find { it.key == navigation.selectedKey }
        Row(Modifier.fillMaxSize()) {
            if ((expanded && !hideList) || (!expanded && selected == null)) {
                LibraryList(
                    machines = machines,
                    loading = loading,
                    selectedKey = navigation.selectedKey,
                    expanded = expanded,
                    onNew = onNew,
                    onSelect = onSelect,
                    onPreferences = onPreferences,
                    onAbout = onAbout,
                    onGlobalDiagnostics = onGlobalDiagnostics,
                    onKeyboardShortcuts = onKeyboardShortcuts,
                    onImportMachine = onImportMachine,
                    onExportMachine = onExportMachine,
                    deleteEnabledKeys = deleteEnabledKeys,
                    onDeleteMachine = onDeleteMachine,
                    startCommand = startCommand,
                    onStart = onStart,
                    startBlockedKey = startBlockedKey,
                    pendingStartKeys = pendingStartKeys,
                    machineMemoryAdmissions = machineMemoryAdmissions,
                    privateNetworkKeys = privateNetworkKeys,
                    privateNetworkEnabled = privateNetworkEnabled,
                    knownNetworkKeys = knownNetworkKeys,
                    networkModes = networkModes,
                    storageWarningFreeBytes = storageWarningFreeBytes,
                    onManageStorage = onManageStorage,
                    onSettings = onSettings,
                    onDiagnostics = onDiagnostics,
                    modifier = Modifier.then(if (expanded) Modifier.width(360.dp) else Modifier.weight(1f)),
                )
            }
            if (expanded || selected != null) {
                Box(Modifier.weight(1f).fillMaxSize()) {
                    when {
                        detailContent != null -> detailContent()
                        selected != null -> MachineDetail(
                            machine = selected,
                            expanded = expanded,
                            displayKeys = displayKeys,
                            interruption = interruption,
                            network = network,
                            onNetwork = onNetwork,
                            onNetworkRetry = onNetworkRetry,
                            networkModes = networkModes,
                            privateNetworkEnabled = privateNetworkEnabled,
                            onBack = navigation::showLibrary,
                            onStart = onStart,
                            onScreen = onScreen,
                            onSerial = onSerial,
                            onDiagnostics = onDiagnostics,
                            onSettings = onSettings,
                            startBlockedKey = startBlockedKey,
                            pendingStartKeys = pendingStartKeys,
                            removableMedia = removableMedia,
                            onAction = onAction,
                            stopFailure = stopFailure,
                            onForceQuit = onForceQuit,
                            machineView = machineView?.takeIf { it.key == selected.key },
                            onFailureFix = onFailureFix,
                            supportedFailureFixes = supportedFailureFixes,
                            onUpgradeMachine = onUpgradeMachine,
                            onReconnectMachine = onReconnectMachine,
                            machineMemoryAdmissions = machineMemoryAdmissions,
                            deleteEnabledKeys = deleteEnabledKeys,
                            onDeleteMachine = onDeleteMachine,
                        )
                        else -> Box(Modifier.fillMaxSize().testTag("library-empty-detail"), contentAlignment = Alignment.Center) {
                            Text(origamiEmptyState(OrigamiEmptyKind.NONE_SELECTED).title, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun LibraryFailurePage(error: OrigamiErrorInfo?, fallback: String, onRetry: (() -> Unit)?, loading: Boolean) {
    var detailsOpen by remember(error, fallback) { mutableStateOf(false) }
    val clipboard = LocalContext.current.getSystemService(ClipboardManager::class.java)
    val message = error?.message ?: fallback
    val detail = error?.detail?.takeIf { it.isNotBlank() }
    Box(Modifier.fillMaxSize().testTag("library-error"), contentAlignment = Alignment.Center) {
        Column(Modifier.padding(24.dp).widthIn(max = 480.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Text(origamiAndroidError(OrigamiAndroidError.COULD_NOT_LOAD_THE_MACHINE_LIBRARY), style = MaterialTheme.typography.headlineSmall)
            Text(message, color = MaterialTheme.colorScheme.onSurfaceVariant)
            detail?.let { detailText ->
                TextButton(onClick = { detailsOpen = !detailsOpen }) {
                    Text(origamiUiString(if (detailsOpen) OrigamiUiString.DONE else OrigamiUiString.SHOW_DETAILS))
                }
                if (detailsOpen) {
                    Text(detailText, fontFamily = FontFamily.Monospace)
                    TextButton(onClick = { clipboard.setPrimaryClip(ClipData.newPlainText(message, detailText)) }) {
                        Text(origamiUiString(OrigamiUiString.COPY))
                    }
                }
            }
            onRetry?.let { retry -> Button(onClick = retry, enabled = !loading) { Text(origamiUiString(OrigamiUiString.CHECK_AGAIN)) } }
        }
    }
}

@OptIn(ExperimentalFoundationApi::class, ExperimentalMaterial3Api::class)
@Composable
private fun LibraryList(
    machines: List<OrigamiMachineSummary>, loading: Boolean, selectedKey: String?, expanded: Boolean,
    onNew: () -> Unit, onSelect: (String) -> Unit, onPreferences: () -> Unit, onAbout: () -> Unit,
    onGlobalDiagnostics: () -> Unit, onKeyboardShortcuts: (() -> Unit)?,
    onImportMachine: (() -> Unit)?, onExportMachine: ((String) -> Unit)?,
    deleteEnabledKeys: Set<String>, onDeleteMachine: ((String) -> Unit)?,
    startCommand: OrigamiCommand?, onStart: (String) -> Unit,
    startBlockedKey: String?,
    pendingStartKeys: Set<String>,
    machineMemoryAdmissions: Map<String, OrigamiAndroidMemoryAdmission>?,
    privateNetworkKeys: Set<String>, privateNetworkEnabled: Boolean,
    knownNetworkKeys: Set<String>?,
    networkModes: List<OrigamiNetworkChoice>,
    storageWarningFreeBytes: ULong?, onManageStorage: (() -> Unit)?,
    onSettings: (String) -> Unit, onDiagnostics: (String) -> Unit, modifier: Modifier = Modifier,
) {
    val scrollBehavior = TopAppBarDefaults.exitUntilCollapsedScrollBehavior()
    var menuOpen by remember { mutableStateOf(false) }
    val moreLabel = origamiLibraryLabel(OrigamiLibraryLabel.MORE_OPTIONS)
    Scaffold(
        modifier = modifier.fillMaxSize().nestedScroll(scrollBehavior.nestedScrollConnection),
        topBar = {
            LargeTopAppBar(
                title = { Text(origamiUiString(OrigamiUiString.MACHINES)) },
                modifier = Modifier.testTag("library-app-bar"),
                scrollBehavior = scrollBehavior,
                actions = {
                    Box {
                        TextButton(onClick = { menuOpen = true }, modifier = Modifier.semantics { contentDescription = moreLabel }) { Text("⋮") }
                        DropdownMenu(expanded = menuOpen, onDismissRequest = { menuOpen = false }) {
                            DropdownMenuItem(text = { Text(origamiUiString(OrigamiUiString.PREFERENCES)) }, onClick = { menuOpen = false; onPreferences() })
                            DropdownMenuItem(text = { Text(origamiUiString(OrigamiUiString.DIAGNOSTICS)) }, onClick = { menuOpen = false; onGlobalDiagnostics() })
                            DropdownMenuItem(text = { Text(origamiUiString(OrigamiUiString.ABOUT_ORIGAMI)) }, onClick = { menuOpen = false; onAbout() })
                            onKeyboardShortcuts?.let { shortcuts ->
                                DropdownMenuItem(text = { Text(origamiUiString(OrigamiUiString.KEYBOARD_SHORTCUTS)) }, onClick = { menuOpen = false; shortcuts() })
                            }
                            onImportMachine?.let { import -> DropdownMenuItem(text = { Text(origamiLibraryLabel(OrigamiLibraryLabel.IMPORT_A_MACHINE)) }, onClick = { menuOpen = false; import() }) }
                        }
                    }
                },
            )
        },
        floatingActionButton = {
            if (!loading && machines.isNotEmpty()) {
                ExtendedFloatingActionButton(onClick = onNew, modifier = Modifier.testTag("library-new-fab"),
                    icon = { Text("+", Modifier.clearAndSetSemantics {}, style = MaterialTheme.typography.headlineSmall) },
                    text = { Text(origamiUiString(OrigamiUiString.NEW_MACHINE)) })
            }
        },
    ) { padding ->
        Column(Modifier.fillMaxSize().padding(padding)) {
            if (storageWarningFreeBytes != null && onManageStorage != null) {
                StorageWarningBanner(storageWarningFreeBytes, onManageStorage)
            }
            when {
                loading -> Column(Modifier.padding(16.dp)) {
                    Text(origamiLibraryLabel(OrigamiLibraryLabel.LOADING_MACHINES))
                    repeat(3) { Spacer(Modifier.fillMaxWidth().padding(vertical = 8.dp).height(48.dp).background(MaterialTheme.colorScheme.surfaceVariant, MaterialTheme.shapes.medium)) }
                }
                machines.isEmpty() -> {
                    val empty = origamiEmptyState(OrigamiEmptyKind.NO_MACHINES)
                    Column(Modifier.weight(1f).fillMaxWidth().testTag("library-empty").padding(24.dp),
                        horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.Center) {
                        IdentityCube(Modifier.size(128.dp))
                        Spacer(Modifier.height(16.dp))
                        Text(empty.title, style = MaterialTheme.typography.headlineSmall)
                        Text(empty.sentence, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        Spacer(Modifier.height(16.dp))
                        Button(onClick = onNew) { Text(empty.button ?: origamiUiString(OrigamiUiString.NEW_MACHINE)) }
                    }
                }
                else -> {
                    LazyColumn(Modifier.weight(1f).testTag("machine-list"), contentPadding = PaddingValues(bottom = 88.dp)) {
                        items(machines, key = { it.key }) { machine ->
                            val row = origamiRow(machine, false)
                            val admission = machineMemoryAdmissions?.get(machine.key)
                            val admissionUnavailable = machineMemoryAdmissions != null && admission == null
                            val admissionProblem = when {
                                admission?.allowed == false -> admission.problem ?: origamiAndroidError(OrigamiAndroidError.ORIGAMI_COULDNT_CHECK_THE_MEMORY_AVAILABLE)
                                admissionUnavailable -> origamiAndroidError(OrigamiAndroidError.ORIGAMI_COULDNT_CHECK_THE_MEMORY_AVAILABLE)
                                else -> null
                            }
                            val privateNetworkProblem = networkModes.firstOrNull {
                                it.mode == OrigamiNetworkMode.PRIVATE
                            }?.detail?.takeIf {
                                machine.key in privateNetworkKeys && !privateNetworkEnabled
                            }
                            val networkCheckUnavailable = knownNetworkKeys != null && machine.key !in knownNetworkKeys
                            val rowStartProblem = admissionProblem
                                ?: if (networkCheckUnavailable) origamiAndroidError(OrigamiAndroidError.COULD_NOT_LOAD_NETWORK_SETTINGS) else privateNetworkProblem
                            val rowStartAvailable = expanded && startCommand != null &&
                                origamiCommandEnabled(startCommand.enabledWhen, machine.state) &&
                                row.state != OrigamiShownState.NEEDS_UPGRADE &&
                                row.state != OrigamiShownState.CANT_OPEN &&
                                row.state != OrigamiShownState.LEFT_RUNNING
                            val selected = expanded && machine.key == selectedKey
                            var menuOpen by remember(machine.key) { mutableStateOf(false) }
                            Row(Modifier.fillMaxWidth().padding(horizontal = 8.dp, vertical = 2.dp)
                                .background(if (selected) MaterialTheme.colorScheme.secondaryContainer else Color.Transparent, MaterialTheme.shapes.large)
                                .onKeyEvent { event ->
                                    if (event.type == KeyEventType.KeyDown &&
                                        (event.key == Key.Menu || (event.key == Key.F10 && event.isShiftPressed))) {
                                        menuOpen = true
                                        true
                                    } else false
                                }
                                .pointerInput(machine.key) {
                                    awaitPointerEventScope {
                                        while (true) {
                                            val event = awaitPointerEvent()
                                            if (event.type == PointerEventType.Press && event.buttons.isSecondaryPressed) {
                                                menuOpen = true
                                            }
                                        }
                                    }
                                }
                                .combinedClickable(onClick = { onSelect(machine.key) }, onLongClick = { menuOpen = true })
                                .semantics {
                                    contentDescription = listOfNotNull(row.description, if (rowStartAvailable) rowStartProblem else null)
                                        .joinToString(", ")
                                }
                                .padding(horizontal = 16.dp, vertical = 12.dp), verticalAlignment = Alignment.CenterVertically) {
                                MachineArtwork(machine.product, machine.topology, hero = false, modifier = Modifier.size(40.dp))
                                Spacer(Modifier.width(12.dp))
                                Column(Modifier.weight(1f)) {
                                    Text(machine.name, modifier = Modifier.testTag("row-name-${machine.key}"), maxLines = 1, overflow = TextOverflow.MiddleEllipsis, style = MaterialTheme.typography.titleMedium)
                                    Row(verticalAlignment = Alignment.CenterVertically) {
                                        Spacer(Modifier.size(8.dp).background(toneColor(row.line.tone), CircleShape))
                                        Spacer(Modifier.width(8.dp))
                                        Text(row.line.text, color = toneColor(row.line.tone), style = MaterialTheme.typography.bodyMedium)
                                    }
                                    if (rowStartAvailable && rowStartProblem != null) {
                                        Text(rowStartProblem, color = MaterialTheme.colorScheme.error,
                                            style = MaterialTheme.typography.bodySmall)
                                    }
                                }
                                if (rowStartAvailable) {
                                    IconButton(
                                        onClick = { onStart(machine.key) },
                                        enabled = admission?.allowed != false && !admissionUnavailable &&
                                            !networkCheckUnavailable && startBlockedKey != machine.key &&
                                            machine.key !in pendingStartKeys &&
                                            (machine.key !in privateNetworkKeys || privateNetworkEnabled),
                                        modifier = Modifier.testTag("row-start-${machine.key}")
                                            .semantics { contentDescription = startCommand?.title.orEmpty() },
                                    ) {
                                        val iconColor = LocalContentColor.current
                                        Canvas(Modifier.size(18.dp)) {
                                            val triangle = Path().apply {
                                                moveTo(size.width * 0.2f, 0f)
                                                lineTo(size.width * 0.85f, size.height / 2f)
                                                lineTo(size.width * 0.2f, size.height)
                                                close()
                                            }
                                            drawPath(triangle, iconColor)
                                        }
                                    }
                                }
                                DropdownMenu(expanded = menuOpen, onDismissRequest = { menuOpen = false }) {
                                    DropdownMenuItem(text = { Text(origamiLibraryLabel(OrigamiLibraryLabel.SHOW)) }, onClick = { menuOpen = false; onSelect(machine.key) })
                                    DropdownMenuItem(text = { Text(origamiUiString(OrigamiUiString.SETTINGS)) }, onClick = { menuOpen = false; onSettings(machine.key) })
                                    DropdownMenuItem(text = { Text(origamiUiString(OrigamiUiString.DIAGNOSTICS)) }, onClick = { menuOpen = false; onDiagnostics(machine.key) })
                                    onExportMachine?.let { export -> DropdownMenuItem(text = { Text(origamiLibraryLabel(OrigamiLibraryLabel.EXPORT)) }, onClick = { menuOpen = false; export(machine.key) }) }
                                    if (onDeleteMachine != null && machine.key in deleteEnabledKeys) {
                                        DropdownMenuItem(text = { Text(origamiUiString(OrigamiUiString.DELETE)) }, onClick = { menuOpen = false; onDeleteMachine(machine.key) })
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun toneColor(tone: OrigamiTone): Color {
    return when (tone) {
        OrigamiTone.SUCCESS -> OrigamiThemeColors.status.success
        OrigamiTone.CAUTION -> OrigamiThemeColors.status.caution
        OrigamiTone.CRITICAL -> MaterialTheme.colorScheme.error
        OrigamiTone.NONE -> MaterialTheme.colorScheme.onSurfaceVariant
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun MachineDetail(
    machine: OrigamiMachineSummary, expanded: Boolean, displayKeys: Set<String>, interruption: InterruptionWarning.Notice?,
    network: NetworkSetting?, onNetwork: (String, OrigamiNetworkMode) -> Unit, onNetworkRetry: (String) -> Unit,
    networkModes: List<OrigamiNetworkChoice>, privateNetworkEnabled: Boolean,
    onBack: () -> Unit, onStart: (String) -> Unit, onScreen: (String) -> Unit, onSerial: (String) -> Unit,
    onDiagnostics: (String) -> Unit, onSettings: (String) -> Unit, startBlockedKey: String?,
    pendingStartKeys: Set<String>,
    removableMedia: @Composable (OrigamiMachineSummary) -> Unit, onAction: (String, String) -> Unit,
    stopFailure: StopFailure?, onForceQuit: (String, StopFailure) -> Unit,
    machineView: OrigamiMachineView?, onFailureFix: (String, OrigamiActionKind) -> Unit,
    supportedFailureFixes: Set<OrigamiActionKind>,
    onUpgradeMachine: ((String) -> Unit)?, onReconnectMachine: ((String) -> Unit)?,
    machineMemoryAdmissions: Map<String, OrigamiAndroidMemoryAdmission>?,
    deleteEnabledKeys: Set<String>, onDeleteMachine: ((String) -> Unit)?,
) {
    val row = origamiRow(machine, false)
    val shown = when (row.state) {
        OrigamiShownState.NEEDS_UPGRADE, OrigamiShownState.CANT_OPEN -> row.state
        else -> machineView?.shown ?: row.state
    }
    val failure = remember(machine, machineView, supportedFailureFixes) {
        failureCard(machine, machineView, shown, supportedFailureFixes)
    }
    val hasSummaryCard = shown == OrigamiShownState.NEEDS_UPGRADE ||
        shown == OrigamiShownState.CANT_OPEN || shown == OrigamiShownState.LEFT_RUNNING
    val stateCard = remember(machine, shown, failure, onUpgradeMachine != null, onReconnectMachine != null) {
        if (failure == null && hasSummaryCard) {
            origamiSummaryCard(machine, OrigamiPlatform.ANDROID)?.let { card ->
                card.copy(actions = card.actions.filter { action ->
                    when (action.kind) {
                        OrigamiActionKind.SHOW_IN_FOLDER -> false
                        OrigamiActionKind.UPGRADE -> onUpgradeMachine != null
                        OrigamiActionKind.RECONNECT -> onReconnectMachine != null
                        else -> true
                    }
                })
            }
        } else null
    }
    val memoryAdmission = machineMemoryAdmissions?.get(machine.key)
    val memoryCheckUnavailable = machineMemoryAdmissions != null && memoryAdmission == null
    val memoryProblem = when {
        memoryAdmission?.allowed == false -> memoryAdmission.problem ?: origamiAndroidError(OrigamiAndroidError.ORIGAMI_COULDNT_CHECK_THE_MEMORY_AVAILABLE)
        memoryCheckUnavailable -> origamiAndroidError(OrigamiAndroidError.ORIGAMI_COULDNT_CHECK_THE_MEMORY_AVAILABLE)
        else -> null
    }
    val privateNetworkProblem = networkModes.firstOrNull {
        it.mode == OrigamiNetworkMode.PRIVATE
    }?.detail?.takeIf {
        network?.mode == OrigamiNetworkMode.PRIVATE && !privateNetworkEnabled
    }
    val startProblem = memoryProblem ?: privateNetworkProblem
    val memoryBlocksStart = memoryAdmission?.allowed == false || memoryCheckUnavailable
    val startEnabled = (machine.state == OrigamiMachineState.NOT_RUNNING || machine.state == OrigamiMachineState.EXITED) &&
        network?.pending == false && network.mode != null && startBlockedKey != machine.key &&
        machine.key !in pendingStartKeys && !memoryBlocksStart &&
        (network.mode != OrigamiNetworkMode.PRIVATE || privateNetworkEnabled)
    Column(Modifier.fillMaxSize().testTag("machine-details").verticalScroll(rememberScrollState()).padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp)) {
        if (!expanded) TextButton(onClick = onBack) { Text(origamiUiString(OrigamiUiString.BACK)) }
        Text(origamiLibraryLabel(OrigamiLibraryLabel.MACHINE_DETAILS), style = MaterialTheme.typography.labelLarge)
        MachineArtwork(machine.product, machine.topology, hero = true, modifier = Modifier.width(240.dp).height(180.dp).align(Alignment.CenterHorizontally))
        Text(machine.name, style = MaterialTheme.typography.headlineSmall)
        if (failure?.title != row.word) {
            Text(row.word, color = toneColor(row.tone), style = MaterialTheme.typography.labelMedium)
        }
        Row {
            TextButton(onClick = { onSettings(machine.key) }) { Text(origamiUiString(OrigamiUiString.SETTINGS)) }
            TextButton(onClick = { onDiagnostics(machine.key) }) { Text(origamiUiString(OrigamiUiString.DIAGNOSTICS)) }
            var moreOpen by remember(machine.key) { mutableStateOf(false) }
            Box {
                TextButton(onClick = { moreOpen = true }, modifier = Modifier.semantics {
                    contentDescription = origamiUiString(OrigamiUiString.MORE)
                }) { Text("⋮") }
                DropdownMenu(expanded = moreOpen, onDismissRequest = { moreOpen = false }) {
                    if (onDeleteMachine != null && machine.key in deleteEnabledKeys) {
                        DropdownMenuItem(text = { Text(origamiUiString(OrigamiUiString.DELETE)) }, onClick = {
                            moreOpen = false
                            onDeleteMachine(machine.key)
                        })
                    }
                }
            }
        }
        interruption?.let {
            InterruptionNoticeCard(machine.name, row.word, it, startEnabled) { onStart(machine.key) }
        }
        stopFailure?.let { failure ->
            StopFailureNotice(machine.name, failure) { onForceQuit(machine.key, failure) }
        }
        stateCard?.let { card ->
            MachineCardNotice(machine.key, card, onAction, onFailureFix,
                onStart, onSerial, onUpgradeMachine, onReconnectMachine)
        }
        when (machine.state) {
            OrigamiMachineState.NOT_RUNNING, OrigamiMachineState.EXITED -> {
                val canConfigure = row.state != OrigamiShownState.NEEDS_UPGRADE &&
                    row.state != OrigamiShownState.CANT_OPEN
                if (canConfigure) {
                    if (failure == null) {
                        Button(
                            onClick = { onStart(machine.key) },
                            modifier = Modifier.widthIn(min = 120.dp).testTag("machine-start-${machine.key}"),
                            enabled = startEnabled) {
                            Text(origamiUiString(OrigamiUiString.START))
                        }
                    } else {
                        MachineFailureNotice(machine.key, failure, startEnabled) { action ->
                            if (action == OrigamiActionKind.TRY_AGAIN) onStart(machine.key)
                            else onFailureFix(machine.key, action)
                        }
                    }
                    startProblem?.let { Text(it, color = MaterialTheme.colorScheme.error) }
                }
                if (machine.cards.isNotEmpty()) {
                    BoxWithConstraints(Modifier.fillMaxWidth()) {
                        val minCardWidth = (140.dp * LocalDensity.current.fontScale.coerceAtLeast(1f)).coerceAtMost(maxWidth)
                        FlowRow(
                            Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(12.dp),
                            verticalArrangement = Arrangement.spacedBy(12.dp),
                            maxItemsInEachRow = if (expanded) 4 else 2,
                        ) {
                            machine.cards.forEach { card -> ElevatedCard(Modifier.weight(1f).widthIn(min = minCardWidth)) {
                                Column(Modifier.padding(16.dp)) {
                                    Text(card.title, style = MaterialTheme.typography.labelMedium)
                                    Text(card.value, style = MaterialTheme.typography.titleMedium)
                                }
                            } }
                        }
                    }
                }
                if (canConfigure) {
                    Text(origamiUiString(OrigamiUiString.NETWORK), style = MaterialTheme.typography.titleMedium)
                    val pending = network?.pending != false
                    networkModes.forEach { choice ->
                        val selected = network?.mode == choice.mode
                        val enabled = !pending && when (choice.mode) {
                            OrigamiNetworkMode.USER -> network?.outboundAvailable == true
                            OrigamiNetworkMode.PRIVATE -> privateNetworkEnabled
                            else -> true
                        }
                        Row(Modifier.selectable(selected = selected, enabled = enabled,
                            role = Role.RadioButton, onClick = { onNetwork(machine.key, choice.mode) }),
                            verticalAlignment = Alignment.CenterVertically) {
                            RadioButton(selected = selected, onClick = null, enabled = enabled)
                            Column {
                                Text(choice.label)
                                Text(choice.detail, color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    style = MaterialTheme.typography.bodySmall)
                            }
                        }
                    }
                    if (network?.pending != false) Text(origamiLibraryLabel(OrigamiLibraryLabel.LOADING_NETWORK_SETTINGS))
                    network?.error?.let { problem ->
                        val message = when (problem) {
                            NetworkProblem.OutboundUnavailable -> origamiAndroidError(OrigamiAndroidError.OUTBOUND_NETWORKING_IS_UNAVAILABLE_FOR_THIS_MACHINE)
                            NetworkProblem.InvalidMode -> origamiLibraryLabel(OrigamiLibraryLabel.CHOOSE_A_NETWORK_MODE)
                            NetworkProblem.Load -> origamiAndroidError(OrigamiAndroidError.COULD_NOT_LOAD_NETWORK_SETTINGS)
                            NetworkProblem.Save -> origamiAndroidError(OrigamiAndroidError.COULD_NOT_SAVE_NETWORK_SETTINGS)
                            is NetworkProblem.Core -> problem.message
                        }
                        Text(message, color = MaterialTheme.colorScheme.error)
                        TextButton(onClick = { onNetworkRetry(machine.key) }) { Text(origamiUiString(OrigamiUiString.CHECK_AGAIN)) }
                    }
                    removableMedia(machine)
                }
            }
            OrigamiMachineState.RUNNING, OrigamiMachineState.PAUSED -> {
                TextButton(onClick = { onSerial(machine.key) }) { Text(origamiUiString(OrigamiUiString.CONSOLE)) }
                if (machine.hasDisplay || machine.key in displayKeys) Button(onClick = { onScreen(machine.key) }) { Text(origamiUiString(OrigamiUiString.SCREEN)) }
                val paused = machine.state == OrigamiMachineState.PAUSED
                Button(onClick = { onAction(machine.key, if (paused) SessionService.ACTION_RESUME else SessionService.ACTION_PAUSE) }) { Text(origamiUiString(if (paused) OrigamiUiString.RESUME else OrigamiUiString.PAUSE)) }
                Button(onClick = { onAction(machine.key, SessionService.ACTION_RESET) }) { Text(origamiUiString(OrigamiUiString.RESET)) }
                Button(onClick = { onAction(machine.key, SessionService.ACTION_STOP) }) { Text(origamiUiString(OrigamiUiString.POWER_OFF)) }
            }
            OrigamiMachineState.STARTING -> Text(origamiUiString(OrigamiUiString.STARTING_UP_THE_SYSTEM))
            else -> Text(row.line.text)
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun InterruptionNoticeCard(
    name: String,
    stateWord: String,
    notice: InterruptionWarning.Notice,
    startEnabled: Boolean,
    onStart: () -> Unit,
) {
    val lowMemory = notice.androidExit?.cause == AndroidExitCause.LOW_MEMORY
    val details = buildList {
        add(notice.coreDetail)
        notice.androidExit?.description?.takeIf { lowMemory && it.isNotBlank() }?.let { add(it.take(1024)) }
    }.joinToString("\n")
    var detailsOpen by remember(name, notice) { mutableStateOf(false) }
    val clipboard = LocalContext.current.getSystemService(ClipboardManager::class.java)
    Card(Modifier.fillMaxWidth().testTag("machine-interruption-card")) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(
                if (lowMemory) origamiStoppedByAndroid(name) else stateWord,
                style = MaterialTheme.typography.headlineSmall,
            )
            if (lowMemory) {
                Text(origamiAndroidClosedOrigami(name))
                Text(origamiCloseOtherApps(name))
            }
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
                Button(onClick = onStart, enabled = startEnabled) {
                    Text(origamiUiString(OrigamiUiString.START_AGAIN))
                }
                TextButton(onClick = { detailsOpen = !detailsOpen }) {
                    Text(origamiUiString(if (detailsOpen) OrigamiUiString.DONE else OrigamiUiString.SHOW_DETAILS))
                }
            }
            if (detailsOpen) {
                Text(details, fontFamily = FontFamily.Monospace)
                TextButton(onClick = {
                    clipboard.setPrimaryClip(ClipData.newPlainText(name, details))
                }) { Text(origamiUiString(OrigamiUiString.COPY)) }
            }
        }
    }
}

private fun failureCard(
    machine: OrigamiMachineSummary, view: OrigamiMachineView?, shown: OrigamiShownState,
    supportedFailureFixes: Set<OrigamiActionKind>,
): OrigamiCard? {
    if (view == null || (shown != OrigamiShownState.STOPPED && shown != OrigamiShownState.EXITED)) return null
    if (view.state != OrigamiMachineState.NOT_RUNNING && view.state != OrigamiMachineState.EXITED) return null
    view.startError?.let { error ->
        return origamiMachineCard(shown, error, machine.name, OrigamiPlatform.ANDROID)?.let { card ->
            card.copy(actions = card.actions.filter {
                it.kind == OrigamiActionKind.TRY_AGAIN || it.kind in supportedFailureFixes
            })
        }
    }
    if (shown != OrigamiShownState.EXITED || view.state != OrigamiMachineState.EXITED) return null
    if (view.exitReason == OrigamiExitReason.GUEST_POWERED_OFF || view.exitReason == OrigamiExitReason.HOST_STOPPED) return null
    if (view.exitReason == null && view.reason.isBlank()) return null
    return OrigamiCard(
        origamiStateLabel(OrigamiShownState.EXITED).word,
        view.reason,
        listOf(OrigamiCardAction(OrigamiActionKind.TRY_AGAIN, origamiUiString(OrigamiUiString.START_AGAIN))),
        view.exitDetail ?: view.lastError,
    )
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun MachineCardNotice(
    key: String,
    card: OrigamiCard,
    onAction: (String, String) -> Unit,
    onFailureFix: (String, OrigamiActionKind) -> Unit,
    onStart: (String) -> Unit,
    onSerial: (String) -> Unit,
    onUpgradeMachine: ((String) -> Unit)?,
    onReconnectMachine: ((String) -> Unit)?,
) {
    var expanded by remember(key, card) { mutableStateOf(false) }
    val clipboard = LocalContext.current.getSystemService(ClipboardManager::class.java)
    Card(Modifier.fillMaxWidth().testTag("machine-state-card")) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            if (card.title.isNotBlank()) Text(card.title, style = MaterialTheme.typography.headlineSmall)
            if (card.body.isNotBlank()) Text(card.body, style = MaterialTheme.typography.bodyMedium)
            FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                card.actions.forEachIndexed { index, action ->
                    val invoke: () -> Unit = {
                        when (action.kind) {
                            OrigamiActionKind.RECONNECT -> onReconnectMachine?.invoke(key)
                            OrigamiActionKind.UPGRADE -> onUpgradeMachine?.invoke(key)
                            OrigamiActionKind.TRY_AGAIN -> onStart(key)
                            OrigamiActionKind.POWER_OFF -> onAction(key, SessionService.ACTION_STOP)
                            OrigamiActionKind.RESUME -> onAction(key, SessionService.ACTION_RESUME)
                            OrigamiActionKind.OPEN_CONSOLE -> onSerial(key)
                            OrigamiActionKind.OPEN_SETTINGS,
                            OrigamiActionKind.CHOOSE_FIRMWARE,
                            OrigamiActionKind.CHOOSE_DISK -> onFailureFix(key, action.kind)
                            OrigamiActionKind.SHOW_IN_FOLDER ->
                                error("Android machine cards cannot open a file manager")
                        }
                    }
                    if (index == 0) Button(onClick = invoke) { Text(action.label) }
                    else FilledTonalButton(onClick = invoke) { Text(action.label) }
                }
                if (!card.details.isNullOrBlank()) {
                    TextButton(onClick = { expanded = !expanded }) {
                        Text(origamiUiString(if (expanded) OrigamiUiString.DONE else OrigamiUiString.SHOW_DETAILS))
                    }
                }
            }
            if (expanded) card.details?.let { details ->
                Text(details, style = MaterialTheme.typography.bodyMedium, fontFamily = FontFamily.Monospace)
                TextButton(onClick = { clipboard.setPrimaryClip(ClipData.newPlainText(card.title, details)) }) {
                    Text(origamiUiString(OrigamiUiString.COPY))
                }
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun MachineFailureNotice(key: String, card: OrigamiCard, startEnabled: Boolean, onAction: (OrigamiActionKind) -> Unit) {
    var expanded by remember(key, card) { mutableStateOf(false) }
    val clipboard = LocalContext.current.getSystemService(ClipboardManager::class.java)
    Card(Modifier.fillMaxWidth()) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(card.title, style = MaterialTheme.typography.headlineSmall)
            if (card.body.isNotBlank()) Text(card.body, style = MaterialTheme.typography.bodyMedium)
            FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                card.actions.forEachIndexed { index, action ->
                    val enabled = action.kind != OrigamiActionKind.TRY_AGAIN || startEnabled
                    if (index == 0) {
                        Button(onClick = { onAction(action.kind) }, enabled = enabled) { Text(action.label) }
                    } else {
                        FilledTonalButton(onClick = { onAction(action.kind) }, enabled = enabled) { Text(action.label) }
                    }
                }
                if (!card.details.isNullOrBlank()) {
                    TextButton(onClick = { expanded = !expanded }) {
                        Text(origamiUiString(if (expanded) OrigamiUiString.DONE else OrigamiUiString.SHOW_DETAILS))
                    }
                }
            }
            if (expanded) card.details?.let { details ->
                Text(details, style = MaterialTheme.typography.bodyMedium, fontFamily = FontFamily.Monospace)
                TextButton(onClick = { clipboard.setPrimaryClip(ClipData.newPlainText(card.title, details)) }) {
                    Text(origamiUiString(OrigamiUiString.COPY))
                }
            }
        }
    }
}

@Composable
internal fun StopFailureNotice(name: String, failure: StopFailure, onForceQuit: () -> Unit) {
    val alert = origamiAlert(OrigamiAlertKind.PowerOffFailed(listOf(name)), OrigamiPlatform.ANDROID)
    Card {
        Column(Modifier.padding(16.dp)) {
            Text(alert.title, style = MaterialTheme.typography.titleMedium)
            Text(failure.message)
            TextButton(onClick = onForceQuit) { Text(origamiUiString(OrigamiUiString.FORCE_QUIT_INSTEAD)) }
        }
    }
}
