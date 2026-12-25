package fans.irix.origami

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.origami_ffi.OrigamiEngineRow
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
        val iris = OrigamiEngineRow("iris", "Iris", false, false, listOf("no such processor"), emptyList(), emptyList(), "")
        val qemu = iris.copy(id = "qemu", name = "QEMU", current = true, selectable = true)
        val able = iris.copy(selectable = true, notes = listOf("no L1"))
        assertEquals(listOf(
            SettingOption("iris", "Iris", false, "no such processor"),
            SettingOption("qemu", "QEMU", true, "no such processor"),
            SettingOption("iris", "Iris", true, "no L1"),
        ), engineChoices(listOf(iris, qemu, able)))
        assertEquals(null, engineChoices(listOf(able.copy(notes = emptyList()))).single().detail)
    }

    @Test fun aModuleKeepsItsTypeWhenItIsChanged() {
        val kinds = listOf(OrigamiModuleKind("c-brick", "C-brick", true), OrigamiModuleKind("i-brick", "I-brick", false))
        val row = OrigamiModuleRow("001c04", "c-brick", "C-brick at 001c04", "", "4", 4u, 2u, true, false, "Remove 001c04")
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
