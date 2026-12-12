package fans.irix.origami

/** The theme with the system's accessibility state pinned, so the toolbar's auto-hide does not depend on earlier tests. */
@androidx.compose.runtime.Composable
internal fun AccessibilityTheme(enabled: Boolean = false, content: @androidx.compose.runtime.Composable () -> Unit) {
    androidx.compose.runtime.CompositionLocalProvider(LocalAccessibilityEnabled provides enabled) { OrigamiTheme(content) }
}
