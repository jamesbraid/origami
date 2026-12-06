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

internal class MediaCancelledException : IOException()

internal fun stageMedia(
    target: File,
    expectedBytes: Long?,
    freeBytes: () -> Long,
    cancelled: () -> Boolean,
    onProgress: ((Float) -> Unit)? = null,
    maxBytes: Long = Long.MAX_VALUE,
    sizeError: String? = null,
    open: () -> InputStream,
) {
    val partial = File(target.parentFile, "${target.name}.partial")
    if (!partial.createNewFile()) throw IOException("An import is already in progress.")
    try {
        if (expectedBytes != null && expectedBytes > maxBytes) throw IOException(sizeError)
        if (expectedBytes != null && expectedBytes > freeBytes()) throw IOException("Not enough free space.")
        var total = 0L
        open().use { input ->
            FileOutputStream(partial).use { output ->
                val buffer = ByteArray(256 * 1024)
                while (true) {
                    if (cancelled()) throw MediaCancelledException()
                    val count = input.read(buffer)
                    if (count < 0) break
                    if (count == 0) continue
                    if (count.toLong() > maxBytes - total) throw IOException(sizeError)
                    if (freeBytes() < count) throw IOException("Not enough free space.")
                    output.write(buffer, 0, count)
                    total += count
                    if (expectedBytes != null && total > expectedBytes) throw IOException("The file is longer than reported.")
                    if (expectedBytes != null && expectedBytes > 0) {
                        onProgress?.invoke((total.toDouble() / expectedBytes).toFloat())
                    }
                }
                if (expectedBytes != null && total != expectedBytes) throw IOException("The file ended early.")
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
