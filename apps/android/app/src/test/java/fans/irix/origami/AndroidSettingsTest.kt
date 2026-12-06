package fans.irix.origami

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class AndroidSettingsTest {
    @Test fun liveCdAndInputStayAvailableWhileHardwareChangesAreLocked() {
        assertFalse(AndroidSettingsAccess(locked = true, busy = false).hardware)
        assertTrue(AndroidSettingsAccess(locked = true, busy = false).live)
        assertTrue(AndroidSettingsAccess(locked = false, busy = false).hardware)
        assertFalse(AndroidSettingsAccess(locked = false, busy = true).live)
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
