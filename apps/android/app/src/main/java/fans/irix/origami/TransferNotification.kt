package fans.irix.origami

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.net.Uri
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiUiString
import uniffi.origami_ffi.OrigamiTransferLabel
import uniffi.origami_ffi.origamiTransferLabel

internal class TransferNotification(private val context: Context, private val controller: MachineImportViewModel) {
    companion object {
        const val ID = 2
        private const val CHANNEL = "machine-import"
    }

    init {
        context.getSystemService(NotificationManager::class.java).createNotificationChannel(
            NotificationChannel(CHANNEL, origamiTransferLabel(OrigamiTransferLabel.IMPORTING_MACHINE), NotificationManager.IMPORTANCE_LOW),
        )
    }

    fun notification(id: String?, progress: Pair<Float?, String>?): Notification {
        val openIntent = Intent(context, MainActivity::class.java).setAction(MachineImportService.OPEN_IMPORT)
            .addFlags(Intent.FLAG_ACTIVITY_CLEAR_TOP or Intent.FLAG_ACTIVITY_SINGLE_TOP)
        val open = PendingIntent.getActivity(context, 0, openIntent, PendingIntent.FLAG_IMMUTABLE)
        val builder = Notification.Builder(context, CHANNEL)
            .setSmallIcon(android.R.drawable.stat_sys_download)
            .setContentTitle(origamiTransferLabel(controller.titleString()))
            .setContentText(if (controller.status.value == MachineImportStatus.Cancelling) origamiTransferLabel(OrigamiTransferLabel.CANCELLING)
                else if (controller.status.value is MachineImportStatus.AwaitingDiskChoice) origamiUiString(OrigamiUiString.HOW_SHOULD_CHANGES_BE_KEPT)
                else if (!controller.canCancel()) origamiTransferLabel(OrigamiTransferLabel.FINISHING)
                else progress?.second?.takeIf { it.isNotBlank() } ?: origamiTransferLabel(controller.progressString()))
            .setContentIntent(open)
            .setOngoing(true)
        val fraction = progress?.first
        if (controller.status.value == MachineImportStatus.Cancelling || controller.status.value is MachineImportStatus.AwaitingDiskChoice) builder.setProgress(0, 0, false)
        else builder.setProgress(100, ((fraction ?: 0f).coerceIn(0f, 1f) * 100).toInt(), fraction == null)
        if (id != null && controller.canCancel()) {
            val cancel = Intent(context, MachineImportService::class.java).setAction(MachineImportService.CANCEL)
                .setData(Uri.parse("origami-import://cancel/$id")).putExtra(MachineImportService.RUN_ID, id)
            val action = PendingIntent.getService(context, 0, cancel, PendingIntent.FLAG_IMMUTABLE)
            builder.addAction(Notification.Action.Builder(null, origamiUiString(OrigamiUiString.CANCEL), action).build())
        }
        return builder.build()
    }

}
