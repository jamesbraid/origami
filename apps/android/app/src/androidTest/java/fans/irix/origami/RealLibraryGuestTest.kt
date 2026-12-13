package fans.irix.origami

import android.Manifest
import android.content.Intent
import android.content.ComponentName
import android.content.Context
import android.content.ServiceConnection
import android.content.pm.PackageManager
import android.graphics.Rect
import android.os.Build
import android.os.IBinder
import android.os.SystemClock
import android.util.Log
import android.view.accessibility.AccessibilityNodeInfo
import android.view.View
import android.view.ViewGroup
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Test
import uniffi.origami_ffi.OrigamiCore
import uniffi.origami_ffi.OrigamiDisplayCounters
import uniffi.origami_ffi.OrigamiCreateRequest
import uniffi.origami_ffi.OrigamiOperationState
import uniffi.origami_ffi.OrigamiSystemDisk
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiUiString
import uniffi.origami_ffi.OrigamiAlertText
import uniffi.origami_ffi.origamiAlertText

class RealLibraryGuestTest {
    @Test fun libraryStartsShowsAndStopsGuest() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val args = InstrumentationRegistry.getArguments()
        val product = args.getString("privateUiGuest")
        assumeTrue(product == "indy" || product == "octane2")
        val context = instrumentation.targetContext
        val engine = if (product == "indy") "iris" else "qemu"
        val fixture = File(context.filesDir, "fixture")
        val prom = File(fixture, if (product == "indy") "ip24prom.bin" else "ip30prom.bin")
        val disk = File(fixture, if (product == "indy") "indy.chd" else "octane.chd")
        assertTrue("PROM fixture missing", prom.isFile)
        assertTrue("disk fixture missing", disk.isFile)
        val name = "UI $product ${System.nanoTime()}"
        val root = File(context.filesDir, "machines")
        val data = File(context.filesDir, "qemu")
        val digest = copyQemuRuntimeData(context.assets, data)
        val key = openAndroidCore(root.absolutePath, context.applicationInfo.nativeLibraryDir,
            data.absolutePath, digest, context.cacheDir.absolutePath, null).use { core ->
            try {
                val offering = core.catalogue().first { it.engine == engine && it.id == "$product.1" && it.hasDisplay }
                core.checkAndroidMedia(disk.absolutePath, prom.absolutePath, offering.id, engine)
                core.createAndroidMachine(OrigamiCreateRequest(
                    name, offering.id, null, null, prom.absolutePath, null, engine,
                    OrigamiSystemDisk.Image(disk.absolutePath, true, true), null,
                )).use { operation ->
                    assertEquals("create fixture", OrigamiOperationState.Succeeded, operation.wait(300_000uL))
                    requireNotNull(operation.resultMachine())
                }
            } finally {
                core.shutdown()
            }
        }
        Log.i("OrigamiUiGuest", "created machine $key")
        val preferences = context.getSharedPreferences(PreferenceKeys.FILE, Context.MODE_PRIVATE)
        val previousCopyMode = preferences.getBoolean(PreferenceKeys.COPY_MODE, false)
        assertTrue("could not select hardware display", preferences.edit().putBoolean(PreferenceKeys.COPY_MODE, false).commit())
        val smoke = LibrarySmoke()
        val automation = instrumentation.uiAutomation
        fun find(node: AccessibilityNodeInfo?, predicate: (AccessibilityNodeInfo) -> Boolean): AccessibilityNodeInfo? {
            if (node == null) return null
            if (node.isVisibleToUser && predicate(node)) return node
            for (index in 0 until node.childCount) find(node.getChild(index), predicate)?.let { return it }
            return null
        }
        fun waitFor(description: String, seconds: Long, predicate: (AccessibilityNodeInfo) -> Boolean): AccessibilityNodeInfo {
            val deadline = SystemClock.uptimeMillis() + seconds * 1000
            do {
                val roots = automation.windows.mapNotNull { it.root } + listOfNotNull(automation.rootInActiveWindow)
                roots.forEach { find(it, predicate)?.let { match -> return match } }
                SystemClock.sleep(100)
            } while (SystemClock.uptimeMillis() < deadline)
            throw AssertionError("Timed out waiting for $description; root=${automation.rootInActiveWindow}")
        }
        fun click(node: AccessibilityNodeInfo) {
            var target: AccessibilityNodeInfo? = node
            while (target != null && !target.isClickable) target = target.parent
            assertTrue("could not click ${node.text}", target?.performAction(AccessibilityNodeInfo.ACTION_CLICK) == true)
        }
        var started = false
        try {
            smoke.launch()
            click(waitFor("fixture machine", 60) { it.text?.toString() == name })
            val start = origamiUiString(OrigamiUiString.START)
            click(waitFor("Start available", 30) { it.text?.toString() == start && it.isEnabled })
            started = true
            if (!preferences.getBoolean(PreferenceKeys.POWER_NOTE_SEEN, false)) {
                smoke.click(origamiUiString(OrigamiUiString.OK))
            }
            if (Build.VERSION.SDK_INT >= 33 &&
                context.checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED &&
                !preferences.getBoolean(PreferenceKeys.NOTIFICATION_EXPLAINED, false)) {
                smoke.click(origamiAlertText(OrigamiAlertText.NOT_NOW))
            }
            val bounds = screenBounds(instrumentation, requireNotNull(smoke.activity))
            assertChangingGuestPixels(automation, bounds)
            assertHardwareCounters(context, key)
            val power = origamiUiString(OrigamiUiString.POWER_OFF)
            val more = origamiUiString(OrigamiUiString.MORE)
            val control = waitFor("screen power control", 30) {
                val description = it.contentDescription?.toString()
                description == power || description == more
            }
            val toolbarCollapsed = control.contentDescription?.toString() == more
            click(control)
            if (toolbarCollapsed) {
                click(waitFor("screen power icon", 30) { it.contentDescription?.toString() == power })
            }
            smoke.click(power)
            smoke.click(origamiUiString(OrigamiUiString.POWER_OFF))
            waitFor("machine stopped", 180) { it.text?.toString() == start && it.isEnabled }
            started = false
        } finally {
            if (started) {
                context.startService(Intent(context, SessionService::class.java).setAction(SessionService.ACTION_STOP)
                    .putExtra(SessionService.EXTRA_MACHINE, key))
            }
            smoke.close()
            preferences.edit().putBoolean(PreferenceKeys.COPY_MODE, previousCopyMode).commit()
        }
    }

    private fun screenBounds(instrumentation: android.app.Instrumentation, activity: android.app.Activity): Rect {
        var bounds: Rect? = null
        val deadline = SystemClock.uptimeMillis() + 180_000
        while (bounds == null && SystemClock.uptimeMillis() < deadline) {
            instrumentation.runOnMainSync {
                fun find(view: View): FrameSurface? {
                    if (view is FrameSurface) return view
                    if (view is ViewGroup) for (index in 0 until view.childCount) {
                        find(view.getChildAt(index))?.let { return it }
                    }
                    return null
                }
                find(activity.window.decorView)?.let { surface ->
                    if (surface.isShown && surface.width > 0 && surface.height > 0) {
                        val location = IntArray(2)
                        surface.getLocationOnScreen(location)
                        bounds = Rect(location[0], location[1], location[0] + surface.width, location[1] + surface.height)
                    }
                }
            }
            if (bounds == null) SystemClock.sleep(100)
        }
        return requireNotNull(bounds) { "screen surface did not appear" }
    }

    private fun assertChangingGuestPixels(automation: android.app.UiAutomation, bounds: Rect) {
        assertTrue("screen has no visible area", bounds.width() > 0 && bounds.height() > 0)
        val deadline = SystemClock.uptimeMillis() + 120_000
        var first: IntArray? = null
        while (SystemClock.uptimeMillis() < deadline) {
            val bitmap = automation.takeScreenshot()
            if (bitmap != null) {
                try {
                    val pixels = IntArray(32 * 32) { index ->
                        val x = bounds.left + bounds.width() / 4 + (index % 32) * bounds.width() / 64
                        val y = bounds.top + bounds.height() / 4 + (index / 32) * bounds.height() / 64
                        bitmap.getPixel(x.coerceIn(0, bitmap.width - 1), y.coerceIn(0, bitmap.height - 1))
                    }
                    if (pixels.any { it != pixels[0] }) {
                        val previous = first
                        if (previous == null) first = pixels
                        else if (!previous.contentEquals(pixels)) return
                    }
                } finally {
                    bitmap.recycle()
                }
            }
            SystemClock.sleep(250)
        }
        throw AssertionError("two distinct nonuniform guest pictures were not visible")
    }

    private fun assertHardwareCounters(context: Context, key: String) {
        val connected = CountDownLatch(1)
        var binder: SessionService.LocalBinder? = null
        val connection = object : ServiceConnection {
            override fun onServiceConnected(name: ComponentName, service: IBinder) {
                binder = service as SessionService.LocalBinder
                connected.countDown()
            }
            override fun onServiceDisconnected(name: ComponentName) { binder = null }
        }
        assertTrue("could not bind session service", context.bindService(Intent(context, SessionService::class.java), connection, Context.BIND_AUTO_CREATE))
        try {
            assertTrue("session service did not connect", connected.await(30, TimeUnit.SECONDS))
            val finished = CountDownLatch(1)
            val counters = AtomicReference<OrigamiDisplayCounters?>()
            val error = AtomicReference<Exception?>()
            requireNotNull(binder).withCore(onFailure = { error.set(it); finished.countDown() }) { core ->
                core.openMachine(key).use { counters.set(it.androidDisplayCounters()) }
                finished.countDown()
            }
            assertTrue("display counters timed out", finished.await(30, TimeUnit.SECONDS))
            error.get()?.let { throw AssertionError("could not read display counters", it) }
            val observed = requireNotNull(counters.get()) { "display counters unavailable" }
            Log.i("OrigamiUiGuest", "display counters $observed")
            assertTrue("no display scanlines imported", observed.importedLines > 0uL)
            assertEquals("viewer copied pixel bytes", 0uL, observed.copiedBytes)
        } finally {
            context.unbindService(connection)
        }
    }
}
