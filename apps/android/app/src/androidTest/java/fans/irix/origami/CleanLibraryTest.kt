package fans.irix.origami

import android.accessibilityservice.AccessibilityServiceInfo
import android.app.Activity
import android.app.Instrumentation
import android.content.Intent
import android.os.SystemClock
import android.view.accessibility.AccessibilityNodeInfo
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.After
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.origami_ffi.OrigamiEmptyKind
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiEmptyState
import uniffi.origami_ffi.origamiUiString
import uniffi.origami_ffi.OrigamiTransferLabel
import uniffi.origami_ffi.origamiTransferLabel

internal class LibrarySmoke {
    private val instrumentation: Instrumentation = InstrumentationRegistry.getInstrumentation()
    private val automation = instrumentation.uiAutomation
    internal var activity: Activity? = null
        private set

    fun launch() {
        automation.serviceInfo = automation.serviceInfo.apply {
            flags = flags or AccessibilityServiceInfo.FLAG_INCLUDE_NOT_IMPORTANT_VIEWS or
                AccessibilityServiceInfo.FLAG_RETRIEVE_INTERACTIVE_WINDOWS
        }
        val context = instrumentation.targetContext
        activity = instrumentation.startActivitySync(
            Intent(context, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
        )
    }

    fun node(text: String): AccessibilityNodeInfo {
        fun find(node: AccessibilityNodeInfo?): AccessibilityNodeInfo? {
            if (node == null) return null
            if ((node.text?.toString() == text || node.contentDescription?.toString() == text) && node.isVisibleToUser) return node
            for (index in 0 until node.childCount) {
                find(node.getChild(index))?.let { return it }
            }
            return null
        }
        val deadline = SystemClock.uptimeMillis() + 30_000
        do {
            val roots = automation.windows.mapNotNull { it.root } + listOfNotNull(automation.rootInActiveWindow)
            roots.forEach { find(it)?.let { found -> return found } }
            SystemClock.sleep(100)
        } while (SystemClock.uptimeMillis() < deadline)
        fun describe(node: AccessibilityNodeInfo?, depth: Int = 0): String {
            if (node == null || depth > 20) return ""
            return "${node.className}:${node.text}:${node.contentDescription}:${node.isVisibleToUser} " +
                (0 until node.childCount).joinToString("") { describe(node.getChild(it), depth + 1) }
        }
        throw AssertionError("Visible text not found: $text; tree=${describe(automation.rootInActiveWindow)}")
    }

    fun click(text: String) {
        var current: AccessibilityNodeInfo? = node(text)
        while (current != null && !current.isClickable) current = current.parent
        assertTrue("Cannot click $text", current?.performAction(AccessibilityNodeInfo.ACTION_CLICK) == true)
    }

    fun close() {
        activity?.let { instrumentation.runOnMainSync { it.finish() } }
    }
}

class CleanLibraryTest {
    private val smoke = LibrarySmoke()

    @After fun close() = smoke.close()

    @Test fun emptyLibraryOffersSetup() {
        smoke.launch()
        smoke.node(origamiEmptyState(OrigamiEmptyKind.NO_MACHINES).title)
        smoke.node(origamiEmptyState(OrigamiEmptyKind.NO_MACHINES).sentence)
        smoke.click(origamiUiString(OrigamiUiString.NEW_MACHINE))
        smoke.node(origamiTransferLabel(OrigamiTransferLabel.CHOOSE_ROM))
        smoke.node(origamiTransferLabel(OrigamiTransferLabel.CHOOSE_DISK))
    }
}
