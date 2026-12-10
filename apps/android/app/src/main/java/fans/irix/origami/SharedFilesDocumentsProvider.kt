package fans.irix.origami

import android.database.Cursor
import android.database.MatrixCursor
import android.os.CancellationSignal
import android.os.ParcelFileDescriptor
import android.provider.DocumentsContract
import android.provider.DocumentsProvider
import android.system.Os
import android.system.OsConstants
import android.system.StructStat
import android.webkit.MimeTypeMap
import com.sun.jna.NativeLibrary
import java.io.File
import java.io.FileNotFoundException
import java.nio.file.Files
import java.nio.file.Paths
import uniffi.origami_ffi.OrigamiAlertText
import uniffi.origami_ffi.origamiAlertText

internal const val SHARED_FILES_ROOT = "shared"
private const val ROOT_ID = "shared"
private const val MAX_CHILDREN = 10_000
private const val MAX_DEPTH = 32
private const val AT_FDCWD = -100
private const val RENAME_NOREPLACE = 1

private data class DeleteEntry(val path: List<String>, val device: Long, val inode: Long, val mode: Int)

class SharedFilesDocumentsProvider : DocumentsProvider() {
    private lateinit var root: File
    private val directoryMime = DocumentsContract.Document.MIME_TYPE_DIR

    override fun onCreate(): Boolean {
        root = File(requireNotNull(context).filesDir, SHARED_FILES_ROOT)
        if (!root.isDirectory && !root.mkdir() && !root.isDirectory) return false
        return try {
            openDirectory(root.absolutePath).use { }
            true
        } catch (_: Exception) { false }
    }

    private fun parts(id: String): List<String> {
        if (id == ROOT_ID) return emptyList()
        if (!id.startsWith("$ROOT_ID/")) throw FileNotFoundException()
        val parts = id.removePrefix("$ROOT_ID/").split('/')
        if (parts.size > MAX_DEPTH || parts.any { !validName(it) }) throw FileNotFoundException()
        return parts
    }

    private fun validName(name: String): Boolean = name.isNotEmpty() && name != "." && name != ".." &&
        '/' !in name && '\\' !in name && '\u0000' !in name && name.toByteArray(Charsets.UTF_8).size <= 255

    private fun openDirectory(path: String): ParcelFileDescriptor {
        val fd = Os.open(path, OsConstants.O_RDONLY or OsConstants.O_NOFOLLOW or OsConstants.O_NONBLOCK or OsConstants.O_CLOEXEC, 0)
        return try {
            if (!OsConstants.S_ISDIR(Os.fstat(fd).st_mode)) throw FileNotFoundException()
            ParcelFileDescriptor.dup(fd)
        } finally { Os.close(fd) }
    }

    private inline fun <T> inDirectory(path: List<String>, block: (String) -> T): T {
        var current = openDirectory(root.absolutePath)
        try {
            for (name in path) {
                val next = openDirectory("/proc/self/fd/${current.fd}/$name")
                current.close()
                current = next
            }
            return block("/proc/self/fd/${current.fd}")
        } finally {
            current.close()
        }
    }

    private inline fun <T> checked(block: () -> T): T = try {
        block()
    } catch (failure: FileNotFoundException) {
        throw failure
    } catch (failure: Exception) {
        throw FileNotFoundException(failure.message).apply { initCause(failure) }
    }

    private fun stat(path: String): StructStat {
        val stat = Os.lstat(path)
        if (!OsConstants.S_ISDIR(stat.st_mode) && !(OsConstants.S_ISREG(stat.st_mode) && stat.st_nlink == 1L)) {
            throw FileNotFoundException()
        }
        return stat
    }

    private fun mime(name: String, stat: StructStat): String = if (OsConstants.S_ISDIR(stat.st_mode)) directoryMime else {
        val extension = name.substringAfterLast('.', "").lowercase()
        MimeTypeMap.getSingleton().getMimeTypeFromExtension(extension) ?: "application/octet-stream"
    }

    private fun addDocument(cursor: MatrixCursor, id: String, name: String, stat: StructStat) {
        val directory = OsConstants.S_ISDIR(stat.st_mode)
        val protected = parts(id).size <= 1
        val edit = if (directory) {
            if (id == ROOT_ID) 0 else DocumentsContract.Document.FLAG_DIR_SUPPORTS_CREATE
        } else DocumentsContract.Document.FLAG_SUPPORTS_WRITE
        val flags = edit or (if (protected) 0 else DocumentsContract.Document.FLAG_SUPPORTS_DELETE or DocumentsContract.Document.FLAG_SUPPORTS_RENAME)
        val row = cursor.newRow()
        for (column in cursor.columnNames) row.add(when (column) {
            DocumentsContract.Document.COLUMN_DOCUMENT_ID -> id
            DocumentsContract.Document.COLUMN_DISPLAY_NAME -> name
            DocumentsContract.Document.COLUMN_MIME_TYPE -> mime(name, stat)
            DocumentsContract.Document.COLUMN_FLAGS -> flags
            DocumentsContract.Document.COLUMN_SIZE -> if (directory) null else stat.st_size
            DocumentsContract.Document.COLUMN_LAST_MODIFIED -> stat.st_mtime * 1000
            else -> null
        })
    }

    override fun queryRoots(projection: Array<out String>?): Cursor = checked {
        val columns = projection ?: arrayOf(DocumentsContract.Root.COLUMN_ROOT_ID, DocumentsContract.Root.COLUMN_DOCUMENT_ID,
            DocumentsContract.Root.COLUMN_TITLE, DocumentsContract.Root.COLUMN_FLAGS, DocumentsContract.Root.COLUMN_ICON)
        val cursor = MatrixCursor(columns)
        val row = cursor.newRow()
        val title = requireNotNull(context).applicationInfo.loadLabel(requireNotNull(context).packageManager).toString()
        for (column in columns) row.add(when (column) {
            DocumentsContract.Root.COLUMN_ROOT_ID, DocumentsContract.Root.COLUMN_DOCUMENT_ID -> ROOT_ID
            DocumentsContract.Root.COLUMN_TITLE -> title
            DocumentsContract.Root.COLUMN_FLAGS ->
                DocumentsContract.Root.FLAG_LOCAL_ONLY or DocumentsContract.Root.FLAG_SUPPORTS_IS_CHILD
            DocumentsContract.Root.COLUMN_ICON -> R.mipmap.ic_launcher
            else -> null
        })
        cursor
    }

    override fun queryDocument(documentId: String, projection: Array<out String>?): Cursor = checked {
        val path = parts(documentId)
        val columns = projection ?: defaultDocumentColumns()
        val cursor = MatrixCursor(columns)
        if (path.isEmpty()) inDirectory(emptyList()) { parent ->
            addDocument(cursor, ROOT_ID, requireNotNull(context).applicationInfo.loadLabel(requireNotNull(context).packageManager).toString(), Os.stat(parent))
        } else inDirectory(path.dropLast(1)) { parent ->
            addDocument(cursor, documentId, path.last(), stat("$parent/${path.last()}"))
        }
        cursor
    }

    override fun queryChildDocuments(parentDocumentId: String, projection: Array<out String>?, sortOrder: String?): Cursor = checked {
        val path = parts(parentDocumentId)
        val cursor = MatrixCursor(projection ?: defaultDocumentColumns())
        inDirectory(path) { parent ->
            Files.newDirectoryStream(Paths.get(parent)).use { entries ->
                var count = 0
                for (entry in entries) {
                    if (++count > MAX_CHILDREN) throw FileNotFoundException()
                    val name = entry.fileName.toString()
                    if (!validName(name)) continue
                    val metadata = try {
                        stat("$parent/$name")
                    } catch (_: FileNotFoundException) {
                        continue
                    } catch (failure: android.system.ErrnoException) {
                        if (failure.errno == OsConstants.ENOENT) continue
                        throw failure
                    }
                    addDocument(cursor, "$parentDocumentId/$name", name, metadata)
                }
            }
        }
        cursor
    }

    override fun isChildDocument(parentDocumentId: String, documentId: String): Boolean = try {
        val parent = parts(parentDocumentId)
        val child = parts(documentId)
        child.size > parent.size && child.take(parent.size) == parent &&
            inDirectory(child.dropLast(1)) { path -> stat("$path/${child.last()}"); true }
    } catch (_: Exception) { false }

    override fun openDocument(documentId: String, mode: String, signal: CancellationSignal?): ParcelFileDescriptor = checked {
        val path = parts(documentId)
        if (path.isEmpty()) throw FileNotFoundException()
        val flags = when (mode) {
            "r" -> OsConstants.O_RDONLY
            "w", "wt" -> OsConstants.O_WRONLY
            "wa" -> OsConstants.O_WRONLY or OsConstants.O_APPEND
            "rw", "rwt" -> OsConstants.O_RDWR
            else -> throw FileNotFoundException()
        }
        inDirectory(path.dropLast(1)) { parent ->
            val fd = Os.open("$parent/${path.last()}", flags or OsConstants.O_NOFOLLOW or OsConstants.O_NONBLOCK or OsConstants.O_CLOEXEC, 0)
            try {
                val metadata = Os.fstat(fd)
                if (!OsConstants.S_ISREG(metadata.st_mode) || metadata.st_nlink != 1L) throw FileNotFoundException()
                if (mode == "w" || mode == "wt" || mode == "rwt") Os.ftruncate(fd, 0)
                ParcelFileDescriptor.dup(fd)
            } finally { Os.close(fd) }
        }
    }

    override fun createDocument(parentDocumentId: String, mimeType: String, displayName: String): String = checked {
        if (!validName(displayName)) throw FileNotFoundException()
        val path = parts(parentDocumentId)
        if (path.isEmpty()) throw FileNotFoundException(origamiAlertText(OrigamiAlertText.MANAGE_SHARED_FOLDERS_IN_ORIGAMI))
        if (path.size >= MAX_DEPTH) throw FileNotFoundException()
        inDirectory(path) { parent ->
            val child = "$parent/$displayName"
            if (mimeType == directoryMime) Os.mkdir(child, 448) else {
                val fd = Os.open(child, OsConstants.O_WRONLY or OsConstants.O_CREAT or OsConstants.O_EXCL or OsConstants.O_NOFOLLOW or OsConstants.O_CLOEXEC, 384)
                Os.close(fd)
            }
        }
        notifyChildren(parentDocumentId)
        "$parentDocumentId/$displayName"
    }

    override fun deleteDocument(documentId: String) = deleteDocumentWithStat(documentId, Os::lstat)

    internal fun deleteDocumentWithStat(documentId: String, lstat: (String) -> StructStat) = checked {
        val path = parts(documentId)
        if (path.size <= 1) throw FileNotFoundException(origamiAlertText(OrigamiAlertText.MANAGE_SHARED_FOLDERS_IN_ORIGAMI))
        val parentId = path.dropLast(1).fold(ROOT_ID) { id, name -> "$id/$name" }
        try {
            inDirectory(path.dropLast(1)) { parent ->
                val entries = mutableListOf<DeleteEntry>()
                var count = 0
                fun inspect(directory: String, name: String, relative: List<String>, depth: Int) {
                    if (depth > MAX_DEPTH || ++count > MAX_CHILDREN || !validName(name)) throw FileNotFoundException()
                    val entry = "$directory/$name"
                    val before = lstat(entry)
                    if (OsConstants.S_ISDIR(before.st_mode)) {
                        openDirectory(entry).use { child ->
                            val opened = Os.fstat(child.fileDescriptor)
                            if (opened.st_dev != before.st_dev || opened.st_ino != before.st_ino) throw FileNotFoundException()
                            val childPath = "/proc/self/fd/${child.fd}"
                            Files.newDirectoryStream(Paths.get(childPath)).use { children ->
                                for (item in children) {
                                    val childName = item.fileName.toString()
                                    inspect(childPath, childName, relative + childName, depth + 1)
                                }
                            }
                            val after = lstat(entry)
                            if (after.st_dev != opened.st_dev || after.st_ino != opened.st_ino || after.st_mode != opened.st_mode) {
                                throw FileNotFoundException()
                            }
                        }
                    } else if (OsConstants.S_ISREG(before.st_mode)) {
                        if (before.st_nlink != 1L) throw FileNotFoundException()
                    } else if (!OsConstants.S_ISLNK(before.st_mode)) {
                        throw FileNotFoundException()
                    }
                    entries.add(DeleteEntry(relative, before.st_dev, before.st_ino, before.st_mode))
                }
                inspect(parent, path.last(), listOf(path.last()), 0)
                val expected = entries.associateBy { it.path }
                for (entry in entries) {
                    var current = openDirectory("$parent/.")
                    try {
                        for (index in 0 until entry.path.lastIndex) {
                            val next = openDirectory("/proc/self/fd/${current.fd}/${entry.path[index]}")
                            current.close()
                            current = next
                            val wanted = expected[entry.path.take(index + 1)] ?: throw FileNotFoundException()
                            val actual = Os.fstat(current.fileDescriptor)
                            if (actual.st_dev != wanted.device || actual.st_ino != wanted.inode || actual.st_mode != wanted.mode) {
                                throw FileNotFoundException()
                            }
                        }
                        val leaf = "/proc/self/fd/${current.fd}/${entry.path.last()}"
                        val actual = lstat(leaf)
                        if (actual.st_dev != entry.device || actual.st_ino != entry.inode || actual.st_mode != entry.mode ||
                            (OsConstants.S_ISREG(actual.st_mode) && actual.st_nlink != 1L)) {
                            throw FileNotFoundException()
                        }
                        Os.remove(leaf)
                    } finally {
                        current.close()
                    }
                }
            }
        } finally {
            notifyChildren(parentId)
        }
    }

    override fun renameDocument(documentId: String, displayName: String): String = checked {
        if (!validName(displayName)) throw FileNotFoundException()
        val path = parts(documentId)
        if (path.size <= 1) throw FileNotFoundException(origamiAlertText(OrigamiAlertText.MANAGE_SHARED_FOLDERS_IN_ORIGAMI))
        inDirectory(path.dropLast(1)) { parent ->
            val original = "$parent/${path.last()}"
            stat(original)
            val result = try {
                NativeLibrary.getInstance("c").getFunction("renameat2").invokeInt(
                    arrayOf<Any>(AT_FDCWD, original, AT_FDCWD, "$parent/$displayName", RENAME_NOREPLACE),
                )
            } catch (failure: UnsatisfiedLinkError) {
                throw FileNotFoundException().apply { initCause(failure) }
            }
            if (result != 0) throw FileNotFoundException()
        }
        val parent = path.dropLast(1).fold(ROOT_ID) { id, name -> "$id/$name" }
        notifyChildren(parent)
        "$parent/$displayName"
    }

    private fun notifyChildren(id: String) {
        val context = requireNotNull(context)
        context.contentResolver.notifyChange(DocumentsContract.buildChildDocumentsUri("${context.packageName}.shared.documents", id), null)
    }

    private fun defaultDocumentColumns() = arrayOf(DocumentsContract.Document.COLUMN_DOCUMENT_ID,
        DocumentsContract.Document.COLUMN_DISPLAY_NAME, DocumentsContract.Document.COLUMN_MIME_TYPE,
        DocumentsContract.Document.COLUMN_FLAGS, DocumentsContract.Document.COLUMN_SIZE,
        DocumentsContract.Document.COLUMN_LAST_MODIFIED)
}
