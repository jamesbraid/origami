package fans.irix.origami

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import uniffi.origami_ffi.OrigamiAndroidError
import uniffi.origami_ffi.OrigamiMachineState
import uniffi.origami_ffi.OrigamiShownState

class DisplayEndTest {
    @Test fun aDisplayEndingWhileSavingOrStoppedIsNotAFailure() {
        assertTrue(displayEndsWithStop(OrigamiMachineState.RUNNING, OrigamiShownState.SAVING))
        assertTrue(displayEndsWithStop(OrigamiMachineState.STOPPING, OrigamiShownState.SAVING))
        assertTrue(displayEndsWithStop(OrigamiMachineState.EXITED, OrigamiShownState.EXITED))
    }

    @Test fun aDisplayEndingWhileTheMachineRunsIsAFailure() {
        assertFalse(displayEndsWithStop(OrigamiMachineState.RUNNING, OrigamiShownState.RUNNING))
        assertFalse(displayEndsWithStop(OrigamiMachineState.PAUSED, OrigamiShownState.PAUSED))
        assertFalse(displayEndsWithStop(OrigamiMachineState.STARTING, OrigamiShownState.STARTING))
    }

    @Test fun aStoppedDisplayNoticeIsTheCoresWordsAndNeverAStatusCode() {
        assertNull(displayStopNotice(true, OrigamiMachineState.RUNNING, OrigamiShownState.SAVING))
        assertNull(displayStopNotice(false, OrigamiMachineState.STOPPING, OrigamiShownState.SAVING))
        assertEquals(OrigamiAndroidError.COULD_NOT_OPEN_THE_MACHINE_SCREEN,
            displayStopNotice(true, OrigamiMachineState.RUNNING, OrigamiShownState.RUNNING))
        assertEquals(OrigamiAndroidError.THE_HARDWARE_DISPLAY_IS_UNAVAILABLE,
            displayStopNotice(false, OrigamiMachineState.RUNNING, OrigamiShownState.RUNNING))
    }
}
