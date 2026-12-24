package fans.irix.origami

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import uniffi.origami_ffi.OrigamiAlertKind
import uniffi.origami_ffi.OrigamiModuleAction
import uniffi.origami_ffi.OrigamiModuleEntry
import uniffi.origami_ffi.OrigamiModuleKind
import uniffi.origami_ffi.OrigamiModulePane
import uniffi.origami_ffi.OrigamiModuleRow
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiModuleComplete

/** The modules a machine is made of and the cables between them, with what the engine refused on the row it is about. */
@Composable
internal fun ModulesPane(pane: OrigamiModulePane, enabled: Boolean, onAction: (OrigamiModuleAction) -> Unit) {
    var entry by remember { mutableStateOf<OrigamiModuleEntry?>(null) }
    var cabling by remember { mutableStateOf(false) }
    var remove by remember { mutableStateOf<OrigamiModuleRow?>(null) }
    LaunchedEffect(enabled) { if (!enabled) { entry = null; cabling = false; remove = null } }

    pane.problem?.let { Refusal(it) }
    pane.notes.forEach { SettingNote(it) }
    SectionHeader(settingText(OrigamiUiString.MODULES))
    pane.modules.forEach { module ->
        ModuleItem(module.title, module.detail, module.refused)
        SettingActions {
            TextButton(onClick = { entry = module.entry() }, enabled = enabled) { Text(settingText(OrigamiUiString.CHANGE_MODULE)) }
            RemoveAction(module.remove, enabled) { remove = module }
        }
    }
    SettingActions(outlined = true) {
        OutlinedButton(onClick = { entry = OrigamiModuleEntry(null, pane.kinds.first().id, "", "") }, enabled = enabled) {
            ButtonIcon(R.drawable.ic_add)
            Text(settingText(OrigamiUiString.ADD_A_MODULE))
        }
    }
    SectionHeader(settingText(OrigamiUiString.CABLES))
    pane.cables.forEach { cable ->
        ModuleItem(cable.title, cable.detail, cable.refused)
        SettingActions {
            RemoveAction(cable.remove, enabled) { onAction(OrigamiModuleAction.Disconnect(cable.one, cable.other)) }
        }
    }
    SettingActions(outlined = true) {
        OutlinedButton(onClick = { cabling = true }, enabled = enabled && pane.canAddCable) {
            ButtonIcon(R.drawable.ic_add)
            Text(settingText(OrigamiUiString.ADD_A_CABLE))
        }
        if (!pane.standardCables) {
            OutlinedButton(onClick = { onAction(OrigamiModuleAction.StandardCables) }, enabled = enabled) {
                Text(settingText(OrigamiUiString.USE_THE_STANDARD_CABLES))
            }
        }
    }

    entry?.let { shown ->
        ModuleDialog(pane.kinds, shown, onClose = { entry = null }) {
            entry = null
            onAction(OrigamiModuleAction.Save(it))
        }
    }
    if (cabling) CableDialog(pane.freePorts, onClose = { cabling = false }) { one, other ->
        cabling = false
        onAction(OrigamiModuleAction.Connect(one, other))
    }
    remove?.let { row ->
        CoreAlertDialog(OrigamiAlertKind.RemoveModule(row.title, row.processors, row.cables, row.remembers), onDismiss = { remove = null }, onConfirm = {
            remove = null
            onAction(OrigamiModuleAction.Remove(row.at))
        })
    }
}

internal fun OrigamiModuleRow.entry() = OrigamiModuleEntry(at, kind, at, counts)

/** The types [entry] can have: one type is not changed into another. */
internal fun moduleKinds(kinds: List<OrigamiModuleKind>, entry: OrigamiModuleEntry) =
    kinds.filter { entry.from == null || it.id == entry.kind }

@Composable
private fun ModuleItem(title: String, detail: String, refused: Boolean) {
    SettingValue(title, detail.ifEmpty { null }.takeUnless { refused })
    if (refused) Refusal(detail)
}

@Composable
internal fun Refusal(text: String) {
    Text(text, Modifier.padding(horizontal = 16.dp, vertical = 4.dp), color = MaterialTheme.colorScheme.error)
}

@Composable
private fun RemoveAction(label: String, enabled: Boolean, onRemove: () -> Unit) {
    TextButton(onClick = onRemove, modifier = Modifier.semantics { contentDescription = label }, enabled = enabled) {
        Text(settingText(OrigamiUiString.REMOVE))
    }
}

@Composable
private fun ModuleDialog(kinds: List<OrigamiModuleKind>, shown: OrigamiModuleEntry, onClose: () -> Unit, onDone: (OrigamiModuleEntry) -> Unit) {
    var entry by remember(shown) { mutableStateOf(shown) }
    val isNew = shown.from == null
    val offered = moduleKinds(kinds, shown)
    val kind = offered.firstOrNull { it.id == entry.kind }
    AlertDialog(
        onDismissRequest = onClose,
        title = { Text(settingText(if (isNew) OrigamiUiString.ADD_A_MODULE else OrigamiUiString.CHANGE_MODULE)) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                SettingChoice(settingText(OrigamiUiString.TYPE_LABEL), kind?.name.orEmpty(),
                    offered.map { SettingOption(it.id, it.name) }, isNew) { entry = entry.copy(kind = it) }
                OutlinedTextField(entry.at, { entry = entry.copy(at = it) }, singleLine = true,
                    label = { Text(settingText(OrigamiUiString.MODULE_LOCATION)) })
                if (kind?.hasBoards == true) {
                    OutlinedTextField(entry.counts, { entry = entry.copy(counts = it) }, singleLine = true,
                        label = { Text(settingText(OrigamiUiString.PROCESSORS_ON_EACH_NODE_BOARD)) })
                }
            }
        },
        confirmButton = {
            TextButton(onClick = { onDone(entry) }, enabled = kind != null && origamiModuleComplete(kind, entry)) {
                Text(settingText(if (isNew) OrigamiUiString.ADD else OrigamiUiString.SAVE))
            }
        },
        dismissButton = { TextButton(onClick = onClose) { Text(settingText(OrigamiUiString.CANCEL)) } },
    )
}

@Composable
private fun CableDialog(ports: List<String>, onClose: () -> Unit, onDone: (String, String) -> Unit) {
    var one by remember { mutableStateOf("") }
    var other by remember { mutableStateOf("") }
    AlertDialog(
        onDismissRequest = onClose,
        title = { Text(settingText(OrigamiUiString.ADD_A_CABLE)) },
        text = {
            Column {
                val options = ports.map { SettingOption(it, it) }
                SettingChoice(settingText(OrigamiUiString.CABLE_FROM), one, options, true) { one = it }
                SettingChoice(settingText(OrigamiUiString.CABLE_TO), other, options, true) { other = it }
            }
        },
        confirmButton = {
            TextButton(onClick = { onDone(one, other) }, enabled = one.isNotEmpty() && other.isNotEmpty()) { Text(settingText(OrigamiUiString.ADD)) }
        },
        dismissButton = { TextButton(onClick = onClose) { Text(settingText(OrigamiUiString.CANCEL)) } },
    )
}
