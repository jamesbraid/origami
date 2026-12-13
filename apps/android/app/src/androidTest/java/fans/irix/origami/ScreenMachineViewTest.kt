package fans.irix.origami

import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.runtime.snapshots.SnapshotStateObserver
import org.junit.Assert.assertEquals
import org.junit.Test
import uniffi.origami_ffi.OrigamiConsoleView
import uniffi.origami_ffi.OrigamiHeadView
import uniffi.origami_ffi.OrigamiMachineState
import uniffi.origami_ffi.OrigamiMachineView
import uniffi.origami_ffi.OrigamiShownState

class ScreenMachineViewTest {
    @Test fun frameAndConsoleCountersDoNotInvalidateTheScreenView() {
        val head = OrigamiHeadView(0u, 64u, 48u, 1uL, true)
        val console = OrigamiConsoleView(true, null, 12uL)
        val initial = OrigamiMachineView(
            key = "machine", name = "Machine", product = "fake", engine = "fake", hasDisplay = true,
            state = OrigamiMachineState.RUNNING, shown = OrigamiShownState.RUNNING,
            exitCode = null, exitReason = null, exitDetail = null, lastError = null, problem = null,
            startError = null, reason = "", note = null, heads = listOf(head), console = console,
            hostAudioMuted = false, operation = null,
        )
        val latest = mutableStateOf(initial)
        val screen = screenMachineUiState { latest.value }
        var invalidations = 0
        val observer = SnapshotStateObserver { it() }
        observer.start()
        try {
            observer.observeReads(Unit, { invalidations++ }) { screen.value }
            latest.value = initial.copy(heads = listOf(head.copy(seq = 2uL)), console = console.copy(total = 18uL))
            Snapshot.sendApplyNotifications()
            assertEquals(0, invalidations)

            latest.value = initial.copy(
                state = OrigamiMachineState.PAUSED, shown = OrigamiShownState.PAUSED,
                heads = listOf(head.copy(width = 80u)),
            )
            Snapshot.sendApplyNotifications()
            assertEquals(1, invalidations)
            assertEquals(OrigamiShownState.PAUSED, screen.value.shown)
            assertEquals(80u, screen.value.heads.single().width)
        } finally {
            observer.stop()
            observer.clear()
        }
    }
}
