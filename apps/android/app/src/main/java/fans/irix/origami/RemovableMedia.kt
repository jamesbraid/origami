package fans.irix.origami

import androidx.compose.foundation.layout.Column
import androidx.compose.material3.Button
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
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

@Composable
internal fun RemovableMedia(
    cdName: String?, stopped: Boolean, busy: Boolean, targetAvailable: Boolean, slotPending: Boolean,
    canReplaceCd: Boolean = false, canLiveEject: Boolean = false,
    onChoose: () -> Unit, onDetach: (String) -> Unit, onDiscard: () -> Unit,
) {
    val actions = removableActions(stopped, busy, cdName != null, targetAvailable, slotPending, canReplaceCd, canLiveEject)
    Column {
        Text(origamiTransferLabel(OrigamiTransferLabel.CD), style = androidx.compose.material3.MaterialTheme.typography.titleMedium)
        actions.reason?.let { Text(it.text()) }
        if (cdName == null) {
            Button(onClick = onChoose, enabled = actions.canChoose) { Text(origamiUiString(OrigamiUiString.INSERT_A_CD_IMAGE)) }
            if (slotPending) TextButton(onClick = onDiscard, enabled = actions.canRecover) { Text(origamiTransferLabel(OrigamiTransferLabel.CLEAR_INTERRUPTED_CD_IMPORT)) }
        } else {
            Text(cdName)
            Button(onClick = onChoose, enabled = actions.canChoose) { Text(origamiUiString(OrigamiUiString.CHANGE_CD)) }
            TextButton(onClick = { onDetach(cdName) }, enabled = actions.canEject) { Text(origamiUiString(OrigamiUiString.EJECT)) }
        }
    }
}
