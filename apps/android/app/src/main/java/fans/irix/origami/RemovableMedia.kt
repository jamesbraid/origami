package fans.irix.origami

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import java.io.IOException
import uniffi.origami_ffi.OrigamiAndroidError
import uniffi.origami_ffi.OrigamiCdChange
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiAndroidError
import uniffi.origami_ffi.origamiUiString
import uniffi.origami_ffi.OrigamiTransferLabel
import uniffi.origami_ffi.origamiTransferLabel

/** What the CD controls offer: the core's answer, held off while this app is itself moving a file. */
internal data class RemovableActions(val canChoose: Boolean, val canEject: Boolean, val reason: String?)

internal fun removableActions(
    change: OrigamiCdChange, busy: Boolean,
    busyWords: () -> String = { origamiAndroidError(OrigamiAndroidError.WAIT_FOR_THE_CURRENT_CD_CHANGE) },
): RemovableActions =
    if (busy) RemovableActions(false, false, busyWords())
    else RemovableActions(change.canInsert, change.canEject, change.problem?.message)

/** The core says no CD can go in now: refuse in its words, before anything is copied. */
internal fun requireCdInsertable(change: OrigamiCdChange) {
    if (!change.canInsert) {
        throw IOException(change.problem?.message ?: origamiAndroidError(OrigamiAndroidError.COULD_NOT_TRANSFER_THE_MACHINE))
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun RemovableMedia(
    change: OrigamiCdChange, busy: Boolean, onChoose: () -> Unit, onDetach: (String) -> Unit,
) {
    val actions = removableActions(change, busy)
    val cdName = change.drive
    Column {
        Text(origamiTransferLabel(OrigamiTransferLabel.CD), style = MaterialTheme.typography.titleMedium,
            modifier = Modifier.padding(bottom = 8.dp).semantics { heading() })
        if (cdName == null && actions.reason == null) {
            // An empty drive has nothing to describe, only the way to fill it.
            OutlinedButton(onClick = onChoose, enabled = actions.canChoose) {
                ButtonIcon(R.drawable.ic_album)
                Text(origamiUiString(OrigamiUiString.INSERT_A_CD_IMAGE))
            }
        } else Card(Modifier.fillMaxWidth(), colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceContainerLow)) {
            Row(Modifier.padding(16.dp), verticalAlignment = Alignment.CenterVertically) {
                Icon(painterResource(R.drawable.ic_album), null, tint = MaterialTheme.colorScheme.onSurfaceVariant)
                Column(Modifier.weight(1f).padding(start = 16.dp)) {
                    cdName?.let { Text(it, style = MaterialTheme.typography.bodyLarge) }
                    actions.reason?.let { Text(it, style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant) }
                }
            }
            FlowRow(Modifier.padding(start = 8.dp, end = 8.dp, bottom = 8.dp), horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                if (cdName == null) {
                    TextButton(onClick = onChoose, enabled = actions.canChoose) { Text(origamiUiString(OrigamiUiString.INSERT_A_CD_IMAGE)) }
                } else {
                    TextButton(onClick = onChoose, enabled = actions.canChoose) { Text(origamiUiString(OrigamiUiString.CHANGE_CD)) }
                    TextButton(onClick = { onDetach(cdName) }, enabled = actions.canEject) {
                        Icon(painterResource(R.drawable.ic_eject), null, Modifier.size(ButtonDefaults.IconSize))
                        Spacer(Modifier.width(ButtonDefaults.IconSpacing))
                        Text(origamiUiString(OrigamiUiString.EJECT))
                    }
                }
            }
        }
    }
}
