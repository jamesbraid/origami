package fans.irix.origami

/** Every key of the app's one preference file. The strings are what installed apps already hold. */
internal object PreferenceKeys {
    const val FILE = "display"
    const val PAUSE_IN_BACKGROUND = "pause_in_background"
    const val COPY_MODE = "copy_mode"
    const val CONSOLE_FONT_SIZE = "console_font_size"
    const val NOTIFICATION_HAS_RUN = "notification-has-run"
    const val LOCAL_NETWORK_ASKED = "local-network-asked"
    const val POWER_NOTE_SEEN = "power-note-seen"
    const val NOTIFICATION_EXPLAINED = "notification-explained"
    const val PORTRAIT_HINT_SEEN = "portrait-hint-seen"
    const val TOUCH_MODE = "touch-mode"
    const val MOUSE_MODE = "mouse-mode"
    const val EXTRA_KEYS = "extra-keys"
    const val THOROUGH_CHECK = "thorough-check"

    fun touchOverride(machine: String) = "touch:$machine"
    fun mouseOverride(machine: String) = "mouse:$machine"
    fun consolePanelHeight(machine: String) = "console-panel-height:$machine"
}
