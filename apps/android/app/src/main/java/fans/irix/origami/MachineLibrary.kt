package fans.irix.origami

import android.content.ClipData
import android.content.ClipboardManager
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.FlowRowScope
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ExtendedFloatingActionButton
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.LargeTopAppBar
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedCard
import androidx.compose.material3.RadioButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.material3.VerticalDivider
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.isShiftPressed
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.input.pointer.PointerEventType
import androidx.compose.ui.input.pointer.isSecondaryPressed
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.paneTitle
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.style.TextAlign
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
import uniffi.origami_ffi.OrigamiAlertText
import uniffi.origami_ffi.OrigamiSettingsLabel
import uniffi.origami_ffi.origamiAlertText
import uniffi.origami_ffi.origamiSettingsLabel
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
    onNotifications: (() -> Unit)? = null,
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
                    onNotifications = onNotifications,
                    onSettings = onSettings,
                    onDiagnostics = onDiagnostics,
                    modifier = Modifier.then(if (expanded) Modifier.width(360.dp) else Modifier.weight(1f)),
                )
            }
            if (expanded && !hideList) VerticalDivider()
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
                            onExportMachine = onExportMachine,
                        )
                        else -> Column(Modifier.fillMaxSize().testTag("library-empty-detail").padding(24.dp),
                            horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.Center) {
                            Icon(painterResource(R.drawable.ic_desktop_windows), null, Modifier.size(64.dp),
                                tint = MaterialTheme.colorScheme.outline)
                            Spacer(Modifier.height(16.dp))
                            Text(origamiEmptyState(OrigamiEmptyKind.NONE_SELECTED).title, style = MaterialTheme.typography.titleMedium,
                                color = MaterialTheme.colorScheme.onSurfaceVariant, textAlign = TextAlign.Center)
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
    Box(Modifier.fillMaxSize().windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Top))
        .verticalScroll(rememberScrollState()).testTag("library-error"), contentAlignment = Alignment.Center) {
        Column(Modifier.padding(24.dp).widthIn(max = 480.dp), horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Icon(painterResource(R.drawable.ic_warning), null, Modifier.size(48.dp), tint = MaterialTheme.colorScheme.error)
            Text(origamiAndroidError(OrigamiAndroidError.COULD_NOT_LOAD_THE_MACHINE_LIBRARY), style = MaterialTheme.typography.headlineSmall,
                textAlign = TextAlign.Center)
            Text(message, color = MaterialTheme.colorScheme.onSurfaceVariant, textAlign = TextAlign.Center)
            onRetry?.let { retry ->
                Button(onClick = retry, enabled = !loading) { Text(origamiUiString(OrigamiUiString.CHECK_AGAIN)) }
            }
            detail?.let { detailText ->
                TextButton(onClick = { detailsOpen = !detailsOpen }) {
                    Text(origamiUiString(if (detailsOpen) OrigamiUiString.DONE else OrigamiUiString.SHOW_DETAILS))
                }
                if (detailsOpen) DetailsText(detailText) {
                    clipboard.setPrimaryClip(ClipData.newPlainText(message, detailText))
                }
            }
        }
    }
}

/** Selectable detail text in a tinted block, with Copy under it. */
@Composable
internal fun DetailsText(text: String, onCopy: () -> Unit) {
    Column(Modifier.fillMaxWidth()) {
        Surface(color = MaterialTheme.colorScheme.surfaceContainerHighest, shape = MaterialTheme.shapes.small,
            modifier = Modifier.fillMaxWidth()) {
            SelectionContainer {
                Text(text, Modifier.padding(12.dp), fontFamily = FontFamily.Monospace,
                    style = MaterialTheme.typography.bodySmall)
            }
        }
        TextButton(onClick = onCopy) {
            Icon(painterResource(R.drawable.ic_content_copy), null, Modifier.size(18.dp))
            Spacer(Modifier.width(8.dp))
            Text(origamiUiString(OrigamiUiString.COPY))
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
    onNotifications: (() -> Unit)?,
    onSettings: (String) -> Unit, onDiagnostics: (String) -> Unit, modifier: Modifier = Modifier,
) {
    val scrollBehavior = TopAppBarDefaults.exitUntilCollapsedScrollBehavior()
    var menuOpen by remember { mutableStateOf(false) }
    val moreLabel = origamiLibraryLabel(OrigamiLibraryLabel.MORE_OPTIONS)
    val listState = rememberLazyListState()
    Scaffold(
        modifier = modifier.fillMaxSize().nestedScroll(scrollBehavior.nestedScrollConnection),
        contentWindowInsets = WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal + WindowInsetsSides.Bottom),
        topBar = {
            LargeTopAppBar(
                title = { Text(origamiUiString(OrigamiUiString.MACHINES)) },
                modifier = Modifier.testTag("library-app-bar"),
                scrollBehavior = scrollBehavior,
                actions = {
                    Box {
                        TooltipIconButton(MoreIcon(), moreLabel, onClick = { menuOpen = true })
                        DropdownMenu(expanded = menuOpen, onDismissRequest = { menuOpen = false }) {
                            onImportMachine?.let { import ->
                                MenuItem(origamiLibraryLabel(OrigamiLibraryLabel.IMPORT_A_MACHINE), R.drawable.ic_download) { menuOpen = false; import() }
                            }
                            MenuItem(origamiUiString(OrigamiUiString.DIAGNOSTICS), R.drawable.ic_stethoscope) { menuOpen = false; onGlobalDiagnostics() }
                            onKeyboardShortcuts?.let { shortcuts ->
                                MenuItem(origamiUiString(OrigamiUiString.KEYBOARD_SHORTCUTS), R.drawable.ic_keyboard) { menuOpen = false; shortcuts() }
                            }
                            HorizontalDivider()
                            MenuItem(origamiUiString(OrigamiUiString.PREFERENCES), R.drawable.ic_settings) { menuOpen = false; onPreferences() }
                            MenuItem(origamiUiString(OrigamiUiString.ABOUT_ORIGAMI), R.drawable.ic_info) { menuOpen = false; onAbout() }
                        }
                    }
                },
            )
        },
        floatingActionButton = {
            if (!loading && machines.isNotEmpty()) {
                val newLabel = origamiUiString(OrigamiUiString.NEW_MACHINE)
                // The accessibility tree shows no text on the FAB label, so name the button itself.
                ExtendedFloatingActionButton(
                    onClick = onNew, modifier = Modifier.testTag("library-new-fab").semantics { contentDescription = newLabel },
                    expanded = !listState.canScrollBackward,
                    icon = { Icon(painterResource(R.drawable.ic_add), contentDescription = null) },
                    text = { Text(newLabel) },
                )
            }
        },
    ) { padding ->
        Column(Modifier.fillMaxSize().padding(padding)) {
            if (onNotifications != null) {
                OrigamiBanner(origamiAlertText(OrigamiAlertText.NOTIFICATIONS_ARE_OFF_FOR_ORIGAMI), R.drawable.ic_notifications_off,
                    Modifier.padding(horizontal = 16.dp, vertical = 4.dp),
                    actionLabel = origamiSettingsLabel(OrigamiSettingsLabel.TURN_ON), onAction = onNotifications)
            }
            if (storageWarningFreeBytes != null && onManageStorage != null) {
                StorageWarningBanner(storageWarningFreeBytes, onManageStorage, Modifier.padding(horizontal = 16.dp, vertical = 4.dp))
            }
            when {
                loading -> LibraryPlaceholder()
                machines.isEmpty() -> {
                    val empty = origamiEmptyState(OrigamiEmptyKind.NO_MACHINES)
                    Column(Modifier.weight(1f).fillMaxWidth().verticalScroll(rememberScrollState())
                        .testTag("library-empty").padding(24.dp),
                        horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.Center) {
                        IdentityCube(Modifier.size(128.dp))
                        Spacer(Modifier.height(24.dp))
                        Text(empty.title, style = MaterialTheme.typography.headlineSmall, textAlign = TextAlign.Center)
                        Spacer(Modifier.height(8.dp))
                        Text(empty.sentence, color = MaterialTheme.colorScheme.onSurfaceVariant, textAlign = TextAlign.Center)
                        Spacer(Modifier.height(24.dp))
                        Button(onClick = onNew, contentPadding = ButtonDefaults.ButtonWithIconContentPadding) {
                            Icon(painterResource(R.drawable.ic_add), null, Modifier.size(ButtonDefaults.IconSize))
                            Spacer(Modifier.width(ButtonDefaults.IconSpacing))
                            Text(empty.button ?: origamiUiString(OrigamiUiString.NEW_MACHINE))
                        }
                    }
                }
                else -> {
                    LazyColumn(Modifier.weight(1f).testTag("machine-list"), state = listState,
                        contentPadding = PaddingValues(top = 4.dp, bottom = 96.dp)) {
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
                            var rowMenuOpen by remember(machine.key) { mutableStateOf(false) }
                            Box {
                                OrigamiListItem(
                                    modifier = Modifier.padding(horizontal = 12.dp, vertical = 2.dp)
                                        .clip(MaterialTheme.shapes.large)
                                        .onKeyEvent { event ->
                                            if (event.type == KeyEventType.KeyDown &&
                                                (event.key == Key.Menu || (event.key == Key.F10 && event.isShiftPressed))) {
                                                rowMenuOpen = true
                                                true
                                            } else false
                                        }
                                        .pointerInput(machine.key) {
                                            awaitPointerEventScope {
                                                while (true) {
                                                    val event = awaitPointerEvent()
                                                    if (event.type == PointerEventType.Press && event.buttons.isSecondaryPressed) {
                                                        rowMenuOpen = true
                                                    }
                                                }
                                            }
                                        }
                                        .combinedClickable(role = Role.Button, onClick = { onSelect(machine.key) }, onLongClick = { rowMenuOpen = true })
                                        .semantics {
                                            contentDescription = listOfNotNull(row.description, if (rowStartAvailable) rowStartProblem else null)
                                                .joinToString(", ")
                                            this.selected = selected
                                        },
                                    containerColor = if (selected) MaterialTheme.colorScheme.secondaryContainer else Color.Transparent,
                                    leadingContent = {
                                        MachineArtwork(machine.product, machine.topology, hero = false, modifier = Modifier.size(48.dp))
                                    },
                                    headlineContent = {
                                        Text(machine.name, modifier = Modifier.testTag("row-name-${machine.key}"), maxLines = 1,
                                            overflow = TextOverflow.MiddleEllipsis)
                                    },
                                    supportingContent = {
                                        Column {
                                            OrigamiStatus(row.line.text, row.line.tone.statusTone())
                                            if (rowStartAvailable && rowStartProblem != null) {
                                                Text(rowStartProblem, color = MaterialTheme.colorScheme.error,
                                                    style = MaterialTheme.typography.bodySmall)
                                            }
                                        }
                                    },
                                    trailingContent = if (rowStartAvailable) ({
                                        val label = startCommand?.title.orEmpty()
                                        TooltipIconButton(
                                            painterResource(R.drawable.ic_play_arrow), label,
                                            onClick = { onStart(machine.key) },
                                            enabled = admission?.allowed != false && !admissionUnavailable &&
                                                !networkCheckUnavailable && startBlockedKey != machine.key &&
                                                machine.key !in pendingStartKeys &&
                                                (machine.key !in privateNetworkKeys || privateNetworkEnabled),
                                            modifier = Modifier.testTag("row-start-${machine.key}"),
                                        )
                                    }) else null,
                                )
                                DropdownMenu(expanded = rowMenuOpen, onDismissRequest = { rowMenuOpen = false }) {
                                    MenuItem(origamiLibraryLabel(OrigamiLibraryLabel.SHOW), null) { rowMenuOpen = false; onSelect(machine.key) }
                                    MenuItem(origamiUiString(OrigamiUiString.SETTINGS), R.drawable.ic_settings) { rowMenuOpen = false; onSettings(machine.key) }
                                    MenuItem(origamiUiString(OrigamiUiString.DIAGNOSTICS), R.drawable.ic_stethoscope) { rowMenuOpen = false; onDiagnostics(machine.key) }
                                    onExportMachine?.let { export ->
                                        MenuItem(origamiLibraryLabel(OrigamiLibraryLabel.EXPORT), R.drawable.ic_upload) { rowMenuOpen = false; export(machine.key) }
                                    }
                                    if (onDeleteMachine != null && machine.key in deleteEnabledKeys) {
                                        MenuItem(origamiUiString(OrigamiUiString.DELETE), R.drawable.ic_delete) { rowMenuOpen = false; onDeleteMachine(machine.key) }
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

/** Placeholder rows while the core lists machines; static, so nothing flashes. */
@Composable
private fun LibraryPlaceholder() {
    val label = origamiLibraryLabel(OrigamiLibraryLabel.LOADING_MACHINES)
    Column(Modifier.fillMaxWidth().padding(horizontal = 28.dp, vertical = 8.dp)
        .semantics(mergeDescendants = true) { contentDescription = label }) {
        Text(label, Modifier.padding(vertical = 8.dp), style = MaterialTheme.typography.labelLarge,
            color = MaterialTheme.colorScheme.onSurfaceVariant)
        val shade = MaterialTheme.colorScheme.surfaceContainerHighest
        repeat(3) {
            Row(Modifier.fillMaxWidth().padding(vertical = 12.dp), verticalAlignment = Alignment.CenterVertically) {
                Spacer(Modifier.size(48.dp).background(shade, MaterialTheme.shapes.medium))
                Spacer(Modifier.width(16.dp))
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Spacer(Modifier.width(160.dp).height(14.dp).background(shade, MaterialTheme.shapes.extraSmall))
                    Spacer(Modifier.width(96.dp).height(12.dp).background(shade, MaterialTheme.shapes.extraSmall))
                }
            }
        }
    }
}

@Composable
internal fun MenuItem(text: String, @androidx.annotation.DrawableRes icon: Int?, enabled: Boolean = true, onClick: () -> Unit) {
    DropdownMenuItem(
        text = { Text(text) }, onClick = onClick, enabled = enabled,
        leadingIcon = icon?.let { { Icon(painterResource(it), contentDescription = null) } },
    )
}

internal fun OrigamiTone.statusTone(): OrigamiStatusTone = when (this) {
    OrigamiTone.SUCCESS -> OrigamiStatusTone.Success
    OrigamiTone.CAUTION -> OrigamiStatusTone.Caution
    OrigamiTone.CRITICAL -> OrigamiStatusTone.Critical
    OrigamiTone.NONE -> OrigamiStatusTone.None
}

@OptIn(ExperimentalLayoutApi::class, ExperimentalMaterial3Api::class)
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
    onExportMachine: ((String) -> Unit)?,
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
    val scrollBehavior = TopAppBarDefaults.pinnedScrollBehavior()
    val paneLabel = origamiLibraryLabel(OrigamiLibraryLabel.MACHINE_DETAILS)
    Scaffold(
        modifier = Modifier.fillMaxSize().nestedScroll(scrollBehavior.nestedScrollConnection)
            .semantics { paneTitle = paneLabel }.testTag("machine-details"),
        contentWindowInsets = WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal + WindowInsetsSides.Bottom),
        topBar = {
            OrigamiTopBar(
                title = machine.name,
                subtitle = row.word.takeIf { failure?.title != it },
                navigation = if (expanded) null else TopBarNavigation.BACK,
                onNavigate = onBack,
                scrollBehavior = scrollBehavior,
                actions = {
                    TooltipIconButton(painterResource(R.drawable.ic_settings), origamiUiString(OrigamiUiString.SETTINGS),
                        onClick = { onSettings(machine.key) })
                    var moreOpen by remember(machine.key) { mutableStateOf(false) }
                    Box {
                        TooltipIconButton(MoreIcon(), origamiUiString(OrigamiUiString.MORE), onClick = { moreOpen = true })
                        DropdownMenu(expanded = moreOpen, onDismissRequest = { moreOpen = false }) {
                            MenuItem(origamiUiString(OrigamiUiString.DIAGNOSTICS), R.drawable.ic_stethoscope) {
                                moreOpen = false
                                onDiagnostics(machine.key)
                            }
                            onExportMachine?.let { export ->
                                MenuItem(origamiLibraryLabel(OrigamiLibraryLabel.EXPORT), R.drawable.ic_upload) {
                                    moreOpen = false
                                    export(machine.key)
                                }
                            }
                            if (onDeleteMachine != null && machine.key in deleteEnabledKeys) {
                                MenuItem(origamiUiString(OrigamiUiString.DELETE), R.drawable.ic_delete) {
                                    moreOpen = false
                                    onDeleteMachine(machine.key)
                                }
                            }
                        }
                    }
                },
            )
        },
    ) { padding ->
        Column(Modifier.fillMaxSize().padding(padding).verticalScroll(rememberScrollState())
            .padding(horizontal = 16.dp, vertical = 8.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp)) {
            Surface(Modifier.fillMaxWidth(), shape = MaterialTheme.shapes.extraLarge,
                color = MaterialTheme.colorScheme.surfaceContainerLow) {
                Box(Modifier.padding(vertical = 16.dp), contentAlignment = Alignment.Center) {
                    MachineArtwork(machine.product, machine.topology, hero = true, modifier = Modifier.width(240.dp).height(180.dp))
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
                                modifier = Modifier.fillMaxWidth().heightIn(min = 48.dp).testTag("machine-start-${machine.key}"),
                                contentPadding = ButtonDefaults.ButtonWithIconContentPadding,
                                enabled = startEnabled) {
                                Icon(painterResource(R.drawable.ic_play_arrow), null, Modifier.size(ButtonDefaults.IconSize))
                                Spacer(Modifier.width(ButtonDefaults.IconSpacing))
                                Text(origamiUiString(OrigamiUiString.START))
                            }
                        } else {
                            MachineFailureNotice(machine.key, failure, startEnabled) { action ->
                                if (action == OrigamiActionKind.TRY_AGAIN) onStart(machine.key)
                                else onFailureFix(machine.key, action)
                            }
                        }
                        startProblem?.let {
                            Text(it, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodyMedium,
                                modifier = Modifier.align(if (expanded) Alignment.Start else Alignment.CenterHorizontally),
                                textAlign = if (expanded) TextAlign.Start else TextAlign.Center)
                        }
                    }
                    if (machine.cards.isNotEmpty()) SummaryCards(machine, expanded)
                    if (canConfigure) {
                        NetworkChoices(machine.key, network, networkModes, privateNetworkEnabled, onNetwork, onNetworkRetry)
                        removableMedia(machine)
                    }
                }
                OrigamiMachineState.RUNNING, OrigamiMachineState.PAUSED -> {
                    val paused = machine.state == OrigamiMachineState.PAUSED
                    FlowRow(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        if (machine.hasDisplay || machine.key in displayKeys) {
                            IconLabelButton(origamiUiString(OrigamiUiString.SCREEN), R.drawable.ic_monitor, filled = true) { onScreen(machine.key) }
                        }
                        IconLabelButton(origamiUiString(OrigamiUiString.CONSOLE), R.drawable.ic_terminal, filled = false) { onSerial(machine.key) }
                    }
                    OutlinedCard(Modifier.fillMaxWidth()) {
                        FlowRow(Modifier.padding(8.dp), horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                            TextButton(onClick = { onAction(machine.key, if (paused) SessionService.ACTION_RESUME else SessionService.ACTION_PAUSE) }) {
                                Icon(painterResource(if (paused) R.drawable.ic_play_arrow else R.drawable.ic_pause), null, Modifier.size(ButtonDefaults.IconSize))
                                Spacer(Modifier.width(ButtonDefaults.IconSpacing))
                                Text(origamiUiString(if (paused) OrigamiUiString.RESUME else OrigamiUiString.PAUSE))
                            }
                            TextButton(onClick = { onAction(machine.key, SessionService.ACTION_RESET) }) {
                                Icon(painterResource(R.drawable.ic_restart_alt), null, Modifier.size(ButtonDefaults.IconSize))
                                Spacer(Modifier.width(ButtonDefaults.IconSpacing))
                                Text(origamiUiString(OrigamiUiString.RESET))
                            }
                            TextButton(onClick = { onAction(machine.key, SessionService.ACTION_STOP) },
                                colors = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.error)) {
                                Icon(painterResource(R.drawable.ic_power_settings_new), null, Modifier.size(ButtonDefaults.IconSize))
                                Spacer(Modifier.width(ButtonDefaults.IconSpacing))
                                Text(origamiUiString(OrigamiUiString.POWER_OFF))
                            }
                        }
                    }
                    if (machine.cards.isNotEmpty()) SummaryCards(machine, expanded)
                }
                OrigamiMachineState.STARTING -> Row(verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(16.dp)) {
                    CircularProgressIndicator(Modifier.size(24.dp), strokeWidth = 3.dp)
                    Text(origamiUiString(OrigamiUiString.STARTING_UP_THE_SYSTEM))
                }
                else -> Text(row.line.text)
            }
            Spacer(Modifier.height(8.dp))
        }
    }
}

@Composable
private fun IconLabelButton(label: String, @androidx.annotation.DrawableRes icon: Int, filled: Boolean, onClick: () -> Unit) {
    val content: @Composable RowScope.() -> Unit = {
        Icon(painterResource(icon), null, Modifier.size(ButtonDefaults.IconSize))
        Spacer(Modifier.width(ButtonDefaults.IconSpacing))
        Text(label)
    }
    if (filled) Button(onClick = onClick, contentPadding = ButtonDefaults.ButtonWithIconContentPadding, content = content)
    else FilledTonalButton(onClick = onClick, contentPadding = ButtonDefaults.ButtonWithIconContentPadding, content = content)
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun SummaryCards(machine: OrigamiMachineSummary, expanded: Boolean) {
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val minCardWidth = (140.dp * LocalDensity.current.fontScale.coerceAtLeast(1f)).coerceAtMost(maxWidth)
        FlowRow(
            Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(12.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
            maxItemsInEachRow = if (expanded) 4 else 2,
        ) {
            machine.cards.forEach { card ->
                Card(Modifier.weight(1f).widthIn(min = minCardWidth),
                    colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceContainerHigh)) {
                    Column(Modifier.padding(16.dp).semantics(mergeDescendants = true) {}) {
                        Text(card.title, style = MaterialTheme.typography.labelMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant)
                        Text(card.value, style = MaterialTheme.typography.titleMedium)
                    }
                }
            }
        }
    }
}

@Composable
private fun NetworkChoices(
    key: String, network: NetworkSetting?, networkModes: List<OrigamiNetworkChoice>, privateNetworkEnabled: Boolean,
    onNetwork: (String, OrigamiNetworkMode) -> Unit, onNetworkRetry: (String) -> Unit,
) {
    Column {
        Text(origamiUiString(OrigamiUiString.NETWORK), style = MaterialTheme.typography.titleMedium,
            modifier = Modifier.padding(bottom = 8.dp).semantics { heading() })
        val pending = network?.pending != false
        Card(Modifier.fillMaxWidth().selectableGroup(),
            colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceContainerLow)) {
            networkModes.forEach { choice ->
                val selected = network?.mode == choice.mode
                val enabled = !pending && when (choice.mode) {
                    OrigamiNetworkMode.USER -> network?.outboundAvailable == true
                    OrigamiNetworkMode.PRIVATE -> privateNetworkEnabled
                    else -> true
                }
                OrigamiListItem(
                    modifier = Modifier.selectable(selected = selected, enabled = enabled,
                        role = Role.RadioButton, onClick = { onNetwork(key, choice.mode) }),
                    leadingContent = { RadioButton(selected = selected, onClick = null, enabled = enabled) },
                    headlineContent = { Text(choice.label) },
                    supportingContent = { Text(choice.detail) },
                )
            }
            if (pending) {
                LinearProgressIndicator(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp))
                Text(origamiLibraryLabel(OrigamiLibraryLabel.LOADING_NETWORK_SETTINGS),
                    Modifier.padding(start = 16.dp, end = 16.dp, bottom = 12.dp),
                    style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
        }
        network?.error?.let { problem ->
            val message = when (problem) {
                NetworkProblem.OutboundUnavailable -> origamiAndroidError(OrigamiAndroidError.OUTBOUND_NETWORKING_IS_UNAVAILABLE_FOR_THIS_MACHINE)
                NetworkProblem.InvalidMode -> origamiLibraryLabel(OrigamiLibraryLabel.CHOOSE_A_NETWORK_MODE)
                NetworkProblem.Load -> origamiAndroidError(OrigamiAndroidError.COULD_NOT_LOAD_NETWORK_SETTINGS)
                NetworkProblem.Save -> origamiAndroidError(OrigamiAndroidError.COULD_NOT_SAVE_NETWORK_SETTINGS)
                is NetworkProblem.Core -> problem.message
            }
            Row(Modifier.padding(top = 8.dp), verticalAlignment = Alignment.CenterVertically) {
                Text(message, Modifier.weight(1f), color = MaterialTheme.colorScheme.error)
                TextButton(onClick = { onNetworkRetry(key) }) { Text(origamiUiString(OrigamiUiString.CHECK_AGAIN)) }
            }
        }
    }
}

/** A card for a condition the user should act on: icon, title, body, actions and folded details. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun NoticeCard(
    title: String?,
    body: List<String>,
    modifier: Modifier = Modifier,
    critical: Boolean = true,
    details: String? = null,
    detailsKey: Any? = null,
    onCopyDetails: ((String) -> Unit)? = null,
    actions: @Composable FlowRowScope.() -> Unit = {},
) {
    var open by remember(detailsKey, details) { mutableStateOf(false) }
    val colors = MaterialTheme.colorScheme
    Card(modifier.fillMaxWidth(), colors = CardDefaults.cardColors(containerColor = colors.surfaceContainerHigh)) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Icon(painterResource(R.drawable.ic_warning), null, Modifier.size(24.dp),
                tint = if (critical) colors.error else OrigamiThemeColors.status.caution)
            if (!title.isNullOrBlank()) Text(title, style = MaterialTheme.typography.titleMedium)
            body.filter { it.isNotBlank() }.forEach {
                Text(it, style = MaterialTheme.typography.bodyMedium, color = colors.onSurfaceVariant)
            }
            FlowRow(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                actions()
                if (!details.isNullOrBlank()) {
                    TextButton(onClick = { open = !open }) {
                        Text(origamiUiString(if (open) OrigamiUiString.DONE else OrigamiUiString.SHOW_DETAILS))
                    }
                }
            }
            if (open && details != null) DetailsText(details) { onCopyDetails?.invoke(details) }
        }
    }
}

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
    val clipboard = LocalContext.current.getSystemService(ClipboardManager::class.java)
    NoticeCard(
        title = if (lowMemory) origamiStoppedByAndroid(name) else stateWord,
        body = if (lowMemory) listOf(origamiAndroidClosedOrigami(name), origamiCloseOtherApps(name)) else emptyList(),
        modifier = Modifier.testTag("machine-interruption-card"),
        details = details, detailsKey = name to notice,
        onCopyDetails = { clipboard.setPrimaryClip(ClipData.newPlainText(name, it)) },
    ) {
        Button(onClick = onStart, enabled = startEnabled) { Text(origamiUiString(OrigamiUiString.START_AGAIN)) }
    }
}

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
    val clipboard = LocalContext.current.getSystemService(ClipboardManager::class.java)
    NoticeCard(card.title, listOf(card.body), Modifier.testTag("machine-state-card"), critical = false,
        details = card.details, detailsKey = key to card,
        onCopyDetails = { clipboard.setPrimaryClip(ClipData.newPlainText(card.title, it)) }) {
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
            else OutlinedButton(onClick = invoke) { Text(action.label) }
        }
    }
}

@Composable
private fun MachineFailureNotice(key: String, card: OrigamiCard, startEnabled: Boolean, onAction: (OrigamiActionKind) -> Unit) {
    val clipboard = LocalContext.current.getSystemService(ClipboardManager::class.java)
    NoticeCard(card.title, listOf(card.body), details = card.details, detailsKey = key to card,
        onCopyDetails = { clipboard.setPrimaryClip(ClipData.newPlainText(card.title, it)) }) {
        card.actions.forEachIndexed { index, action ->
            val enabled = action.kind != OrigamiActionKind.TRY_AGAIN || startEnabled
            if (index == 0) {
                Button(onClick = { onAction(action.kind) }, enabled = enabled) { Text(action.label) }
            } else {
                OutlinedButton(onClick = { onAction(action.kind) }, enabled = enabled) { Text(action.label) }
            }
        }
    }
}

@Composable
internal fun StopFailureNotice(name: String, failure: StopFailure, onForceQuit: () -> Unit) {
    val alert = origamiAlert(OrigamiAlertKind.PowerOffFailed(listOf(name)), OrigamiPlatform.ANDROID)
    NoticeCard(alert.title, listOf(failure.message)) {
        TextButton(onClick = onForceQuit, colors = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.error)) {
            Text(origamiUiString(OrigamiUiString.FORCE_QUIT_INSTEAD))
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
