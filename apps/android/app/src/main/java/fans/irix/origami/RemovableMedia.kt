package fans.irix.origami

import androidx.compose.foundation.layout.Column
import androidx.compose.material3.Button
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable

internal data class RemovableActions(
    val canChoose: Boolean,
    val canEject: Boolean,
    val canRecover: Boolean,
    val reasonKey: String?,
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
    val reasonKey = when {
        busy -> "cd.busy"
        !hasCd && !stopped -> "cd.stop_required"
        !hasCd && !targetAvailable -> "cd.unavailable"
        hasCd && !stopped && !canReplaceCd && !canLiveEject -> "cd.stop_required"
        else -> null
    }
    return RemovableActions(
        canChoose = !busy && !slotPending && (if (hasCd) canReplaceCd else stopped && targetAvailable),
        canEject = !busy && hasCd && (stopped || canLiveEject),
        canRecover = stopped && !busy && !hasCd && targetAvailable && slotPending,
        reasonKey = reasonKey,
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
        Text(androidText("cd.title"), style = androidx.compose.material3.MaterialTheme.typography.titleMedium)
        actions.reasonKey?.let { Text(androidText(it)) }
        if (cdName == null) {
            Button(onClick = onChoose, enabled = actions.canChoose) { Text(androidText("cd.choose")) }
            if (slotPending) TextButton(onClick = onDiscard, enabled = actions.canRecover) { Text(androidText("cd.recover")) }
        } else {
            Text(cdName)
            Button(onClick = onChoose, enabled = actions.canChoose) { Text(androidText("cd.change")) }
            TextButton(onClick = { onDetach(cdName) }, enabled = actions.canEject) { Text(androidText("cd.remove")) }
        }
    }
}
