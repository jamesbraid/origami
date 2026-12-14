package fans.irix.origami

import android.content.ComponentName
import android.content.pm.PackageManager
import android.content.Intent
import android.app.job.JobScheduler
import android.app.Application
import android.net.Uri
import android.os.Build
import android.os.Handler
import android.os.Looper
import androidx.test.core.app.ActivityScenario
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Test
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

class ReadyDownloadJobInstrumentedTest {
    @Test fun userInitiatedJobServiceIsRegisteredWithSystemBindingPermission() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val component = ComponentName(context.packageName, "fans.irix.origami.ReadyDownloadJobService")
        @Suppress("DEPRECATION")
        val service = context.packageManager.getServiceInfo(component, 0)
        assertEquals("android.permission.BIND_JOB_SERVICE", service.permission)
        assertFalse(service.exported)
    }

    @Test fun jobCarriesRunAndFirmwareGrant() {
        assumeTrue(Build.VERSION.SDK_INT >= 34)
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val uri = Uri.parse("content://example/firmware")
        val job = ReadyDownloadJob.build(context, "run-123", uri)
        assertTrue(job.isUserInitiated)
        assertFalse(job.isPersisted)
        assertEquals("run-123", job.extras.getString("run-id"))
        assertEquals(uri, job.clipData?.getItemAt(0)?.uri)
        assertEquals(Intent.FLAG_GRANT_READ_URI_PERMISSION, job.clipGrantFlags)
        val next = ReadyDownloadJob.build(context, "run-456", null)
        assertTrue(job.extras.getInt("notification-id") != next.extras.getInt("notification-id"))
    }

    @Test fun guestAndReadyDownloadNotificationsHaveDisjointIds() {
        assumeTrue(Build.VERSION.SDK_INT >= 34)
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val sessions = SessionRecords { error("unexpected DNS server") }
        val ids = mutableSetOf(1, 2)
        repeat(64) { attempt ->
            val guest = requireNotNull(sessions.begin("guest-$attempt"))
            val job = ReadyDownloadJob.build(context, "run-$attempt", null)
            val jobId = job.extras.getInt("notification-id")
            assertTrue("reused guest notification ID ${guest.notificationId}", ids.add(guest.notificationId))
            assertTrue("reused Ready download notification ID $jobId", ids.add(jobId))
            assertEquals(jobId, job.extras.getInt("notification-id"))
        }
    }

    @Test fun queuedCancellationAndStaleRunIdsDoNotAffectTheNextTransfer() {
        val state = MachineImportState()
        assertTrue(state.begin("first"))
        assertTrue(state.cancel("first"))
        assertFalse(state.isCurrent("other"))
        state.complete(MachineImportResult.Cancelled())
        val finished = state.status.value as MachineImportStatus.Finished
        assertTrue(state.consume(finished))
        assertTrue(state.begin("second"))
        assertFalse(state.cancel("first"))
        assertTrue(state.isCurrent("second"))
    }

    @Test fun schedulerAcceptsAUserInitiatedJobFromTheVisibleApp() {
        assumeTrue(Build.VERSION.SDK_INT >= 34)
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        ActivityScenario.launch(MainActivity::class.java).use {
            try {
                ReadyDownloadJob.schedule(context, "no-such-run", null)
            } finally {
                context.getSystemService(JobScheduler::class.java).cancel(ReadyDownloadJob.ID)
            }
        }
    }

    @Test fun queuedCancellationWinsOverConcurrentActivation() {
        assumeTrue(Build.VERSION.SDK_INT >= 34)
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val controller = MachineImportViewModel.get(context.applicationContext as Application)
        ActivityScenario.launch(MainActivity::class.java).use {
            val entered = CountDownLatch(1)
            val finished = CountDownLatch(1)
            val mainHeld = CountDownLatch(1)
            val release = CountDownLatch(1)
            lateinit var worker: Thread
            // The visible activity consumes a Finished status on the main thread; hold that thread until we have read it.
            Handler(Looper.getMainLooper()).post {
                mainHeld.countDown()
                release.await(30, TimeUnit.SECONDS)
            }
            assertTrue(mainHeld.await(5, TimeUnit.SECONDS))
            try {
                synchronized(controller) {
                    assertTrue(controller.startReady("queued", "fake.1", "fake", "unused", null))
                    val job = requireNotNull(context.getSystemService(JobScheduler::class.java).getPendingJob(ReadyDownloadJob.ID))
                    val id = requireNotNull(job.extras.getString("run-id"))
                    worker = Thread {
                        entered.countDown()
                        controller.activate(id)
                        finished.countDown()
                    }.apply { start() }
                    assertTrue(entered.await(5, TimeUnit.SECONDS))
                    assertFalse(finished.await(100, TimeUnit.MILLISECONDS))
                    controller.cancel(id)
                }
                assertTrue(finished.await(5, TimeUnit.SECONDS))
                worker.join()
                val result = controller.status.value as MachineImportStatus.Finished
                assertTrue(result.result is MachineImportResult.Cancelled)
                assertTrue(controller.consume(result))
            } finally {
                release.countDown()
            }
        }
    }
}
