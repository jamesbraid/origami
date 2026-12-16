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
    // The display turns before the activity is recreated, and content set on the old one is lost with it.
    val instrumentation = androidx.test.platform.app.InstrumentationRegistry.getInstrumentation()
    fun windowLandscape(): Boolean {
        var wide = false
        instrumentation.runOnMainSync {
            val resumed = androidx.test.runner.lifecycle.ActivityLifecycleMonitorRegistry.getInstance()
                .getActivitiesInStage(androidx.test.runner.lifecycle.Stage.RESUMED)
            wide = resumed.isNotEmpty() && resumed.all { it.window.decorView.let { view -> view.width > view.height } }
        }
        return wide
    }
    val deadline = android.os.SystemClock.uptimeMillis() + 10_000
    while (!windowLandscape() && android.os.SystemClock.uptimeMillis() < deadline) android.os.SystemClock.sleep(50)
    org.junit.Assert.assertTrue("the resumed activity did not become a landscape window", windowLandscape())
    return { if (turned) automation.setRotation(android.app.UiAutomation.ROTATION_UNFREEZE) }
}
