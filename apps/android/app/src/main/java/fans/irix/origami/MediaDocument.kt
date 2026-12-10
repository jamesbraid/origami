package fans.irix.origami

import android.content.ContentResolver
import android.net.Uri
import android.os.CancellationSignal
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import android.system.Os
import android.system.OsConstants
import android.system.StructPollfd
import java.io.File
import java.io.IOException
import java.io.InputStream
import java.io.OutputStream
import java.util.concurrent.atomic.AtomicBoolean
import uniffi.origami_ffi.OrigamiAndroidError
import uniffi.origami_ffi.origamiAndroidError

internal class MediaCancellation : AutoCloseable {
    val signal = CancellationSignal()
    private val cancelled = AtomicBoolean(false)
    private val pipe = ParcelFileDescriptor.createPipe()

    fun isCancelled() = cancelled.get()

    @Synchronized fun cancel() {
        if (cancelled.compareAndSet(false, true)) {
            try { Os.write(pipe[1].fileDescriptor, byteArrayOf(1), 0, 1) } catch (_: Exception) { }
            signal.cancel()
        }
    }

    fun input(descriptor: ParcelFileDescriptor): InputStream = object : InputStream() {
        override fun read(): Int {
            val byte = ByteArray(1)
            return if (read(byte, 0, 1) < 0) -1 else byte[0].toInt() and 255
        }

        override fun read(bytes: ByteArray, offset: Int, length: Int): Int {
            if (length == 0) return 0
            val media = StructPollfd().apply { fd = descriptor.fileDescriptor; events = OsConstants.POLLIN.toShort() }
            val wake = StructPollfd().apply { fd = pipe[0].fileDescriptor; events = OsConstants.POLLIN.toShort() }
            try {
                Os.poll(arrayOf(media, wake), -1)
                if (isCancelled()) throw MediaCancelledException()
                val count = Os.read(descriptor.fileDescriptor, bytes, offset, length)
                if (count > 0) return count
                descriptor.checkError()
                return -1
            } catch (failure: android.system.ErrnoException) {
                throw MediaProblemException(MediaProblem.CANNOT_READ, failure)
            }
        }

        override fun close() = descriptor.close()
    }

    fun output(descriptor: ParcelFileDescriptor): OutputStream = object : OutputStream() {
        private val originalFlags = try {
            Os.fcntlInt(descriptor.fileDescriptor, OsConstants.F_GETFL, 0).also {
                Os.fcntlInt(descriptor.fileDescriptor, OsConstants.F_SETFL, it or OsConstants.O_NONBLOCK)
            }
        } catch (failure: android.system.ErrnoException) {
            throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_WRITE_TO_THE_SELECTED_DESTINATION), failure)
        }

        override fun write(value: Int) = write(byteArrayOf(value.toByte()), 0, 1)

        override fun write(bytes: ByteArray, offset: Int, length: Int) {
            var position = offset
            val end = offset + length
            while (position < end) {
                val media = StructPollfd().apply { fd = descriptor.fileDescriptor; events = OsConstants.POLLOUT.toShort() }
                val wake = StructPollfd().apply { fd = pipe[0].fileDescriptor; events = OsConstants.POLLIN.toShort() }
                try {
                    Os.poll(arrayOf(media, wake), -1)
                    if (isCancelled()) throw MediaCancelledException()
                    val count = Os.write(descriptor.fileDescriptor, bytes, position, end - position)
                    if (count <= 0) throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_WRITE_TO_THE_SELECTED_DESTINATION))
                    position += count
                } catch (failure: android.system.ErrnoException) {
                    if (failure.errno != OsConstants.EAGAIN && failure.errno != OsConstants.EINTR) {
                        throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_WRITE_TO_THE_SELECTED_DESTINATION), failure)
                    }
                }
            }
        }

        override fun close() {
            try {
                val current = Os.fcntlInt(descriptor.fileDescriptor, OsConstants.F_GETFL, 0)
                val restored = (current and OsConstants.O_NONBLOCK.inv()) or (originalFlags and OsConstants.O_NONBLOCK)
                Os.fcntlInt(descriptor.fileDescriptor, OsConstants.F_SETFL, restored)
            } catch (failure: android.system.ErrnoException) {
                throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_WRITE_TO_THE_SELECTED_DESTINATION), failure)
            } finally {
                descriptor.close()
            }
        }
    }

    @Synchronized override fun close() {
        cancelled.set(true)
        pipe[0].close()
        pipe[1].close()
    }
}

internal fun stageDocument(
    resolver: ContentResolver, uri: Uri, dir: File, base: String, cancel: MediaCancellation,
    maxBytes: Long = Long.MAX_VALUE,
    sizeError: MediaProblem = MediaProblem.TOO_LARGE,
    displayNameOverride: String? = null,
    onProgress: ((Float) -> Unit)? = null,
): File {
    var name: String? = displayNameOverride
    if (displayNameOverride == null) {
        resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null, cancel.signal)?.use { cursor ->
            if (cursor.moveToFirst()) {
                val nameIndex = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                if (nameIndex >= 0 && !cursor.isNull(nameIndex)) name = cursor.getString(nameIndex)
            }
        }
    }
    val extension = name?.substringAfterLast('.', "")?.lowercase()
        ?.takeIf { it.length in 1..8 && it.all(Char::isLetterOrDigit) }
    val target = File(dir, if (extension == null) base else "$base.$extension")
    val descriptor = resolver.openFileDescriptor(uri, "r", cancel.signal)
        ?: throw MediaProblemException(MediaProblem.CANNOT_OPEN)
    descriptor.use {
        val size = it.statSize.takeIf { bytes -> bytes >= 0 }
        // Staging can reject the import before opening its input stream.
        stageMedia(target, size, { dir.usableSpace }, cancel::isCancelled, onProgress, maxBytes, sizeError) { cancel.input(it) }
    }
    return target
}
