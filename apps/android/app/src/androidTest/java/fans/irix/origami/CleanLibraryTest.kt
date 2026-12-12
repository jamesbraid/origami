package fans.irix.origami

import android.accessibilityservice.AccessibilityServiceInfo
import android.app.Activity
import android.app.Instrumentation
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.os.IBinder
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import android.os.SystemClock
import android.view.accessibility.AccessibilityNodeInfo
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.origami_ffi.OrigamiEmptyKind
import uniffi.origami_ffi.OrigamiMachineState
import uniffi.origami_ffi.OrigamiStopKind
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiEmptyState
import uniffi.origami_ffi.origamiRequiresLocalProm
import uniffi.origami_ffi.origamiUiString
import uniffi.origami_ffi.OrigamiTransferLabel
import uniffi.origami_ffi.origamiTransferLabel

internal class LibrarySmoke {
    private val instrumentation: Instrumentation = InstrumentationRegistry.getInstrumentation()
    private val automation = instrumentation.uiAutomation
    internal var activity: Activity? = null
        private set

    /** Machines other tests made in this process would hide the empty library, so they are stopped and removed first. */
    private fun removeEveryMachine() {
        val context = instrumentation.targetContext
        val connected = CountDownLatch(1)
        var binder: SessionService.LocalBinder? = null
        val connection = object : ServiceConnection {
            override fun onServiceConnected(name: ComponentName, service: IBinder) {
                binder = service as SessionService.LocalBinder
                connected.countDown()
            }
            override fun onServiceDisconnected(name: ComponentName) = Unit
        }
        assertTrue(context.bindService(Intent(context, SessionService::class.java), connection, Context.BIND_AUTO_CREATE))
        try {
            assertTrue("service did not connect", connected.await(10, TimeUnit.SECONDS))
            val removed = CountDownLatch(1)
            binder!!.withCore { core ->
                for (machine in core.listMachines()) {
                    if (machine.state != OrigamiMachineState.NOT_RUNNING) {
                        core.openMachine(machine.key).use { it.stop(OrigamiStopKind.FORCE).wait(10_000uL) }
                    }
                    core.removeMachine(machine.key)
                }
                removed.countDown()
            }
            assertTrue("machines were not removed", removed.await(30, TimeUnit.SECONDS))
        } finally {
            context.unbindService(connection)
        }
    }

    fun launch() {
        removeEveryMachine()
        automation.serviceInfo = automation.serviceInfo.apply {
            flags = flags or AccessibilityServiceInfo.FLAG_INCLUDE_NOT_IMPORTANT_VIEWS or
                AccessibilityServiceInfo.FLAG_RETRIEVE_INTERACTIVE_WINDOWS
        }
        val context = instrumentation.targetContext
        activity = instrumentation.startActivitySync(
            Intent(context, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
        )
    }

    /** The node showing or described by [text], or null. A node below the fold is scrolled into view, composing it if the list is lazy. */
    private fun scrollable(node: AccessibilityNodeInfo?): AccessibilityNodeInfo? {
        if (node == null) return null
        for (index in 0 until node.childCount) scrollable(node.getChild(index))?.let { return it }
        return node.takeIf { it.isScrollable && it.isVisibleToUser }
    }

    fun nodeOrNull(text: String, waitMillis: Long = 30_000): AccessibilityNodeInfo? {
        fun find(node: AccessibilityNodeInfo?): AccessibilityNodeInfo? {
            if (node == null) return null
            if (node.text?.toString() == text || node.contentDescription?.toString() == text) return node
            for (index in 0 until node.childCount) {
                find(node.getChild(index))?.let { return it }
            }
            return null
        }
        val deadline = SystemClock.uptimeMillis() + waitMillis
        do {
            val roots = automation.windows.mapNotNull { it.root } + listOfNotNull(automation.rootInActiveWindow)
            for (root in roots) {
                val found = find(root)
                if (found == null) {
                    scrollable(root)?.performAction(AccessibilityNodeInfo.ACTION_SCROLL_FORWARD)
                    continue
                }
                if (!found.isVisibleToUser) found.performAction(AccessibilityNodeInfo.AccessibilityAction.ACTION_SHOW_ON_SCREEN.id)
                if (found.refresh() && found.isVisibleToUser) return found
            }
            SystemClock.sleep(100)
        } while (SystemClock.uptimeMillis() < deadline)
        return null
    }

    fun node(text: String): AccessibilityNodeInfo = nodeOrNull(text) ?: run {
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

    /** The form offers a firmware file exactly for the engines that need one; the tests run on the fake engine. */
    fun assertRomChoice() {
        val offered = nodeOrNull(origamiTransferLabel(OrigamiTransferLabel.CHOOSE_ROM), waitMillis = 1_000) != null
        assertEquals("firmware choice offered", origamiRequiresLocalProm("fake"), offered)
    }

    val expanded get() = activity!!.resources.configuration.screenWidthDp >= 600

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
        smoke.node(origamiTransferLabel(OrigamiTransferLabel.CHOOSE_DISK))
        smoke.assertRomChoice()
    }
}
