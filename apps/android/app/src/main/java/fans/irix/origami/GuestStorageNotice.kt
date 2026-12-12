package fans.irix.origami

import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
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
    OrigamiBanner(
        message, R.drawable.ic_storage, Modifier.padding(horizontal = 8.dp, vertical = 4.dp), tone = BannerTone.CRITICAL,
        actionLabel = origamiUiString(OrigamiUiString.POWER_OFF), onAction = { onPowerOff(view.key) },
    )
}
