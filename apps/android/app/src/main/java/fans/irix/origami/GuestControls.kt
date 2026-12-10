package fans.irix.origami

import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiUiString
import uniffi.origami_ffi.OrigamiAndroidError
import uniffi.origami_ffi.OrigamiGuestLabel
import uniffi.origami_ffi.origamiAndroidError
import uniffi.origami_ffi.origamiGuestLabel

@Composable
internal fun GuestTypeTextDialog(
    request: GuestTextRequestState,
    guestKey: String,
    onTypeText: (String) -> Unit,
    onDismiss: () -> Unit,
) {
    val sending = request.result == GuestTextResult.PENDING
    val failed = request.result == GuestTextResult.FAILED
    LaunchedEffect(guestKey, request.result) {
        if (request.result == GuestTextResult.SUCCEEDED) {
            request.acknowledgeSuccess(guestKey)
            onDismiss()
        }
    }
    AlertDialog(
        onDismissRequest = { if (!sending) onDismiss() },
        title = { Text(origamiGuestLabel(OrigamiGuestLabel.TYPE_TEXT)) },
        text = {
            OutlinedTextField(
                value = request.text,
                onValueChange = { request.edit(guestKey, it) },
                label = { Text(origamiGuestLabel(OrigamiGuestLabel.TEXT_TO_TYPE)) },
                enabled = !sending,
                modifier = Modifier.fillMaxWidth().testTag("guest-type-text-field"),
            )
            if (failed) Text(origamiAndroidError(OrigamiAndroidError.COULD_NOT_SEND_INPUT_TO_THE_MACHINE), color = MaterialTheme.colorScheme.error)
        },
        confirmButton = {
            TextButton(
                onClick = {
                    onTypeText(request.text)
                },
                enabled = request.text.isNotEmpty() && !sending,
            ) {
                Text(origamiUiString(OrigamiUiString.TYPE_IT))
            }
        },
        dismissButton = { TextButton(onClick = onDismiss, enabled = !sending) { Text(origamiUiString(OrigamiUiString.CANCEL)) } },
    )
}
