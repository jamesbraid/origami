package fans.irix.origami

import android.accessibilityservice.AccessibilityServiceInfo
import android.content.Intent
import java.io.File
import android.os.SystemClock
import android.view.accessibility.AccessibilityNodeInfo
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.origami_ffi.OrigamiEmptyKind
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiEmptyState
import uniffi.origami_ffi.origamiUiString
import uniffi.origami_ffi.OrigamiLibraryLabel
import uniffi.origami_ffi.OrigamiSettingsLabel
import uniffi.origami_ffi.origamiLibraryLabel
import uniffi.origami_ffi.origamiSettingsLabel

class LibraryDestinationsSmokeTest {
    @Test fun emptyLibraryOpensPreferencesAndAbout() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val automation = instrumentation.uiAutomation
        automation.serviceInfo = automation.serviceInfo.apply {
            flags = flags or AccessibilityServiceInfo.FLAG_INCLUDE_NOT_IMPORTANT_VIEWS or
                AccessibilityServiceInfo.FLAG_RETRIEVE_INTERACTIVE_WINDOWS
        }
        val context = instrumentation.targetContext
        val activity = instrumentation.startActivitySync(Intent(context, MainActivity::class.java)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        fun find(node: AccessibilityNodeInfo?, text: String): AccessibilityNodeInfo? {
            if (node == null) return null
            if (node.isVisibleToUser && (node.text?.toString() == text || node.contentDescription?.toString() == text)) return node
            for (index in 0 until node.childCount) find(node.getChild(index), text)?.let { return it }
            return null
        }
        fun node(text: String): AccessibilityNodeInfo {
            val deadline = SystemClock.uptimeMillis() + 30_000
            do {
                val roots = automation.windows.mapNotNull { it.root } + listOfNotNull(automation.rootInActiveWindow)
                roots.forEach { find(it, text)?.let { found -> return found } }
                SystemClock.sleep(100)
            } while (SystemClock.uptimeMillis() < deadline)
            throw AssertionError("Visible text not found: $text")
        }
        fun click(text: String) {
            var target: AccessibilityNodeInfo? = node(text)
            while (target != null && !target.isClickable) target = target.parent
            assertTrue("Could not click $text", target?.performAction(AccessibilityNodeInfo.ACTION_CLICK) == true)
        }
        try {
            node(origamiEmptyState(OrigamiEmptyKind.NO_MACHINES).title)
            val image = requireNotNull(automation.takeScreenshot()) { "Could not capture the library" }
            try {
                val file = File(context.getExternalFilesDir(null), "live-empty-library.png")
                image.writePng(file)
            } finally {
                image.recycle()
            }
            click(origamiLibraryLabel(OrigamiLibraryLabel.MORE_OPTIONS))
            click(origamiUiString(OrigamiUiString.PREFERENCES))
            node(origamiSettingsLabel(OrigamiSettingsLabel.IN_THE_BACKGROUND))
            click(origamiUiString(OrigamiUiString.BACK))
            node(origamiEmptyState(OrigamiEmptyKind.NO_MACHINES).title)
            click(origamiLibraryLabel(OrigamiLibraryLabel.MORE_OPTIONS))
            click(origamiUiString(OrigamiUiString.ABOUT_ORIGAMI))
            node(origamiUiString(OrigamiUiString.ABOUT_ORIGAMI))
            node(origamiUiString(OrigamiUiString.ACKNOWLEDGEMENTS))
            val tablet = activity.resources.configuration.screenWidthDp >= 600
            click(origamiUiString(if (tablet) OrigamiUiString.CLOSE else OrigamiUiString.BACK))
            node(origamiEmptyState(OrigamiEmptyKind.NO_MACHINES).title)
        } finally {
            instrumentation.runOnMainSync { activity.finish() }
        }
    }
}
