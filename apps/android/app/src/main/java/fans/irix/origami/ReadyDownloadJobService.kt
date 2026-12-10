package fans.irix.origami

import android.app.NotificationManager
import android.app.job.JobInfo
import android.app.job.JobParameters
import android.app.job.JobScheduler
import android.app.job.JobService
import android.content.ClipData
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.os.PersistableBundle
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicInteger
import uniffi.origami_ffi.OrigamiAndroidError
import uniffi.origami_ffi.origamiAndroidError

internal object ReadyDownloadJob {
    const val ID = 3
    private const val RUN_ID = "run-id"
    private const val NOTIFICATION_ID = "notification-id"
    // Job extras can outlive the process and its guest notification counter.
    private val nextNotificationId = AtomicInteger(1001)

    fun build(context: Context, id: String, prom: Uri?): JobInfo {
        val extras = PersistableBundle().apply {
            putString(RUN_ID, id)
            putInt(NOTIFICATION_ID, nextNotificationId.getAndAdd(2))
        }
        val builder = JobInfo.Builder(ID, ComponentName(context, ReadyDownloadJobService::class.java))
            .setRequiredNetworkType(JobInfo.NETWORK_TYPE_ANY)
            .setUserInitiated(true)
            .setExtras(extras)
        if (prom != null) builder.setClipData(ClipData.newRawUri("firmware", prom), Intent.FLAG_GRANT_READ_URI_PERMISSION)
        return builder.build()
    }

    fun runId(params: JobParameters): String? = params.extras.getString(RUN_ID)
    fun notificationId(params: JobParameters): Int = params.extras.getInt(NOTIFICATION_ID)

    fun schedule(context: Context, id: String, prom: Uri?) {
        check(context.getSystemService(JobScheduler::class.java).schedule(build(context, id, prom)) == JobScheduler.RESULT_SUCCESS) {
            origamiAndroidError(OrigamiAndroidError.COULD_NOT_TRANSFER_THE_MACHINE)
        }
    }
}

internal class ReadyDownloadJobService : JobService() {
    private val main = Handler(Looper.getMainLooper())
    private val worker = Executors.newSingleThreadExecutor()
    private lateinit var controller: MachineImportViewModel
    private lateinit var notifier: TransferNotification
    private var currentId: String? = null

    override fun onCreate() {
        super.onCreate()
        controller = MachineImportViewModel.get(application)
        notifier = TransferNotification(this, controller)
    }

    override fun onStartJob(params: JobParameters): Boolean {
        val id = ReadyDownloadJob.runId(params) ?: return false
        if (!controller.isCurrent(id)) return false
        currentId = id
        try {
            setNotification(params, ReadyDownloadJob.notificationId(params), notifier.notification(id, null), JOB_END_NOTIFICATION_POLICY_REMOVE)
        } catch (failure: Exception) {
            currentId = null
            controller.foregroundFailed(id, failure)
            return false
        }
        controller.activate(id)
        update(params, id)
        return true
    }

    private fun update(params: JobParameters, id: String) {
        worker.execute {
            val progress = controller.progress()
            main.post {
                if (currentId != id) return@post
                if (!controller.isCurrent(id)) {
                    currentId = null
                    jobFinished(params, false)
                } else {
                    getSystemService(NotificationManager::class.java).notify(ReadyDownloadJob.notificationId(params), notifier.notification(id, progress))
                    main.postDelayed({ if (currentId == id) update(params, id) }, 1000)
                }
            }
        }
    }

    override fun onStopJob(params: JobParameters): Boolean {
        val id = ReadyDownloadJob.runId(params)
        if (id != null && currentId == id) {
            currentId = null
            controller.cancel(id)
        }
        return false
    }

    override fun onDestroy() {
        currentId?.let(controller::cancel)
        currentId = null
        worker.shutdown()
        super.onDestroy()
    }
}
