package fans.irix.origami

import java.io.File
import java.io.IOException
import java.nio.file.Files
import java.nio.file.LinkOption
import java.nio.file.StandardOpenOption
import java.nio.channels.FileChannel
import java.nio.file.attribute.PosixFilePermissions
import java.util.UUID

internal data class ExternalMediaSelection(val id: String, val displayName: String, val mimeType: String?)

internal class ExternalMediaStore(private val root: File) {
    private data class Pending(val selection: ExternalMediaSelection, val file: File)
    private var selected: Pending? = null
    private val markerName = ".origami-external-media-v1"
    private val privateDirectory = PosixFilePermissions.fromString("rwx------")
    private val privateFile = PosixFilePermissions.fromString("rw-------")
    private val rootParent = root.parentFile ?: throw IOException()
    private val owner = (Files.getAttribute(rootParent.toPath(), "unix:uid", LinkOption.NOFOLLOW_LINKS) as Number).toLong()

    init {
        if (!Files.isDirectory(root.toPath(), LinkOption.NOFOLLOW_LINKS) && !root.mkdirs()) throw IOException()
        if (!Files.isDirectory(root.toPath(), LinkOption.NOFOLLOW_LINKS)) throw IOException()
        val entries = root.listFiles() ?: throw IOException()
        entries.forEach { dir ->
            val id = try { UUID.fromString(dir.name) } catch (_: IllegalArgumentException) { null }
            if ((dir.name == ".creating" || id?.toString() == dir.name) && owned(dir)) removeMediaStage(dir)
        }
        val creating = File(root, ".creating")
        if (Files.exists(creating.toPath(), LinkOption.NOFOLLOW_LINKS) && !owned(creating)) {
            if (!privateOwnedDirectory(creating) || creating.list()?.isNotEmpty() != false) throw IOException()
            mark(creating)
        }
    }

    private fun privateOwnedDirectory(dir: File): Boolean {
        if (!Files.isDirectory(dir.toPath(), LinkOption.NOFOLLOW_LINKS)) return false
        return (Files.getAttribute(dir.toPath(), "unix:uid", LinkOption.NOFOLLOW_LINKS) as Number).toLong() == owner &&
            Files.getPosixFilePermissions(dir.toPath(), LinkOption.NOFOLLOW_LINKS) == privateDirectory
    }

    private fun owned(dir: File): Boolean {
        if (!privateOwnedDirectory(dir)) return false
        val marker = File(dir, markerName)
        if (!Files.isRegularFile(marker.toPath(), LinkOption.NOFOLLOW_LINKS) || marker.length() != 0L) return false
        return (Files.getAttribute(marker.toPath(), "unix:uid", LinkOption.NOFOLLOW_LINKS) as Number).toLong() == owner &&
            (Files.getAttribute(marker.toPath(), "unix:nlink", LinkOption.NOFOLLOW_LINKS) as Number).toLong() == 1L &&
            Files.getPosixFilePermissions(marker.toPath(), LinkOption.NOFOLLOW_LINKS) == privateFile
    }

    private fun mark(dir: File) {
        val marker = File(dir, markerName).toPath()
        Files.createFile(marker, PosixFilePermissions.asFileAttribute(privateFile))
        FileChannel.open(marker, StandardOpenOption.WRITE, LinkOption.NOFOLLOW_LINKS).use { it.force(true) }
        FileChannel.open(dir.toPath(), StandardOpenOption.READ, LinkOption.NOFOLLOW_LINKS).use { it.force(true) }
    }

    @Synchronized fun newStage(displayName: String): File {
        val creating = File(root, ".creating")
        if (!Files.exists(creating.toPath(), LinkOption.NOFOLLOW_LINKS)) {
            Files.createDirectory(creating.toPath(), PosixFilePermissions.asFileAttribute(privateDirectory))
            mark(creating)
        }
        if (!owned(creating) || creating.list()?.toList() != listOf(markerName)) throw IOException()
        val dir = File(root, UUID.randomUUID().toString())
        Files.move(creating.toPath(), dir.toPath())
        val extension = displayName.substringAfterLast('.', "").lowercase()
            .takeIf { it.length in 1..8 && it.all { c -> c in 'a'..'z' || c in '0'..'9' } }
        return File(dir, if (extension == null) "media" else "media.$extension")
    }

    @Synchronized fun publish(file: File, displayName: String, mimeType: String?): ExternalMediaSelection {
        val parent = file.parentFile ?: throw IOException()
        val parentRoot = parent.parentFile ?: throw IOException()
        if (parentRoot != root || !owned(parent) ||
            !Files.isRegularFile(file.toPath(), LinkOption.NOFOLLOW_LINKS)) throw IOException()
        if (selected != null) throw IOException()
        val selection = ExternalMediaSelection(parent.name, displayName, mimeType)
        selected = Pending(selection, file)
        return selection
    }

    @Synchronized fun pending(): ExternalMediaSelection? = selected?.selection

    @Synchronized fun claim(id: String): File? {
        val current = selected?.takeIf { it.selection.id == id } ?: return null
        val parent = current.file.parentFile ?: throw IOException()
        if (!owned(parent) || !Files.isRegularFile(current.file.toPath(), LinkOption.NOFOLLOW_LINKS)) return null
        selected = null
        return current.file
    }

    @Synchronized fun discard(id: String): Boolean {
        val current = selected?.takeIf { it.selection.id == id } ?: return false
        val parent = current.file.parentFile ?: throw IOException()
        removeMediaStage(parent)
        selected = null
        return true
    }

    fun release(file: File) {
        val parent = file.parentFile ?: throw IOException()
        removeMediaStage(parent)
    }
}
