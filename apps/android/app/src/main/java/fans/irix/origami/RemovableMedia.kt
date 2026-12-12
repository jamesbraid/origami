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
import uniffi.origami_ffi.OrigamiAndroidError
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiAndroidError
import uniffi.origami_ffi.origamiUiString
import uniffi.origami_ffi.OrigamiTransferLabel
import uniffi.origami_ffi.origamiTransferLabel

/** Why a CD cannot be changed now; the words come from the core. */
internal enum class RemovableReason {
    WAIT_FOR_CHANGE, POWER_OFF_TO_CHANGE, NO_CD_DRIVE;

    fun text(): String = when (this) {
        WAIT_FOR_CHANGE -> origamiAndroidError(OrigamiAndroidError.WAIT_FOR_THE_CURRENT_CD_CHANGE)
        POWER_OFF_TO_CHANGE -> origamiAndroidError(OrigamiAndroidError.POWER_OFF_THE_MACHINE_TO_CHANGE)
        NO_CD_DRIVE -> origamiUiString(OrigamiUiString.THIS_MACHINE_HAS_NO_CD_DRIVE)
    }
}

internal data class RemovableActions(
    val canChoose: Boolean,
    val canEject: Boolean,
    val canRecover: Boolean,
    val reason: RemovableReason?,
)

internal fun removableActions(
    stopped: Boolean,
    busy: Boolean,
    hasCd: Boolean,
    targetAvailable: Boolean,
    slotPending: Boolean,
    canReplaceCd: Boolean = false,
    canLiveEject: Boolean = false,
): RemovableActions {
    val reason = when {
        busy -> RemovableReason.WAIT_FOR_CHANGE
        !hasCd && !stopped -> RemovableReason.POWER_OFF_TO_CHANGE
        !hasCd && !targetAvailable -> RemovableReason.NO_CD_DRIVE
        hasCd && !stopped && !canReplaceCd && !canLiveEject -> RemovableReason.POWER_OFF_TO_CHANGE
        else -> null
    }
    return RemovableActions(
        canChoose = !busy && !slotPending && (if (hasCd) canReplaceCd else stopped && targetAvailable),
        canEject = !busy && hasCd && (stopped || canLiveEject),
        canRecover = stopped && !busy && !hasCd && targetAvailable && slotPending,
        reason = reason,
    )
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun RemovableMedia(
    cdName: String?, stopped: Boolean, busy: Boolean, targetAvailable: Boolean, slotPending: Boolean,
    canReplaceCd: Boolean = false, canLiveEject: Boolean = false,
    onChoose: () -> Unit, onDetach: (String) -> Unit, onDiscard: () -> Unit,
) {
    val actions = removableActions(stopped, busy, cdName != null, targetAvailable, slotPending, canReplaceCd, canLiveEject)
    Column {
        Text(origamiTransferLabel(OrigamiTransferLabel.CD), style = MaterialTheme.typography.titleMedium,
            modifier = Modifier.padding(bottom = 8.dp).semantics { heading() })
        if (cdName == null && actions.reason == null) {
            // An empty drive has nothing to describe, only the way to fill it.
            OutlinedButton(onClick = onChoose, enabled = actions.canChoose) {
                ButtonIcon(R.drawable.ic_album)
                Text(origamiUiString(OrigamiUiString.INSERT_A_CD_IMAGE))
            }
            if (slotPending) TextButton(onClick = onDiscard, enabled = actions.canRecover) {
                Text(origamiTransferLabel(OrigamiTransferLabel.CLEAR_INTERRUPTED_CD_IMPORT))
            }
        } else Card(Modifier.fillMaxWidth(), colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surfaceContainerLow)) {
            Row(Modifier.padding(16.dp), verticalAlignment = Alignment.CenterVertically) {
                Icon(painterResource(R.drawable.ic_album), null, tint = MaterialTheme.colorScheme.onSurfaceVariant)
                Column(Modifier.weight(1f).padding(start = 16.dp)) {
                    cdName?.let { Text(it, style = MaterialTheme.typography.bodyLarge) }
                    actions.reason?.let { Text(it.text(), style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant) }
                }
            }
            FlowRow(Modifier.padding(start = 8.dp, end = 8.dp, bottom = 8.dp), horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                if (cdName == null) {
                    TextButton(onClick = onChoose, enabled = actions.canChoose) { Text(origamiUiString(OrigamiUiString.INSERT_A_CD_IMAGE)) }
                    if (slotPending) TextButton(onClick = onDiscard, enabled = actions.canRecover) { Text(origamiTransferLabel(OrigamiTransferLabel.CLEAR_INTERRUPTED_CD_IMPORT)) }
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
