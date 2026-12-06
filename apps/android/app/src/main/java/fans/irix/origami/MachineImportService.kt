package fans.irix.origami

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.Uri
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import java.util.concurrent.Executors
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiUiString

internal class MachineImportService : Service() {
    companion object {
        const val START = "fans.irix.origami.IMPORT_START"
        const val CANCEL = "fans.irix.origami.IMPORT_CANCEL"
        const val RUN_ID = "import-run"
        const val OPEN_IMPORT = "open-import"
    }

    private val main = Handler(Looper.getMainLooper())
    private val worker = Executors.newSingleThreadExecutor()
    private lateinit var controller: MachineImportViewModel
    private lateinit var notifier: TransferNotification
    private var runId: String? = null
    private var destroyed = false
    private var lastStartId = 0

    override fun onCreate() {
        super.onCreate()
        controller = MachineImportViewModel.get(application)
        notifier = TransferNotification(this, controller)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        lastStartId = startId
        val id = intent?.getStringExtra(RUN_ID)
        if (intent?.action == CANCEL) {
            if (id != null) controller.cancel(id)
            if (id != null && runId == id && controller.isCurrent(id)) {
                getSystemService(NotificationManager::class.java).notify(TransferNotification.ID, notifier.notification(id, null))
            }
            if (runId == null || !controller.isCurrent(runId!!)) stopSelfResult(startId)
            return START_NOT_STICKY
        }
        if (intent?.action == START) {
            // startForegroundService requires startForeground even if the run is already gone.
            try {
                startForeground(TransferNotification.ID, notifier.notification(id, null), ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
            } catch (failure: Exception) {
                if (id != null) controller.foregroundFailed(id, failure)
                stopSelfResult(startId)
                return START_NOT_STICKY
            }
        }
        if (intent?.action != START || id == null || !controller.isCurrent(id)) {
            if (intent?.action == START && (runId == null || !controller.isCurrent(runId!!))) stopForeground(STOP_FOREGROUND_REMOVE)
            if (runId == null || !controller.isCurrent(runId!!)) stopSelfResult(startId)
            return START_NOT_STICKY
        }
        runId = id
        controller.activate(id)
        update(id)
        if (!controller.isCurrent(id)) stopSelfResult(startId)
        return START_NOT_STICKY
    }

    private fun update(id: String) {
        worker.execute {
            val progress = controller.progress()
            main.post {
                if (destroyed || runId != id) return@post
                if (!controller.isCurrent(id)) {
                    stopSelfResult(lastStartId)
                } else {
                    getSystemService(NotificationManager::class.java).notify(TransferNotification.ID, notifier.notification(id, progress))
                    main.postDelayed({ if (!destroyed && runId == id) update(id) }, 1000)
                }
            }
        }
    }

    override fun onTimeout(startId: Int, fgsType: Int) {
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelfResult(lastStartId)
        runId?.let(controller::cancel)
    }

    override fun onDestroy() {
        destroyed = true
        runId?.let(controller::cancel)
        worker.shutdown()
        super.onDestroy()
    }

    override fun onBind(intent: Intent?): IBinder? = null
}
