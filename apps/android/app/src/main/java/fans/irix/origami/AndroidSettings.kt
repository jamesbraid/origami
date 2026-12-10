package fans.irix.origami

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import uniffi.origami_ffi.OrigamiBootConsole
import uniffi.origami_ffi.OrigamiChange
import uniffi.origami_ffi.OrigamiEmptyKind
import uniffi.origami_ffi.OrigamiMachineSettings
import uniffi.origami_ffi.OrigamiNetworkChoice
import uniffi.origami_ffi.OrigamiNetworkMode
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.OrigamiAndroidMemoryAdmission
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

private enum class MachineSettingsPane {
    GENERAL, PROCESSOR, GRAPHICS, DRIVES, NETWORK, SHARES, STARTUP, INPUT;

    fun label(): String = when (this) {
        GENERAL -> settingText(OrigamiUiString.GENERAL)
        PROCESSOR -> settingText(OrigamiUiString.PROCESSOR_AND_MEMORY)
        GRAPHICS -> settingText(OrigamiUiString.GRAPHICS)
        DRIVES -> settingText(OrigamiUiString.DRIVES)
        NETWORK -> origamiUiString(OrigamiUiString.NETWORK)
        SHARES -> origamiUiString(OrigamiUiString.SHARED_FOLDERS)
        STARTUP -> settingText(OrigamiUiString.STARTUP_FIRMWARE)
        INPUT -> settingText(OrigamiUiString.INPUT)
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
    memoryAdmissions: List<OrigamiAndroidMemoryAdmission> = emptyList(),
    canPowerOff: Boolean = locked,
    initialPane: Int? = null,
) {
    val access = AndroidSettingsAccess(locked, busy)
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
        choices = MachineSettingsPane.entries.map { it.label() },
        onBack = onBack,
        initialPane = initialPane,
        banner = {
            if (locked) {
                Text(
                    settingText(OrigamiUiString.THIS_MACHINE_IS_RUNNING_HARDWARE),
                    modifier = Modifier.padding(horizontal = 16.dp),
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                if (canPowerOff) {
                    TextButton(onClick = onPowerOff, enabled = access.live) {
                        Text(settingText(OrigamiUiString.POWER_OFF))
                    }
                }
            }
        },
    ) { index ->
        when (MachineSettingsPane.entries[index]) {
            MachineSettingsPane.GENERAL -> {
                SettingValue(settingText(OrigamiUiString.NAME), name)
                SettingValue(settingText(OrigamiUiString.MODEL), model)
                SettingValue(settingText(OrigamiUiString.NODES), settings.nodes.toString())
                SettingValue(settingText(OrigamiUiString.MEMORY_PER_NODE), origamiMib(settings.memoryPerNodeMib))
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
                        val admission = memoryAdmissions.firstOrNull { option -> option.memoryPerNodeMib == it }
                        SettingOption(
                            it,
                            origamiMib(it),
                            admission?.allowed ?: memoryAdmissions.isEmpty(),
                            admission?.problem ?: if (memoryAdmissions.isNotEmpty()) origamiAndroidError(OrigamiAndroidError.ORIGAMI_COULDNT_CHECK_THE_MEMORY_AVAILABLE) else null,
                        )
                    }, access.hardware,
                ) { onChange(OrigamiChange.SetMemory(it)) }
                memoryAdmissions.firstOrNull { it.memoryPerNodeMib == settings.memoryPerNodeMib && !it.allowed }
                    ?.problem?.let { problem -> Text(problem, color = MaterialTheme.colorScheme.error) }
            }
            MachineSettingsPane.GRAPHICS -> {
                if (settings.pipes.isEmpty()) SettingValue(origamiSettingsLabel(OrigamiSettingsLabel.NO_GRAPHICS_CONFIGURED))
                settings.pipes.forEach { SettingValue(it.product, it.family) }
            }
            MachineSettingsPane.DRIVES -> {
                if (settings.drives.isEmpty()) SettingValue(origamiSettingsLabel(OrigamiSettingsLabel.NO_DRIVES_ATTACHED))
                settings.drives.forEach { drive ->
                    SettingValue(drive.name, drive.image.substringAfterLast('/').ifBlank { null })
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
                if (onAddDisk != null && settings.diskTarget != null) {
                    TextButton(onClick = onAddDisk, enabled = access.hardware) {
                        Text(settingText(OrigamiUiString.ADD_A_DISK_IMAGE))
                    }
                }
                if (onInsertCd != null && settings.cdTarget != null) {
                    TextButton(onClick = onInsertCd, enabled = access.hardware) {
                        Text(settingText(OrigamiUiString.INSERT_A_CD_IMAGE))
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
                    SettingValue(origamiSettingsLabel(OrigamiSettingsLabel.LOCAL_NETWORK_ACCESS_IS_OFF_IRIX))
                    TextButton(onClick = onAllowLocalNetwork) { Text(origamiSettingsLabel(OrigamiSettingsLabel.ALLOW)) }
                }
                settings.network.mac?.let { CopyableSetting(settingText(OrigamiUiString.ETHERNET_ADDRESS), it) }
                if (settings.forwards.isNotEmpty()) {
                    SettingValue(settingText(OrigamiUiString.PORT_FORWARDS))
                    settings.forwards.forEach { forward ->
                        SettingValue(forward.name, origamiPortForwardSummary(forward.protocol, forward.hostPort, forward.guestPort))
                        TextButton(onClick = { onChange(OrigamiChange.RemoveForward(forward.name)) }, enabled = access.hardware) {
                            Text(settingText(OrigamiUiString.REMOVE))
                        }
                    }
                }
            }
            MachineSettingsPane.SHARES -> {
                if (settings.shares.isEmpty()) SettingValue(origamiEmptyState(OrigamiEmptyKind.NO_SHARED_FOLDERS).title)
                SettingValue(origamiSettingsLabel(OrigamiSettingsLabel.OPEN_ORIGAMI_IN_FILES_TO_ADD))
                settings.shares.forEach { share ->
                    SettingValue(share.name)
                    share.mountProblem?.let { SettingValue(it) }
                    if (share.mountLines.isNotEmpty()) CopyableSetting(settingText(OrigamiUiString.RUN_THESE_AS_ROOT_IN), share.mountLines.joinToString("\n"))
                    TextButton(onClick = { onChange(OrigamiChange.RemoveShare(share.name)) }, enabled = access.hardware) {
                        Text(settingText(OrigamiUiString.STOP_SHARING))
                    }
                }
                if (onShareFolder != null) {
                    TextButton(onClick = { addShare = true }, enabled = access.hardware) {
                        Text(settingText(OrigamiUiString.SHARE_A_FOLDER))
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
    detach?.takeIf { access.hardware }?.let { drive ->
        AlertDialog(
            onDismissRequest = { detach = null },
            title = { Text(origamiSettingsLabel(OrigamiSettingsLabel.DETACH_DRIVE)) },
            text = { Text(drive) },
            confirmButton = {
                TextButton(onClick = {
                    detach = null
                    if (onDetachCd != null && settings.drives.any { it.name == drive && it.kind == "cdrom" }) {
                        onDetachCd(drive)
                    } else {
                        onChange(OrigamiChange.DetachDrive(drive))
                    }
                }) { Text(settingText(OrigamiUiString.DETACH)) }
            },
            dismissButton = { TextButton(onClick = { detach = null }) { Text(settingText(OrigamiUiString.CANCEL)) } },
        )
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
private fun CopyableSetting(label: String, value: String) {
    val context = LocalContext.current
    SettingValue(label, value)
    TextButton(onClick = {
        context.getSystemService(android.content.ClipboardManager::class.java)
            .setPrimaryClip(android.content.ClipData.newPlainText(label, value))
    }) { Text(settingText(OrigamiUiString.COPY)) }
}

@Composable
internal fun SettingsScaffold(
    title: String,
    subtitle: String? = null,
    expanded: Boolean,
    choices: List<String>,
    onBack: () -> Unit,
    initialPane: Int? = null,
    groupOnPhone: Boolean = false,
    banner: @Composable () -> Unit = {},
    pane: @Composable (Int) -> Unit,
) {
    var selection by rememberSaveable(title, subtitle) { mutableStateOf(initialPane) }
    val current = selection ?: if (expanded) 0 else null
    val back = { if (!expanded && selection != null) selection = null else onBack() }
    val backMotion = predictivePaneBack(previewLibrary = !expanded && current == null && LocalPredictiveReturnsToLibrary.current, onBack = back)
    Column(Modifier.fillMaxSize().then(backMotion)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            TextButton(onClick = back) { Text(settingText(OrigamiUiString.BACK)) }
            Column {
                Text(if (expanded) title else current?.let { choices[it] } ?: title, style = MaterialTheme.typography.titleLarge)
                subtitle?.let { Text(it, style = MaterialTheme.typography.bodyMedium) }
            }
        }
        banner()
        HorizontalDivider()
        if (expanded) {
            Row(Modifier.weight(1f)) {
                Column(Modifier.weight(0.35f).verticalScroll(rememberScrollState())) {
                    choices.forEachIndexed { index, label ->
                        PaneLink(label, current == index) { selection = index }
                    }
                }
                key(current) {
                    Column(Modifier.weight(0.65f).verticalScroll(rememberScrollState())) {
                        current?.let { pane(it) }
                    }
                }
            }
        } else if (groupOnPhone) {
            Column(Modifier.weight(1f).verticalScroll(rememberScrollState())) {
                if (current != null) {
                    pane(current)
                } else {
                    choices.forEachIndexed { index, label ->
                        Text(
                            label,
                            modifier = Modifier.padding(horizontal = 16.dp, vertical = 12.dp),
                            style = MaterialTheme.typography.titleSmall,
                            color = MaterialTheme.colorScheme.primary,
                        )
                        pane(index)
                        if (index < choices.lastIndex) HorizontalDivider()
                    }
                }
            }
        } else {
            key(current) {
                Column(Modifier.weight(1f).verticalScroll(rememberScrollState())) {
                    if (current == null) {
                        choices.forEachIndexed { index, label -> PaneLink(label, false) { selection = index } }
                    } else {
                        pane(current)
                    }
                }
            }
        }
    }
}

@Composable
private fun PaneLink(label: String, selected: Boolean, onClick: () -> Unit) {
    Text(
        label,
        Modifier.fillMaxWidth().clickable(onClick = onClick).padding(horizontal = 16.dp, vertical = 16.dp),
        color = if (selected) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurface,
        style = MaterialTheme.typography.titleMedium,
    )
}

@Composable
internal fun SettingValue(label: String, value: String? = null) {
    Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 10.dp)) {
        Text(label, style = MaterialTheme.typography.bodyLarge)
        value?.let { Text(it, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant) }
    }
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
    Column {
        Row(
            Modifier.fillMaxWidth().clickable(enabled = enabled && options.isNotEmpty()) { open = true }
                .padding(horizontal = 16.dp, vertical = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Column {
                Text(label, style = MaterialTheme.typography.bodyLarge)
                Text(value, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
        }
        DropdownMenu(expanded = open && enabled, onDismissRequest = { open = false }) {
            options.forEach { option ->
                DropdownMenuItem(enabled = option.enabled, text = {
                    Column {
                        Text(option.label)
                        option.detail?.let { Text(it, style = MaterialTheme.typography.bodySmall) }
                    }
                }, onClick = {
                    open = false
                    if (option.label != value) onSelect(option.value)
                })
            }
        }
    }
}
