package fans.irix.origami

import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import uniffi.origami_ffi.OrigamiMachineState
import uniffi.origami_ffi.OrigamiMachineView
import uniffi.origami_ffi.OrigamiRunProblem
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiUiString

@Composable
internal fun GuestStorageNotice(view: OrigamiMachineView, onPowerOff: (String) -> Unit) {
    if (view.state != OrigamiMachineState.PAUSED ||
        view.problem != OrigamiRunProblem.DISK_WRITE_NO_SPACE
    ) return
    val message = view.lastError ?: return
    val colors = MaterialTheme.colorScheme
    Surface(
        modifier = Modifier.fillMaxWidth(),
        color = colors.errorContainer,
        contentColor = colors.onErrorContainer,
    ) {
        Row(
            modifier = Modifier.padding(horizontal = 16.dp, vertical = 4.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(message, Modifier.weight(1f).padding(vertical = 8.dp))
            TextButton(
                onClick = { onPowerOff(view.key) },
                colors = ButtonDefaults.textButtonColors(contentColor = colors.onErrorContainer),
            ) {
                Text(origamiUiString(OrigamiUiString.POWER_OFF))
            }
        }
    }
}
