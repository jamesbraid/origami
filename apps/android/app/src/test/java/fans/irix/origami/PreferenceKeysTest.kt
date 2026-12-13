package fans.irix.origami

import org.junit.Assert.assertEquals
import org.junit.Test

// Installed apps hold these strings, so a rename would reset every setting.
class PreferenceKeysTest {
    @Test fun keysKeepTheStringsInstalledAppsHold() {
        assertEquals(
            listOf(
                "display", "pause_in_background", "copy_mode", "console_font_size", "notification-has-run",
                "local-network-asked", "power-note-seen", "notification-explained", "portrait-hint-seen",
                "touch-mode", "mouse-mode", "extra-keys", "thorough-check",
            ),
            listOf(
                PreferenceKeys.FILE, PreferenceKeys.PAUSE_IN_BACKGROUND, PreferenceKeys.COPY_MODE,
                PreferenceKeys.CONSOLE_FONT_SIZE, PreferenceKeys.NOTIFICATION_HAS_RUN,
                PreferenceKeys.LOCAL_NETWORK_ASKED, PreferenceKeys.POWER_NOTE_SEEN,
                PreferenceKeys.NOTIFICATION_EXPLAINED, PreferenceKeys.PORTRAIT_HINT_SEEN,
                PreferenceKeys.TOUCH_MODE, PreferenceKeys.MOUSE_MODE, PreferenceKeys.EXTRA_KEYS,
                PreferenceKeys.THOROUGH_CHECK,
            ),
        )
    }

    @Test fun perMachineKeysAreTheOnesInstalledAppsHold() {
        assertEquals("touch:m1", PreferenceKeys.touchOverride("m1"))
        assertEquals("mouse:m1", PreferenceKeys.mouseOverride("m1"))
        assertEquals("console-panel-height:m1", PreferenceKeys.consolePanelHeight("m1"))
    }

    @Test fun theServiceNamesStayInStepWithTheKeys() {
        assertEquals(PreferenceKeys.FILE, SessionService.PREFERENCES)
        assertEquals(PreferenceKeys.COPY_MODE, SessionService.COPY_MODE)
        assertEquals(PreferenceKeys.PAUSE_IN_BACKGROUND, SessionService.PAUSE_IN_BACKGROUND)
    }
}
