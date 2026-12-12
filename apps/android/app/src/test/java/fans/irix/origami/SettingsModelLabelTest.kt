package fans.irix.origami

import org.junit.Assert.assertEquals
import org.junit.Test
import uniffi.origami_ffi.OrigamiMachineState
import uniffi.origami_ffi.OrigamiMachineSummary

class SettingsModelLabelTest {
    @Test fun settingsNameTheModelByTheCoresProductLabel() {
        val octane = OrigamiMachineSummary("Octane", "Octane", "octane2", "Octane2", null, null, emptyList(),
            true, true, 1u, 256u, OrigamiMachineState.NOT_RUNNING, null, false, null)
        assertEquals("Octane2", settingsModelLabel(listOf(octane), "Octane", "octane2"))
    }

    @Test fun settingsFallBackToTheViewsProductForAMachineNotListed() {
        assertEquals("octane2", settingsModelLabel(emptyList(), "Octane", "octane2"))
    }
}
