package fans.irix.origami

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import uniffi.origami_ffi.OrigamiAlertKind
import uniffi.origami_ffi.OrigamiButtonRole
import uniffi.origami_ffi.OrigamiPlatform
import uniffi.origami_ffi.OrigamiRemoved
import uniffi.origami_ffi.origamiAlert
import uniffi.origami_ffi.origamiSizeLabel
import uniffi.origami_ffi.OrigamiAlertText
import uniffi.origami_ffi.OrigamiSettingsLabel
import uniffi.origami_ffi.origamiAlertText
import uniffi.origami_ffi.origamiFreeLeft
import uniffi.origami_ffi.origamiSettingsLabel

@Composable
internal fun ForceQuitDialog(name: String, onDismiss: () -> Unit, onConfirm: () -> Unit) {
    val alert = origamiAlert(OrigamiAlertKind.ForceQuit(name), OrigamiPlatform.ANDROID)
    val confirm = alert.buttons.first { it.role == OrigamiButtonRole.DESTRUCTIVE }
    val cancel = alert.buttons.first { it.role == OrigamiButtonRole.CANCEL }
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(alert.title) },
        text = { Text(alert.body) },
        confirmButton = {
            TextButton(onClick = onConfirm) {
                Text(confirm.label, color = MaterialTheme.colorScheme.error)
            }
        },
        dismissButton = { TextButton(onClick = onDismiss) { Text(cancel.label) } },
    )
}

@Composable
internal fun StorageWarningBanner(freeBytes: ULong, onManageStorage: () -> Unit) {
    Card(Modifier.fillMaxWidth()) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(origamiAlertText(OrigamiAlertText.STORAGE_ALMOST_FULL), style = MaterialTheme.typography.titleMedium)
            Text(origamiFreeLeft(origamiSizeLabel(freeBytes)))
            Button(onClick = onManageStorage) { Text(origamiSettingsLabel(OrigamiSettingsLabel.MANAGE_STORAGE)) }
        }
    }
}

@Composable
internal fun RemoveMachineDialog(plan: OrigamiRemoved, onDismiss: () -> Unit, onConfirm: () -> Unit) {
    val alert = origamiAlert(OrigamiAlertKind.Remove(plan.name, plan.diskLeft), OrigamiPlatform.ANDROID)
    val confirm = alert.buttons.first { it.role == OrigamiButtonRole.DESTRUCTIVE }
    val cancel = alert.buttons.first { it.role == OrigamiButtonRole.CANCEL }
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(alert.title) }, text = { Text(alert.body) },
        confirmButton = { TextButton(onClick = onConfirm) {
            Text(confirm.label, color = MaterialTheme.colorScheme.error)
        } },
        dismissButton = { TextButton(onClick = onDismiss) { Text(cancel.label) } },
    )
}
