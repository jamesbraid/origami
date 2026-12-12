package fans.irix.origami

import android.app.ActivityManager
import android.app.NotificationManager
import android.content.Intent
import android.os.Process
import android.os.Build
import android.view.accessibility.AccessibilityNodeInfo
import androidx.activity.result.ActivityResultLauncher
import androidx.activity.result.contract.ActivityResultContracts
import android.net.Uri
import android.os.SystemClock
import androidx.test.core.app.ActivityScenario
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.util.UUID
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.Test
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiUiString
import uniffi.origami_ffi.OrigamiTransferLabel
import uniffi.origami_ffi.origamiTransferLabel

class MachineImportForegroundTest {
    private val instrumentation = InstrumentationRegistry.getInstrumentation()
    private val context = instrumentation.targetContext
    private val manager = context.getSystemService(NotificationManager::class.java)
    private val fixture = "content://${instrumentation.context.packageName}.media.fixture.provider"

    // Select one method with -e class ...#method and -e foregroundImport true.
    // Set its notification permission, disk name or timeout precondition first.
    @Before fun requireExplicitCase() {
        val args = InstrumentationRegistry.getArguments()
        assumeTrue(args.getString("foregroundImport") == "true")
        val selected = args.getString("class").orEmpty()
        assumeTrue(selected.startsWith("${javaClass.name}#") && !selected.contains(','))
    }

    // Pass an indexed synthetic .img filename with -e import_disk_name.
    @Test fun filesGrantSurvivesActivityCloseAndCompletesImport() {
        val diskName = InstrumentationRegistry.getArguments().getString("import_disk_name")
        assumeTrue("needs -e import_disk_name, a synthetic image already in the Files app's Downloads", diskName != null)
        requireNotNull(diskName)
        val staging = File(context.filesDir, "media-staging")
        val before = staging.listFiles()?.map { it.name }.orEmpty().toSet()
        val result = CountDownLatch(1)
        var selected: Uri? = null
        lateinit var launcher: ActivityResultLauncher<Array<String>>
        lateinit var controller: MachineImportViewModel
        val name = "files-${UUID.randomUUID()}"
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                controller = MachineImportViewModel.get(activity.application)
                launcher = activity.activityResultRegistry.register("import-test", ActivityResultContracts.OpenDocument()) {
                    selected = it
                    result.countDown()
                }
                launcher.launch(arrayOf("*/*"))
            }
            var openedDownloads = false
            await("Files did not show the synthetic image", 15000) {
                val root = instrumentation.uiAutomation.rootInActiveWindow ?: return@await false
                val node = root.findAccessibilityNodeInfosByText(diskName).firstOrNull()
                if (node != null) return@await clickNode(node)
                if (!openedDownloads) {
                    val downloads = root.findAccessibilityNodeInfosByText("Downloads").firstOrNull()
                    if (downloads != null) openedDownloads = clickNode(downloads)
                }
                false
            }
            assertTrue("Files selection timed out", result.await(10, TimeUnit.SECONDS))
            val disk = requireNotNull(selected)
            assertTrue("selected document grant is missing", context.checkUriPermission(
                disk, Process.myPid(), Process.myUid(), Intent.FLAG_GRANT_READ_URI_PERMISSION,
            ) == android.content.pm.PackageManager.PERMISSION_GRANTED)
            scenario.onActivity {
                launcher.unregister()
                controller.start(name, "fake.1", "fake", Uri.parse("$fixture/stall"), disk)
            }
            awaitStage(staging, before)
        }
        await("Files import did not finish", 30000) { controller.status.value is MachineImportStatus.Finished }
        val finished = (controller.status.value as MachineImportStatus.Finished).result
        assertTrue("Files import failed: ${(finished as? MachineImportResult.Failed)?.message}", finished is MachineImportResult.Created)
        assertTrue("machine was not published", File(context.filesDir, "machines/$name").isDirectory)
        instrumentation.runOnMainSync { controller.consume(finished) }
    }

    private fun nodeText(node: AccessibilityNodeInfo): String {
        val parts = mutableListOf<String>()
        node.text?.takeIf { it.isNotBlank() }?.let { parts.add(it.toString()) }
        for (index in 0 until node.childCount) node.getChild(index)?.let { parts.add(nodeText(it)) }
        return parts.filter { it.isNotBlank() }.joinToString(" | ")
    }

    private fun clickNode(node: AccessibilityNodeInfo): Boolean {
        var current: AccessibilityNodeInfo? = node
        while (current != null) {
            if (current.isClickable && current.performAction(AccessibilityNodeInfo.ACTION_CLICK)) return true
            current = current.parent
        }
        return false
    }

    @Test fun notificationOpensAndCancelsAStalledImport() {
        instrumentation.uiAutomation.grantRuntimePermission(context.packageName, android.Manifest.permission.POST_NOTIFICATIONS)
        assertTrue("notifications must be granted for this test", manager.areNotificationsEnabled())
        val staging = File(context.filesDir, "media-staging")
        val before = staging.listFiles()?.map { it.name }.orEmpty().toSet()
        var controller: MachineImportViewModel? = null
        val scenario = ActivityScenario.launch(MainActivity::class.java)
        try {
            scenario.onActivity { activity ->
                controller = MachineImportViewModel.get(activity.application)
                controller!!.start("notify-${UUID.randomUUID()}", "fake.1", "fake", Uri.parse("$fixture/notify-stall"), Uri.parse("$fixture/full"))
            }
            val stage = awaitStage(staging, before)
            val posted = awaitNotification()
            val monitor = instrumentation.addMonitor(MainActivity::class.java.name, null, false)
            scenario.close()
            // The system lets a tap start the activity from the background; a send from the app's own process needs this opt-in.
            val allowed = android.app.ActivityOptions.makeBasic().apply {
                if (Build.VERSION.SDK_INT >= 34) setPendingIntentBackgroundActivityStartMode(
                    android.app.ActivityOptions.MODE_BACKGROUND_ACTIVITY_START_ALLOWED)
            }.toBundle()
            posted.notification.contentIntent.send(context, 0, null, null, null, null, allowed)
            val opened = instrumentation.waitForMonitorWithTimeout(monitor, 5000)
            assertNotNull("notification did not open the app", opened)
            val roots = linkedSetOf<String>()
            try {
                await("notification did not reopen import progress") {
                    val root = instrumentation.uiAutomation.rootInActiveWindow ?: return@await false
                    val text = nodeText(root)
                    roots.add("${root.packageName}: $text")
                    root.packageName == context.packageName && text.contains(origamiTransferLabel(OrigamiTransferLabel.CREATING_MACHINE))
                }
            } catch (failure: AssertionError) {
                throw AssertionError("$failure; state=${controller?.status?.value}; roots=$roots", failure)
            }
            instrumentation.removeMonitor(monitor)
            val cancel = posted.notification.actions.first { it.title.toString() == origamiUiString(OrigamiUiString.CANCEL) }
            cancel.actionIntent.send()
            await("cancelled stage remains") { !stage.exists() }
            opened?.finish()
        } finally {
            controller?.let { instrumentation.runOnMainSync { it.cancel() } }
            scenario.close()
        }
    }

    // Revoke POST_NOTIFICATIONS from the test app before this case.
    @Test fun deniedNotificationPermissionStillRunsForegroundImport() {
        assertFalse("notifications must be denied for this test", manager.areNotificationsEnabled())
        val staging = File(context.filesDir, "media-staging")
        val before = staging.listFiles()?.map { it.name }.orEmpty().toSet()
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            lateinit var controller: MachineImportViewModel
            scenario.onActivity { activity ->
                controller = MachineImportViewModel.get(activity.application)
                controller.start("denied-${UUID.randomUUID()}", "fake.1", "fake", Uri.parse("$fixture/stall"), Uri.parse("$fixture/full"))
            }
            val stage = awaitStage(staging, before)
            val activityManager = context.getSystemService(ActivityManager::class.java)
            await("import service did not enter foreground") {
                activityManager.getRunningServices(50).any {
                    it.service.className == MachineImportService::class.java.name &&
                        it.flags and ActivityManager.RunningServiceInfo.FLAG_FOREGROUND != 0
                }
            }
            assertTrue(controller.status.value.active)
            scenario.onActivity { controller.cancel() }
            await("cancelled stage remains") { !stage.exists() }
        }
    }

    @Test fun blockedProviderCancellationDoesNotBlockMainThread() {
        resetCancelState()
        val staging = File(context.filesDir, "media-staging")
        val before = staging.listFiles()?.map { it.name }.orEmpty().toSet()
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            lateinit var controller: MachineImportViewModel
            scenario.onActivity { activity ->
                controller = MachineImportViewModel.get(activity.application)
                controller.start("blocked-${UUID.randomUUID()}", "fake.1", "fake", Uri.parse("$fixture/cancel-stall"), Uri.parse("$fixture/full"))
            }
            await("provider did not open") { cancelState(0) }
            val started = SystemClock.uptimeMillis()
            scenario.onActivity { controller.cancel() }
            assertTrue("cancellation blocked the main thread", SystemClock.uptimeMillis() - started < 2000)
            await("provider cancellation listener did not run") { cancelState(1) }
            await("cancelled stage remains", 15000) {
                staging.listFiles()?.none { it.name !in before } != false
            }
        }
    }

    // Set data_sync_fgs_timeout_duration to 5000 ms and restore it afterward.
    @Test fun serviceTimeoutStopsForegroundBeforeBlockedCancellation() {
        assumeTrue(Build.VERSION.SDK_INT >= 35)
        resetCancelState()
        val staging = File(context.filesDir, "media-staging")
        val before = staging.listFiles()?.map { it.name }.orEmpty().toSet()
        lateinit var controller: MachineImportViewModel
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            scenario.onActivity { activity ->
                controller = MachineImportViewModel.get(activity.application)
                controller.start("timeout-${UUID.randomUUID()}", "fake.1", "fake", Uri.parse("$fixture/cancel-stall"), Uri.parse("$fixture/full"))
            }
            await("provider did not open") { cancelState(0) }
        }
        try {
            await("service timeout did not cancel the provider", 15000) { cancelState(1) }
            val mainReturned = CountDownLatch(1)
            android.os.Handler(android.os.Looper.getMainLooper()).post { mainReturned.countDown() }
            assertTrue("main thread blocked during timeout", mainReturned.await(1, TimeUnit.SECONDS))
            val activityManager = context.getSystemService(ActivityManager::class.java)
            await("timed-out service remains foreground", 2000) {
                activityManager.getRunningServices(50).none {
                    it.service.className == MachineImportService::class.java.name &&
                        it.flags and ActivityManager.RunningServiceInfo.FLAG_FOREGROUND != 0
                }
            }
            await("timed-out stage remains", 15000) {
                staging.listFiles()?.none { it.name !in before } != false
            }
        } finally {
            instrumentation.runOnMainSync { controller.cancel() }
        }
    }

    private fun resetCancelState() {
        context.contentResolver.query(Uri.parse("$fixture/cancel-reset"), null, null, null, null)?.close()
    }

    private fun cancelState(column: Int): Boolean = context.contentResolver.query(
        Uri.parse("$fixture/cancel-state"), null, null, null, null,
    )?.use { it.moveToFirst() && it.getInt(column) == 1 } == true

    private fun awaitStage(root: File, before: Set<String>): File {
        var stage: File? = null
        await("provider did not begin staging") {
            stage = root.listFiles()?.firstOrNull { it.name !in before && File(it, "rom.partial").length() == 1L }
            stage != null
        }
        return requireNotNull(stage)
    }

    private fun awaitNotification(): android.service.notification.StatusBarNotification {
        var result: android.service.notification.StatusBarNotification? = null
        await("import notification not posted") {
            result = manager.activeNotifications.firstOrNull { it.id == 2 }
            result != null
        }
        return requireNotNull(result)
    }

    private fun await(message: String, timeout: Long = 8000, condition: () -> Boolean) {
        val deadline = SystemClock.uptimeMillis() + timeout
        var met = condition()
        while (!met && SystemClock.uptimeMillis() < deadline) {
            SystemClock.sleep(20)
            met = condition()
        }
        assertTrue(message, met)
    }
}
