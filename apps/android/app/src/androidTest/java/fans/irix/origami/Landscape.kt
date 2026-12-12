package fans.irix.origami

/** Turns the display to landscape, which a phone does not start in; the returned call frees the rotation again. */
internal fun forceLandscape(): () -> Unit {
    val automation = androidx.test.platform.app.InstrumentationRegistry.getInstrumentation().uiAutomation
    fun landscape() = displayPixels().let { it.first > it.second }
    val turned = !landscape()
    if (turned) {
        for (rotation in listOf(android.app.UiAutomation.ROTATION_FREEZE_90, android.app.UiAutomation.ROTATION_FREEZE_0,
            android.app.UiAutomation.ROTATION_FREEZE_270)) {
            automation.setRotation(rotation)
            val deadline = android.os.SystemClock.uptimeMillis() + 5_000
            while (!landscape() && android.os.SystemClock.uptimeMillis() < deadline) android.os.SystemClock.sleep(50)
            if (landscape()) break
        }
    }
    org.junit.Assert.assertTrue("could not turn the display to landscape", landscape())
    return { if (turned) automation.setRotation(android.app.UiAutomation.ROTATION_UNFREEZE) }
}
