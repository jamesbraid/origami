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
        title = { Text(androidText("screen_type_text_title")) },
        text = {
            OutlinedTextField(
                value = request.text,
                onValueChange = { request.edit(guestKey, it) },
                label = { Text(androidText("screen_type_text_field")) },
                enabled = !sending,
                modifier = Modifier.fillMaxWidth().testTag("guest-type-text-field"),
            )
            if (failed) Text(androidText("error.input"), color = MaterialTheme.colorScheme.error)
        },
        confirmButton = {
            TextButton(
                onClick = {
                    onTypeText(request.text)
                },
                enabled = request.text.isNotEmpty() && !sending,
            ) {
                Text(androidText("screen_type_it"))
            }
        },
        dismissButton = { TextButton(onClick = onDismiss, enabled = !sending) { Text(androidText("navigation.cancel")) } },
    )
}
