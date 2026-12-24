package fans.irix.origami

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.origami_ffi.OrigamiEngineNote
import uniffi.origami_ffi.OrigamiEngineOption
import uniffi.origami_ffi.OrigamiModuleKind
import uniffi.origami_ffi.OrigamiModuleRow

class AndroidSettingsTest {
    @Test fun liveCdAndInputStayAvailableWhileHardwareChangesAreLocked() {
        assertFalse(AndroidSettingsAccess(locked = true, busy = false).hardware)
        assertTrue(AndroidSettingsAccess(locked = true, busy = false).live)
        assertTrue(AndroidSettingsAccess(locked = false, busy = false).hardware)
        assertFalse(AndroidSettingsAccess(locked = false, busy = true).live)
    }

    @Test fun anEngineThatCannotRunTheMachineSaysWhyAndCannotBePicked() {
        val notes = { text: String -> listOf(OrigamiEngineNote("processor/0", text)) }
        val iris = OrigamiEngineOption("iris", "Iris", false, notes("no such processor"), notes("no L1"), emptyList(), emptyList())
        val qemu = iris.copy(engine = "qemu", name = "QEMU", current = true)
        val able = iris.copy(problems = emptyList())
        assertEquals(listOf(
            SettingOption("iris", "Iris", false, "no such processor"),
            SettingOption("qemu", "QEMU", true, "no such processor"),
            SettingOption("iris", "Iris", true, "no L1"),
        ), engineChoices(listOf(iris, qemu, able)))
        assertEquals(null, engineChoices(listOf(able.copy(differences = emptyList()))).single().detail)
    }

    @Test fun aModuleKeepsItsTypeWhenItIsChanged() {
        val kinds = listOf(OrigamiModuleKind("c-brick", "C-brick", true), OrigamiModuleKind("i-brick", "I-brick", false))
        val row = OrigamiModuleRow("001c04", "c-brick", "C-brick at 001c04", "", "4", false, "Remove 001c04")
        assertEquals(kinds.take(1), moduleKinds(kinds, row.entry()))
        assertEquals(kinds, moduleKinds(kinds, row.entry().copy(from = null)))
    }

    @Test fun machineInheritsTouchPreferenceUntilGivenAnOverride() {
        val preferences = AndroidPreferencesState(touchMode = AndroidTouchMode.DIRECT)
        assertEquals(AndroidTouchMode.DIRECT, preferences.touchModeFor(null))
        assertEquals(AndroidTouchMode.TRACKPAD, preferences.touchModeFor(AndroidTouchMode.TRACKPAD))
        assertEquals(AndroidTouchMode.TRACKPAD, AndroidPreferencesState().touchModeFor(null))
    }

    @Test fun machineInheritsMousePreferenceUntilGivenAnOverride() {
        val preferences = AndroidPreferencesState(mouseMode = AndroidMouseMode.CAPTURE_ON_CLICK)
        assertEquals(AndroidMouseMode.CAPTURE_ON_CLICK, preferences.mouseModeFor(null))
        assertEquals(AndroidMouseMode.FOLLOW, preferences.mouseModeFor(AndroidMouseMode.FOLLOW))
        assertEquals(AndroidMouseMode.FOLLOW, AndroidPreferencesState().mouseModeFor(null))
    }
}
