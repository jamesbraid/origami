package fans.irix.origami

import androidx.annotation.DrawableRes
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.ArrowDropDown
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.NavigationDrawerItem
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.rememberVectorPainter
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.DpOffset
import androidx.compose.ui.unit.dp
import uniffi.origami_ffi.OrigamiAlertKind
import uniffi.origami_ffi.OrigamiBootConsole
import uniffi.origami_ffi.OrigamiChange
import uniffi.origami_ffi.OrigamiMemoryChoice
import uniffi.origami_ffi.OrigamiDriveRow
import uniffi.origami_ffi.OrigamiEngineRow
import uniffi.origami_ffi.OrigamiEmptyKind
import uniffi.origami_ffi.OrigamiMachineSettings
import uniffi.origami_ffi.OrigamiModuleAction
import uniffi.origami_ffi.OrigamiModulePane
import uniffi.origami_ffi.OrigamiNetworkChoice
import uniffi.origami_ffi.OrigamiNetworkMode
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiEmptyState
import uniffi.origami_ffi.origamiUiString
import uniffi.origami_ffi.origamiCheckShareName
import uniffi.origami_ffi.origamiSuggestShareName
import uniffi.origami_ffi.OrigamiAndroidError
import uniffi.origami_ffi.OrigamiSettingsLabel
import uniffi.origami_ffi.origamiAndroidError
import uniffi.origami_ffi.origamiSettingsLabel
import uniffi.origami_ffi.origamiMib
import uniffi.origami_ffi.origamiPortForwardSummary

internal data class AndroidSettingsAccess(val locked: Boolean, val busy: Boolean) {
    val hardware get() = !locked && live
    val live get() = !busy
}

/** The engines to choose from, with why each one that cannot run the machine cannot. */
internal fun engineChoices(engines: List<OrigamiEngineRow>) = engines.map { engine ->
    SettingOption(engine.id, engine.name, engine.selectable, engine.notes.joinToString("\n").ifEmpty { null })
}

private enum class MachineSettingsPane {
    GENERAL, PROCESSOR, MODULES, GRAPHICS, DRIVES, NETWORK, SHARES, STARTUP, INPUT;

    fun label(): String = when (this) {
        GENERAL -> settingText(OrigamiUiString.GENERAL)
        PROCESSOR -> settingText(OrigamiUiString.PROCESSOR_AND_MEMORY)
        MODULES -> settingText(OrigamiUiString.MODULES)
        GRAPHICS -> settingText(OrigamiUiString.GRAPHICS)
        DRIVES -> settingText(OrigamiUiString.DRIVES)
        NETWORK -> origamiUiString(OrigamiUiString.NETWORK)
        SHARES -> origamiUiString(OrigamiUiString.SHARED_FOLDERS)
        STARTUP -> settingText(OrigamiUiString.STARTUP_FIRMWARE)
        INPUT -> settingText(OrigamiUiString.INPUT)
    }

    fun icon(): Int = when (this) {
        GENERAL -> R.drawable.ic_info
        PROCESSOR -> R.drawable.ic_memory
        MODULES -> R.drawable.ic_storage
        GRAPHICS -> R.drawable.ic_desktop_windows
        DRIVES -> R.drawable.ic_hard_drive
        NETWORK -> R.drawable.ic_lan
        SHARES -> R.drawable.ic_folder_shared
        STARTUP -> R.drawable.ic_power_settings_new
        INPUT -> R.drawable.ic_keyboard
    }
}

@Composable
internal fun AndroidMachineSettings(
    name: String,
    model: String,
    settings: OrigamiMachineSettings,
    locked: Boolean,
    busy: Boolean,
    expanded: Boolean,
    networkModes: List<OrigamiNetworkChoice>,
    bootConsole: OrigamiBootConsole?,
    onChange: (OrigamiChange) -> Unit,
    onNetwork: (OrigamiNetworkMode) -> Unit,
    onPowerOff: () -> Unit,
    onBack: () -> Unit,
    onAddDisk: (() -> Unit)? = null,
    onInsertCd: (() -> Unit)? = null,
    onChangeCd: ((String) -> Unit)? = null,
    onEjectCd: ((String) -> Unit)? = null,
    onDetachCd: ((String) -> Unit)? = null,
    touchMode: AndroidTouchMode? = null,
    onTouchMode: ((AndroidTouchMode?) -> Unit)? = null,
    mouseMode: AndroidMouseMode? = null,
    onMouseMode: ((AndroidMouseMode?) -> Unit)? = null,
    onAllowLocalNetwork: (() -> Unit)? = null,
    localNetworkAvailable: Boolean = true,
    onShareFolder: ((String) -> Unit)? = null,
    memoryChoices: List<OrigamiMemoryChoice> = emptyList(),
    driveRows: List<OrigamiDriveRow> = emptyList(),
    canPowerOff: Boolean = locked,
    initialPane: Int? = null,
    engine: String? = null,
    engines: List<OrigamiEngineRow> = emptyList(),
    enginesProblem: String? = null,
    onEngine: (String) -> Unit = {},
    onStartWithStandIns: (OrigamiEngineRow) -> Unit = {},
    onFoldAndMove: (OrigamiEngineRow) -> Unit = {},
    modules: OrigamiModulePane? = null,
    modulesProblem: String? = null,
    onModules: (OrigamiModuleAction) -> Unit = {},
) {
    val panes = MachineSettingsPane.entries.filter { it != MachineSettingsPane.MODULES || modules != null || modulesProblem != null }
    val access = AndroidSettingsAccess(locked, busy)
    var standIns by remember(name, engines) { mutableStateOf<OrigamiEngineRow?>(null) }
    var fold by remember(name, engines) { mutableStateOf<OrigamiEngineRow?>(null) }
    var detach by rememberSaveable(name) { mutableStateOf<String?>(null) }
    var addShare by rememberSaveable(name) { mutableStateOf(false) }
    LaunchedEffect(access.hardware) {
        if (!access.hardware) {
            detach = null
            addShare = false
        }
    }

    SettingsScaffold(
        title = settingText(OrigamiUiString.SETTINGS),
        subtitle = name,
        expanded = expanded,
        choices = panes.map { it.label() },
        icons = panes.map { it.icon() },
        onBack = onBack,
        initialPane = initialPane,
        banner = {
            if (locked) {
                OrigamiBanner(
                    settingText(OrigamiUiString.POWER_OFF_TO_CHANGE_HARDWARE_SETTINGS), R.drawable.ic_info,
                    Modifier.padding(horizontal = 16.dp, vertical = 8.dp),
                    actionLabel = if (canPowerOff) settingText(OrigamiUiString.POWER_OFF) else null,
                    onAction = onPowerOff,
                )
            }
        },
    ) { index ->
        when (panes[index]) {
            MachineSettingsPane.GENERAL -> {
                SettingValue(settingText(OrigamiUiString.NAME), name)
                SettingValue(settingText(OrigamiUiString.MODEL), model)
                SettingValue(settingText(OrigamiUiString.NODES), settings.nodes.toString())
                SettingValue(settingText(OrigamiUiString.MEMORY_PER_NODE), origamiMib(settings.memoryPerNodeMib))
                engine?.let {
                    if (engines.isEmpty()) SettingValue(settingText(OrigamiUiString.ENGINE), it)
                    else SettingChoice(settingText(OrigamiUiString.ENGINE), it, engineChoices(engines), access.hardware, onEngine)
                }
                enginesProblem?.let { Refusal(it) }
                engines.filter { it.standIns.isNotEmpty() }.forEach { needs ->
                    SettingValue(needs.name, needs.notes.joinToString("\n"), trailing = {
                        TextButton(onClick = { standIns = needs }, enabled = access.hardware) {
                            Text(settingText(OrigamiUiString.START_WITH_STAND_INS))
                        }
                    })
                }
                engines.filter { it.drives.isNotEmpty() }.forEach { needs ->
                    SettingValue(needs.name, trailing = {
                        TextButton(onClick = { fold = needs }, enabled = access.hardware) {
                            Text(settingText(OrigamiUiString.COPY_THE_DISKS_AND_MOVE))
                        }
                    })
                }
            }
            MachineSettingsPane.PROCESSOR -> {
                SettingValue(settingText(OrigamiUiString.PROCESSOR), settings.processorPart.ifBlank { settings.processor })
                SettingChoice(
                    settingText(OrigamiUiString.PROCESSORS_PER_NODE), settings.cpusPerNode.toString(),
                    settings.cpusPerNodeAllowed.map { SettingOption(it, it.toString()) }, access.hardware,
                ) { onChange(OrigamiChange.SetProcessor(it)) }
                SettingChoice(
                    settingText(OrigamiUiString.MEMORY_PER_NODE), origamiMib(settings.memoryPerNodeMib),
                    settings.memoryAllowedMib.map {
                        val admission = memoryChoices.firstOrNull { option -> option.mib == it }
                        SettingOption(
                            it,
                            origamiMib(it),
                            admission?.allowed ?: memoryChoices.isEmpty(),
                            admission?.problem ?: if (memoryChoices.isNotEmpty()) origamiAndroidError(OrigamiAndroidError.ORIGAMI_COULDNT_CHECK_THE_MEMORY_AVAILABLE) else null,
                        )
                    }, access.hardware,
                ) { onChange(OrigamiChange.SetMemory(it)) }
                memoryChoices.firstOrNull { it.mib == settings.memoryPerNodeMib && !it.allowed }
                    ?.problem?.let { problem ->
                        Text(problem, Modifier.padding(horizontal = 16.dp), color = MaterialTheme.colorScheme.error)
                    }
            }
            MachineSettingsPane.MODULES -> {
                modulesProblem?.let { Refusal(it) }
                modules?.let { ModulesPane(it, access.hardware, onModules) }
            }
            MachineSettingsPane.GRAPHICS -> {
                settings.hostGpu?.let { on ->
                    PreferenceSwitch(
                        settingText(OrigamiUiString.GPU_ACCELERATED_GRAPHICS), on,
                        detail = settingText(OrigamiUiString.DRAWS_THIS_MACHINES_GRAPHICS_ON_YOUR_GPU), enabled = access.hardware,
                    ) { onChange(OrigamiChange.SetHostGpu(it)) }
                }
                if (settings.pipes.isEmpty()) SettingValue(origamiSettingsLabel(OrigamiSettingsLabel.NO_GRAPHICS_CONFIGURED))
                settings.pipes.forEach { SettingValue(it.product, it.family) }
            }
            MachineSettingsPane.DRIVES -> {
                if (settings.drives.isEmpty()) SettingValue(origamiSettingsLabel(OrigamiSettingsLabel.NO_DRIVES_ATTACHED))
                settings.drives.forEach { drive ->
                    val row = driveRows.firstOrNull { it.name == drive.name }
                    SettingValue(
                        row?.title ?: drive.name, row?.caption ?: drive.image.substringAfterLast('/').ifBlank { null },
                        icon = if (drive.kind == "cdrom") R.drawable.ic_album else R.drawable.ic_hard_drive)
                    SettingActions {
                        if (drive.kind == "cdrom") {
                            if (onChangeCd != null) {
                                TextButton(onClick = { onChangeCd(drive.name) }, enabled = access.live) {
                                    Text(settingText(OrigamiUiString.CHANGE_CD))
                                }
                            }
                            if (onEjectCd != null && drive.image.isNotBlank()) {
                                TextButton(onClick = { onEjectCd(drive.name) }, enabled = access.live) {
                                    Text(settingText(OrigamiUiString.EJECT))
                                }
                            }
                        }
                        TextButton(onClick = { detach = drive.name }, enabled = access.hardware) {
                            Text(settingText(OrigamiUiString.DETACH))
                        }
                    }
                }
                SettingActions(outlined = true) {
                    if (onAddDisk != null && settings.diskTarget != null) {
                        OutlinedButton(onClick = onAddDisk, enabled = access.hardware) {
                            ButtonIcon(R.drawable.ic_add)
                            Text(settingText(OrigamiUiString.ADD_A_DISK_IMAGE))
                        }
                    }
                    if (onInsertCd != null && settings.cdTarget != null) {
                        OutlinedButton(onClick = onInsertCd, enabled = access.hardware) {
                            ButtonIcon(R.drawable.ic_album)
                            Text(settingText(OrigamiUiString.INSERT_A_CD_IMAGE))
                        }
                    }
                }
            }
            MachineSettingsPane.NETWORK -> {
                val modes = networkModes
                SettingChoice(
                    settingText(OrigamiUiString.MODE),
                    modes.firstOrNull { it.mode == settings.network.mode }?.label.orEmpty(),
                    modes.map { SettingOption(it.mode, it.label, detail = it.detail) },
                    access.hardware, onNetwork,
                )
                if (!localNetworkAvailable && onAllowLocalNetwork != null && settings.network.mode == OrigamiNetworkMode.USER) {
                    OrigamiBanner(origamiSettingsLabel(OrigamiSettingsLabel.LOCAL_NETWORK_ACCESS_IS_OFF_IRIX), R.drawable.ic_lan,
                        Modifier.padding(horizontal = 16.dp, vertical = 8.dp),
                        actionLabel = origamiSettingsLabel(OrigamiSettingsLabel.ALLOW), onAction = onAllowLocalNetwork)
                }
                settings.network.mac?.let { CopyableSetting(settingText(OrigamiUiString.ETHERNET_ADDRESS), it) }
                if (settings.forwards.isNotEmpty()) {
                    SectionHeader(settingText(OrigamiUiString.PORT_FORWARDS))
                    settings.forwards.forEach { forward ->
                        SettingValue(forward.name, origamiPortForwardSummary(forward.protocol, forward.hostPort, forward.guestPort),
                            trailing = {
                                TextButton(onClick = { onChange(OrigamiChange.RemoveForward(forward.name)) }, enabled = access.hardware) {
                                    Text(settingText(OrigamiUiString.REMOVE))
                                }
                            })
                    }
                }
            }
            MachineSettingsPane.SHARES -> {
                if (settings.shares.isEmpty()) SettingValue(origamiEmptyState(OrigamiEmptyKind.NO_SHARED_FOLDERS).title)
                SettingNote(origamiSettingsLabel(OrigamiSettingsLabel.OPEN_ORIGAMI_IN_FILES_TO_ADD))
                settings.shares.forEach { share ->
                    SettingValue(share.name, share.mountProblem, icon = R.drawable.ic_folder_shared)
                    if (share.mountLines.isNotEmpty()) CopyableSetting(settingText(OrigamiUiString.RUN_THESE_AS_ROOT_IN), share.mountLines.joinToString("\n"), monospace = true)
                    SettingActions {
                        TextButton(onClick = { onChange(OrigamiChange.RemoveShare(share.name)) }, enabled = access.hardware) {
                            Text(settingText(OrigamiUiString.STOP_SHARING))
                        }
                    }
                }
                if (onShareFolder != null) {
                    SettingActions(outlined = true) {
                        OutlinedButton(onClick = { addShare = true }, enabled = access.hardware) {
                            ButtonIcon(R.drawable.ic_add)
                            Text(settingText(OrigamiUiString.SHARE_A_FOLDER))
                        }
                    }
                }
            }
            MachineSettingsPane.STARTUP -> {
                bootConsole?.let {
                    val label = if (it == OrigamiBootConsole.SCREEN) OrigamiUiString.SCREEN else OrigamiUiString.CONSOLE
                    SettingValue(settingText(OrigamiUiString.STARTUP_MESSAGES_ON), settingText(label))
                }
                SettingChoice(
                    settingText(OrigamiUiString.CONSOLE_SERIAL_LINE),
                    settings.consolePorts.firstOrNull { it.name == settings.consolePort }?.label ?: settings.consolePort,
                    settings.consolePorts.map { SettingOption(if (it.isDefault) null else it.name, it.label) },
                    access.hardware,
                ) { onChange(OrigamiChange.SetConsole(it)) }
            }
            MachineSettingsPane.INPUT -> {
                val default = origamiSettingsLabel(OrigamiSettingsLabel.DEFAULT)
                SettingChoice(
                    origamiSettingsLabel(OrigamiSettingsLabel.TOUCH), touchMode?.label() ?: default,
                    listOf(SettingOption<AndroidTouchMode?>(null, default)) +
                        AndroidTouchMode.entries.map { SettingOption<AndroidTouchMode?>(it, it.label()) },
                    access.live && onTouchMode != null,
                ) { onTouchMode?.invoke(it) }
                SettingChoice(
                    origamiUiString(OrigamiUiString.POINTER), mouseMode?.label() ?: default,
                    listOf(SettingOption<AndroidMouseMode?>(null, default)) +
                        AndroidMouseMode.entries.map { SettingOption<AndroidMouseMode?>(it, it.label()) },
                    access.live && onMouseMode != null,
                ) { onMouseMode?.invoke(it) }
            }
        }
    }

    if (addShare && access.hardware && onShareFolder != null) {
        ShareFolderDialog(onClose = { addShare = false }) { shareName ->
            addShare = false
            onShareFolder(shareName)
        }
    }
    standIns?.takeIf { access.hardware }?.let { needs ->
        CoreAlertDialog(OrigamiAlertKind.StandIns(needs.name, needs.standIns.map { it.title }, !needs.current), onDismiss = { standIns = null }, onConfirm = {
            standIns = null
            onStartWithStandIns(needs)
        })
    }
    fold?.takeIf { access.hardware }?.let { needs ->
        CoreAlertDialog(OrigamiAlertKind.FoldDrives(needs.name, needs.drives.map { it.title }), onDismiss = { fold = null }, onConfirm = {
            fold = null
            onFoldAndMove(needs)
        })
    }
    detach?.takeIf { access.hardware }?.let { drive ->
        val title = driveRows.firstOrNull { it.name == drive }?.title ?: drive
        CoreAlertDialog(OrigamiAlertKind.DetachDrive(title), onDismiss = { detach = null }, onConfirm = {
            detach = null
            if (onDetachCd != null && settings.drives.any { it.name == drive && it.kind == "cdrom" }) {
                onDetachCd(drive)
            } else {
                onChange(OrigamiChange.DetachDrive(drive))
            }
        })
    }
}

@Composable
private fun ShareFolderDialog(onClose: () -> Unit, onAdd: (String) -> Unit) {
    var name by rememberSaveable { mutableStateOf(origamiSuggestShareName("")) }
    var problem by rememberSaveable { mutableStateOf<String?>(null) }
    AlertDialog(
        onDismissRequest = onClose,
        title = { Text(settingText(OrigamiUiString.SHARE_A_FOLDER)) },
        text = {
            Column {
                OutlinedTextField(name, { name = it; problem = null }, singleLine = true,
                    label = { Text(settingText(OrigamiUiString.NAME)) }, isError = problem != null)
                problem?.let { Text(it, color = MaterialTheme.colorScheme.error) }
            }
        },
        confirmButton = {
            TextButton(onClick = {
                try {
                    origamiCheckShareName(name)
                    onAdd(name)
                } catch (failure: Exception) {
                    problem = failureText(failure, OrigamiAndroidError.COULD_NOT_USE_THAT_FOLDER_NAME)
                }
            }, enabled = name.isNotBlank()) { Text(settingText(OrigamiUiString.ADD)) }
        },
        dismissButton = { TextButton(onClick = onClose) { Text(settingText(OrigamiUiString.CANCEL)) } },
    )
}

internal fun settingText(key: OrigamiUiString) = origamiUiString(key)

@Composable
private fun CopyableSetting(label: String, value: String, monospace: Boolean = false) {
    val context = LocalContext.current
    OrigamiListItem(
        headlineContent = { Text(label) },
        supportingContent = {
            Text(value, fontFamily = if (monospace) FontFamily.Monospace else null)
        },
        trailingContent = {
            TooltipIconButton(painterResource(R.drawable.ic_content_copy), settingText(OrigamiUiString.COPY), onClick = {
                context.getSystemService(android.content.ClipboardManager::class.java)
                    .setPrimaryClip(android.content.ClipData.newPlainText(label, value))
            })
        },
        )
}

/** A row of actions under the setting they act on; text buttons' own 12 dp inset lines them up with the list's text. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun SettingActions(outlined: Boolean = false, content: @Composable () -> Unit) {
    FlowRow(Modifier.fillMaxWidth().padding(start = if (outlined) 16.dp else 4.dp, end = 16.dp, top = if (outlined) 8.dp else 0.dp, bottom = 4.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) { content() }
}

@Composable
internal fun ButtonIcon(@DrawableRes icon: Int) {
    Icon(painterResource(icon), null, Modifier.size(ButtonDefaults.IconSize))
    Spacer(Modifier.width(ButtonDefaults.IconSpacing))
}

/** Explanatory text under a group of settings. */
@Composable
internal fun SettingNote(text: String) {
    Text(text, Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp),
        style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun SettingsScaffold(
    title: String,
    subtitle: String? = null,
    expanded: Boolean,
    choices: List<String>,
    onBack: () -> Unit,
    icons: List<Int>? = null,
    initialPane: Int? = null,
    groupOnPhone: Boolean = false,
    banner: @Composable () -> Unit = {},
    pane: @Composable (Int) -> Unit,
) {
    var selection by rememberSaveable(title, subtitle) { mutableStateOf(initialPane) }
    val current = selection ?: if (expanded) 0 else null
    val back = { if (!expanded && selection != null) selection = null else onBack() }
    val backMotion = predictivePaneBack(previewLibrary = !expanded && current == null && LocalPredictiveReturnsToLibrary.current, onBack = back)
    val scrollBehavior = TopAppBarDefaults.pinnedScrollBehavior()
    Scaffold(
        modifier = Modifier.fillMaxSize().then(backMotion).nestedScroll(scrollBehavior.nestedScrollConnection),
        contentWindowInsets = WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal + WindowInsetsSides.Bottom),
        topBar = {
            OrigamiTopBar(
                title = if (expanded) title else current?.let { choices[it] } ?: title,
                subtitle = subtitle,
                navigation = TopBarNavigation.BACK,
                onNavigate = back,
                scrollBehavior = scrollBehavior,
            )
        },
    ) { padding ->
        Column(Modifier.fillMaxSize().padding(padding)) {
            banner()
            if (expanded) {
                Row(Modifier.weight(1f)) {
                    Column(Modifier.widthIn(max = 320.dp).weight(0.35f).verticalScroll(rememberScrollState())
                        .padding(horizontal = 12.dp, vertical = 4.dp).selectableGroup()) {
                        choices.forEachIndexed { index, label ->
                            NavigationDrawerItem(
                                label = { Text(label) },
                                selected = current == index,
                                onClick = { selection = index },
                                icon = icons?.getOrNull(index)?.let { { Icon(painterResource(it), null) } },
                            )
                        }
                    }
                    key(current) {
                        Column(Modifier.weight(0.65f).verticalScroll(rememberScrollState()).padding(bottom = 24.dp)) {
                            current?.let { pane(it) }
                        }
                    }
                }
            } else if (groupOnPhone) {
                Column(Modifier.weight(1f).verticalScroll(rememberScrollState()).padding(bottom = 24.dp)) {
                    if (current != null) {
                        pane(current)
                    } else {
                        choices.forEachIndexed { index, label ->
                            SectionHeader(label)
                            pane(index)
                            if (index < choices.lastIndex) HorizontalDivider(Modifier.padding(top = 8.dp))
                        }
                    }
                }
            } else {
                key(current) {
                    Column(Modifier.weight(1f).verticalScroll(rememberScrollState()).padding(bottom = 24.dp)) {
                        if (current == null) {
                            choices.forEachIndexed { index, label ->
                                OrigamiListItem(
                                    headlineContent = { Text(label) },
                                    leadingContent = icons?.getOrNull(index)?.let { { Icon(painterResource(it), null) } },
                                    trailingContent = { Icon(painterResource(R.drawable.ic_chevron_right), null) },
                                    modifier = Modifier.clickable(role = Role.Button) { selection = index },
                                )
                            }
                        } else {
                            pane(current)
                        }
                    }
                }
            }
        }
    }
}

@Composable
internal fun SettingValue(
    label: String,
    value: String? = null,
    @DrawableRes icon: Int? = null,
    trailing: (@Composable () -> Unit)? = null,
) {
    OrigamiListItem(
        headlineContent = { Text(label) },
        supportingContent = value?.let { { Text(it) } },
        leadingContent = icon?.let { { Icon(painterResource(it), null) } },
        trailingContent = trailing,
        )
}

internal data class SettingOption<T>(val value: T, val label: String, val enabled: Boolean = true, val detail: String? = null)

@Composable
internal fun <T> SettingChoice(
    label: String,
    value: String,
    options: List<SettingOption<T>>,
    enabled: Boolean,
    onSelect: (T) -> Unit,
) {
    var open by rememberSaveable(label) { mutableStateOf(false) }
    LaunchedEffect(enabled) { if (!enabled) open = false }
    Box {
        OrigamiListItem(
            headlineContent = { Text(label) },
            supportingContent = { Text(value) },
            trailingContent = { Icon(rememberVectorPainter(Icons.Filled.ArrowDropDown), null) },
            modifier = Modifier.clickable(enabled = enabled && options.isNotEmpty(), role = Role.DropdownList) { open = true }
                .alpha(if (enabled) 1f else 0.38f),
        )
        DropdownMenu(expanded = open && enabled, onDismissRequest = { open = false }, offset = DpOffset(16.dp, 0.dp)) {
            options.forEach { option ->
                DropdownMenuItem(enabled = option.enabled, text = {
                    Column(Modifier.padding(vertical = 4.dp)) {
                        Text(option.label)
                        option.detail?.let { Text(it, style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant) }
                    }
                }, trailingIcon = if (option.label == value) ({ Icon(painterResource(R.drawable.ic_check), null) }) else null,
                    onClick = {
                    open = false
                    if (option.label != value) onSelect(option.value)
                })
            }
        }
    }
}
