package fans.irix.origami

import androidx.compose.material3.AlertDialog
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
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
internal fun StorageWarningBanner(freeBytes: ULong, onManageStorage: () -> Unit, modifier: Modifier = Modifier) {
    OrigamiBanner(
        origamiFreeLeft(origamiSizeLabel(freeBytes)), R.drawable.ic_storage, modifier,
        title = origamiAlertText(OrigamiAlertText.STORAGE_ALMOST_FULL), tone = BannerTone.CAUTION,
        actionLabel = origamiSettingsLabel(OrigamiSettingsLabel.MANAGE_STORAGE), onAction = onManageStorage,
    )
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
