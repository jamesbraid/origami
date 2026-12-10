package fans.irix.origami

import android.content.ContentValues
import android.content.Intent
import android.graphics.Bitmap
import android.net.Uri
import android.os.Environment
import android.os.Handler
import android.os.Looper
import android.provider.MediaStore
import android.view.PixelCopy
import android.view.SurfaceView
import java.time.LocalDateTime
import java.time.format.DateTimeFormatter
import java.util.Locale
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlinx.coroutines.withContext
import kotlin.coroutines.resumeWithException
import uniffi.origami_ffi.origamiScreenshotFileName

/** [fileName] builds the name from the cleaned machine name, date and time; the JVM tests pass their own. */
internal fun screenshotFilename(
    machineName: String,
    timestamp: String,
    fileName: (String, String, String) -> String = ::origamiScreenshotFileName,
): String {
    val safe = machineName.replace(Regex("[\\\\/:*?\"<>|\\p{Cntrl}]"), "_")
        .trim().trim('.').trim().take(80).ifBlank { "Origami" }
    val (date, time) = timestamp.split(" ", limit = 2)
    return fileName(safe, date, time)
}

internal fun <T> savePending(insert: () -> T, write: (T) -> Unit, publish: (T) -> Unit, delete: (T) -> Unit): T {
    val entry = insert()
    try {
        write(entry)
        publish(entry)
        return entry
    } catch (failure: Throwable) {
        try { delete(entry) } catch (cleanup: Throwable) { failure.addSuppressed(cleanup) }
        throw failure
    }
}

internal data class ScreenshotResult(val uri: Uri)

internal fun screenshotShowIntent(result: ScreenshotResult): Intent = Intent(Intent.ACTION_VIEW)
    .setDataAndType(result.uri, "image/png")
    .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)

internal suspend fun saveGuestScreenshot(view: SurfaceView, machineName: String): ScreenshotResult {
    val bitmap = withContext(Dispatchers.Main) { copySurface(view) }
    try {
        val caller = currentCoroutineContext()
        val uri = withContext(Dispatchers.IO + NonCancellable) {
            val resolver = view.context.contentResolver
            val timestamp = LocalDateTime.now().format(DateTimeFormatter.ofPattern("yyyy-MM-dd HH.mm.ss", Locale.getDefault()))
            val name = screenshotFilename(machineName, timestamp)
            savePending(
                insert = {
                    caller.ensureActive()
                    val values = ContentValues().apply {
                        put(MediaStore.Images.Media.DISPLAY_NAME, name)
                        put(MediaStore.Images.Media.MIME_TYPE, "image/png")
                        put(MediaStore.Images.Media.RELATIVE_PATH, "${Environment.DIRECTORY_PICTURES}/Origami")
                        put(MediaStore.Images.Media.IS_PENDING, 1)
                    }
                    resolver.insert(MediaStore.Images.Media.EXTERNAL_CONTENT_URI, values)
                        ?: throw IllegalStateException("Could not create screenshot")
                },
                write = { uri ->
                    resolver.openOutputStream(uri, "w")?.use { output ->
                        check(bitmap.compress(Bitmap.CompressFormat.PNG, 100, output)) { "Could not encode screenshot" }
                    } ?: throw IllegalStateException("Could not open screenshot")
                    caller.ensureActive()
                },
                publish = { uri ->
                    caller.ensureActive()
                    check(resolver.update(uri, ContentValues().apply { put(MediaStore.Images.Media.IS_PENDING, 0) }, null, null) == 1) { "Could not publish screenshot" }
                    caller.ensureActive()
                },
                delete = { uri -> resolver.delete(uri, null, null) },
            )
        }
        return ScreenshotResult(uri)
    } finally {
        bitmap.recycle()
    }
}

@OptIn(kotlinx.coroutines.ExperimentalCoroutinesApi::class)
private suspend fun copySurface(view: SurfaceView): Bitmap = suspendCancellableCoroutine { continuation ->
    if (view.width <= 0 || view.height <= 0 || !view.holder.surface.isValid) {
        continuation.resumeWithException(IllegalStateException("Screen is not available"))
        return@suspendCancellableCoroutine
    }
    val bitmap = Bitmap.createBitmap(view.width, view.height, Bitmap.Config.ARGB_8888)
    try {
        PixelCopy.request(view, bitmap, { result ->
            if (!continuation.isActive) {
                bitmap.recycle()
            } else if (result == PixelCopy.SUCCESS) {
                continuation.resume(bitmap) { bitmap.recycle() }
            } else {
                bitmap.recycle()
                continuation.resumeWithException(IllegalStateException("Screenshot failed: $result"))
            }
        }, Handler(Looper.getMainLooper()))
    } catch (failure: Exception) {
        bitmap.recycle()
        if (continuation.isActive) continuation.resumeWithException(failure)
    }
}
