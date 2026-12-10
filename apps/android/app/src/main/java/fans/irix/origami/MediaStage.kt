package fans.irix.origami

import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.io.InputStream
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.nio.file.Path
import java.nio.file.SimpleFileVisitor
import java.nio.file.attribute.BasicFileAttributes
import java.nio.file.FileVisitResult
import java.util.UUID
import uniffi.origami_ffi.OrigamiAndroidError
import uniffi.origami_ffi.origamiAndroidError

internal class MediaCancelledException : IOException()

/** What went wrong with a media import, named so the screen can say it in the core's words. */
internal enum class MediaProblem {
    IMPORT_IN_PROGRESS, NO_SPACE, TOO_LARGE, LONGER_THAN_REPORTED, ENDED_EARLY, CANNOT_READ, CANNOT_OPEN,
    CANNOT_PREPARE, NOT_A_RAW_CD;

    fun text(): String = origamiAndroidError(
        when (this) {
            IMPORT_IN_PROGRESS -> OrigamiAndroidError.AN_IMPORT_IS_ALREADY_IN_PROGRESS
            NO_SPACE -> OrigamiAndroidError.NOT_ENOUGH_FREE_SPACE
            TOO_LARGE -> OrigamiAndroidError.THE_SELECTED_FILE_IS_TOO_LARGE
            LONGER_THAN_REPORTED -> OrigamiAndroidError.THE_FILE_IS_LONGER_THAN_REPORTED
            ENDED_EARLY -> OrigamiAndroidError.THE_FILE_ENDED_EARLY
            CANNOT_READ -> OrigamiAndroidError.COULD_NOT_READ_THE_SELECTED_FILE
            CANNOT_OPEN -> OrigamiAndroidError.COULD_NOT_OPEN_THE_SELECTED_FILE
            CANNOT_PREPARE -> OrigamiAndroidError.COULD_NOT_PREPARE_THE_MEDIA_IMPORT
            NOT_A_RAW_CD -> OrigamiAndroidError.CHOOSE_A_RAW_CD_IMAGE
        },
    )
}

/** An import failure; [failureText] shows [problem]'s text, and the log gets the name. */
internal class MediaProblemException(val problem: MediaProblem, cause: Throwable? = null) :
    IOException(problem.name, cause)

internal fun stageMedia(
    target: File,
    expectedBytes: Long?,
    freeBytes: () -> Long,
    cancelled: () -> Boolean,
    onProgress: ((Float) -> Unit)? = null,
    maxBytes: Long = Long.MAX_VALUE,
    sizeError: MediaProblem = MediaProblem.TOO_LARGE,
    open: () -> InputStream,
) {
    val partial = File(target.parentFile, "${target.name}.partial")
    if (!partial.createNewFile()) throw MediaProblemException(MediaProblem.IMPORT_IN_PROGRESS)
    try {
        if (expectedBytes != null && expectedBytes > maxBytes) throw MediaProblemException(sizeError)
        if (expectedBytes != null && expectedBytes > freeBytes()) throw MediaProblemException(MediaProblem.NO_SPACE)
        var total = 0L
        open().use { input ->
            FileOutputStream(partial).use { output ->
                val buffer = ByteArray(256 * 1024)
                while (true) {
                    if (cancelled()) throw MediaCancelledException()
                    val count = input.read(buffer)
                    if (count < 0) break
                    if (count == 0) continue
                    if (count.toLong() > maxBytes - total) throw MediaProblemException(sizeError)
                    if (freeBytes() < count) throw MediaProblemException(MediaProblem.NO_SPACE)
                    output.write(buffer, 0, count)
                    total += count
                    if (expectedBytes != null && total > expectedBytes) throw MediaProblemException(MediaProblem.LONGER_THAN_REPORTED)
                    if (expectedBytes != null && expectedBytes > 0) {
                        onProgress?.invoke((total.toDouble() / expectedBytes).toFloat())
                    }
                }
                if (expectedBytes != null && total != expectedBytes) throw MediaProblemException(MediaProblem.ENDED_EARLY)
                if (cancelled()) throw MediaCancelledException()
                output.fd.sync()
            }
        }
        Files.move(partial.toPath(), target.toPath(), StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING)
    } finally {
        partial.delete()
    }
}

private const val MEDIA_OWNER = "origami-media-stage-v1\n"

private fun ownerFile(dir: File) = File(dir.parentFile, ".${dir.name}.owner")

private fun canonicalStageName(name: String): Boolean {
    val id = try { UUID.fromString(name) } catch (_: IllegalArgumentException) { null }
    return id != null && id.toString() == name
}

private fun markedStage(dir: File): Boolean {
    if (!canonicalStageName(dir.name) || Files.isSymbolicLink(dir.toPath())) return false
    val marker = ownerFile(dir)
    return Files.isRegularFile(marker.toPath(), java.nio.file.LinkOption.NOFOLLOW_LINKS) &&
        marker.length() == MEDIA_OWNER.length.toLong() && marker.readText() == MEDIA_OWNER
}

internal fun reserveMediaStage(dir: File) {
    val parent = dir.parentFile ?: throw IOException()
    if (!parent.isDirectory && !parent.mkdirs()) throw IOException()
    if (!canonicalStageName(dir.name) || Files.exists(dir.toPath(), java.nio.file.LinkOption.NOFOLLOW_LINKS)) throw IOException()
    val marker = ownerFile(dir)
    if (!marker.createNewFile()) throw IOException()
    try {
        FileOutputStream(marker).use { it.write(MEDIA_OWNER.toByteArray(Charsets.UTF_8)); it.fd.sync() }
    } catch (failure: Exception) {
        marker.delete()
        throw failure
    }
}

internal fun abandonedMediaStages(root: File): List<File> = root.listFiles()?.mapNotNull { marker ->
    val name = marker.name
    if (!name.startsWith('.') || !name.endsWith(".owner")) null else {
        val dir = File(root, name.removePrefix(".").removeSuffix(".owner"))
        dir.takeIf { markedStage(it) }
    }
} ?: emptyList()

internal fun clearAbandonedMedia(root: File) {
    abandonedMediaStages(root).forEach { dir ->
        try { removeMediaStage(dir) } catch (_: IOException) { }
    }
}

internal fun removeMediaStage(dir: File) {
    val marker = if (markedStage(dir)) ownerFile(dir) else null
    if (Files.exists(dir.toPath(), java.nio.file.LinkOption.NOFOLLOW_LINKS)) Files.walkFileTree(dir.toPath(), object : SimpleFileVisitor<Path>() {
        override fun visitFile(file: Path, attrs: BasicFileAttributes): FileVisitResult {
            Files.delete(file)
            return FileVisitResult.CONTINUE
        }

        override fun postVisitDirectory(directory: Path, failure: IOException?): FileVisitResult {
            if (failure != null) throw failure
            Files.delete(directory)
            return FileVisitResult.CONTINUE
        }
    })
    marker?.let { Files.delete(it.toPath()) }
}
