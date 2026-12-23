package fans.irix.origami

import android.content.ContentResolver
import android.net.Uri
import android.provider.DocumentsContract
import java.io.File
import java.io.FilterInputStream
import java.io.IOException
import java.util.UUID
import uniffi.origami_ffi.OrigamiAndroidError
import uniffi.origami_ffi.origamiAndroidError

private const val MAX_TREE_ENTRIES = 100_000
private const val MAX_DIRECTORY_ENTRIES = 10_000
private const val MAX_NAME_LENGTH = 255
private const val MAX_DOCUMENT_ID_LENGTH = 4096
private const val MAX_ARCHIVE_BYTES = 1_099_511_627_776L
private val MACHINE_FILES = setOf("machine.toml", "host.toml")
private val MACHINE_ROOT_DIRECTORIES = setOf("state", "drives", "logs")
private data class ArchiveDocument(val id: String, val name: String, val directory: Boolean, val size: Long?)

internal class MachineArchiveDocuments(
    private val resolver: ContentResolver,
    private val tree: Uri,
    private val cancellation: MediaCancellation,
) {
    private val root = DocumentsContract.getTreeDocumentId(tree)
    private val directoryType = DocumentsContract.Document.MIME_TYPE_DIR

    private fun children(id: String): List<ArchiveDocument> {
        val uri = DocumentsContract.buildChildDocumentsUriUsingTree(tree, id)
        val columns = arrayOf(DocumentsContract.Document.COLUMN_DOCUMENT_ID,
            DocumentsContract.Document.COLUMN_DISPLAY_NAME, DocumentsContract.Document.COLUMN_MIME_TYPE,
            DocumentsContract.Document.COLUMN_SIZE)
        val cursor = resolver.query(uri, columns, null, null, null, cancellation.signal)
            ?: throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_READ_THE_SELECTED_FOLDER))
        return cursor.use {
            val idIndex = it.getColumnIndexOrThrow(columns[0])
            val nameIndex = it.getColumnIndexOrThrow(columns[1])
            val typeIndex = it.getColumnIndexOrThrow(columns[2])
            val sizeIndex = it.getColumnIndexOrThrow(columns[3])
            val entries = mutableListOf<ArchiveDocument>()
            val names = mutableSetOf<String>()
            val ids = mutableSetOf<String>()
            while (it.moveToNext()) {
                checkCancelled()
                if (entries.size >= MAX_DIRECTORY_ENTRIES || it.isNull(idIndex) || it.isNull(nameIndex) || it.isNull(typeIndex)) invalid()
                val name = it.getString(nameIndex)
                val childId = it.getString(idIndex)
                if (name.isEmpty() || name.length > MAX_NAME_LENGTH || name == "." || name == ".." ||
                    '/' in name || '\\' in name || childId.isEmpty() || childId.length > MAX_DOCUMENT_ID_LENGTH ||
                    !names.add(name) || !ids.add(childId)) invalid()
                val size = if (it.isNull(sizeIndex)) null else it.getLong(sizeIndex).takeIf { n -> n >= 0 }
                entries.add(ArchiveDocument(childId, name, it.getString(typeIndex) == directoryType, size))
            }
            entries
        }
    }

    private fun document(uri: Uri): ArchiveDocument {
        val columns = arrayOf(DocumentsContract.Document.COLUMN_DOCUMENT_ID,
            DocumentsContract.Document.COLUMN_DISPLAY_NAME, DocumentsContract.Document.COLUMN_MIME_TYPE,
            DocumentsContract.Document.COLUMN_SIZE)
        val cursor = resolver.query(uri, columns, null, null, null, cancellation.signal)
            ?: throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_WRITE_TO_THE_SELECTED_DESTINATION))
        return cursor.use {
            if (!it.moveToFirst() || it.isNull(0) || it.isNull(1) || it.isNull(2)) {
                throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_WRITE_TO_THE_SELECTED_DESTINATION))
            }
            ArchiveDocument(it.getString(0), it.getString(1), it.getString(2) == directoryType,
                if (it.isNull(3)) null else it.getLong(3).takeIf { size -> size >= 0 })
        }
    }

    private fun supportedRoot(entry: ArchiveDocument): Boolean {
        if (entry.directory) return entry.name in MACHINE_ROOT_DIRECTORIES
        if (entry.name in MACHINE_FILES) return true
        val prefix = "machine.toml.format"
        if (!entry.name.startsWith(prefix)) return false
        val digits = entry.name.removePrefix(prefix)
        return digits.isNotEmpty() && digits.all { it in '0'..'9' }
    }

    fun importTo(target: File) {
        if (!target.mkdirs()) throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_TRANSFER_THE_MACHINE))
        java.nio.file.Files.setPosixFilePermissions(target.toPath(),
            java.nio.file.attribute.PosixFilePermissions.fromString("rwx------"))
        val budget = minOf(target.usableSpace, MAX_ARCHIVE_BYTES)
        var copied = 0L
        var count = 0
        val seen = mutableSetOf(root)
        fun copyFrom(id: String, dir: File, depth: Int) {
            if (depth > 32) invalid()
            for (entry in children(id)) {
                if (depth == 0 && !supportedRoot(entry)) invalid()
                if (++count > MAX_TREE_ENTRIES || !seen.add(entry.id)) invalid()
                val file = File(dir, entry.name)
                if (entry.directory) {
                    if (!file.mkdir()) invalid()
                    copyFrom(entry.id, file, depth + 1)
                } else {
                    val remaining = budget - copied
                    val limit = if (depth == 0 && entry.name in MACHINE_FILES) minOf(remaining, 256L * 1024) else remaining
                    if (entry.size != null && entry.size > limit) invalid()
                    val uri = DocumentsContract.buildDocumentUriUsingTree(tree, entry.id)
                    val descriptor = resolver.openFileDescriptor(uri, "r", cancellation.signal)
                        ?: throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_READ_THE_SELECTED_FOLDER))
                    descriptor.use { input ->
                        val size = input.statSize.takeIf { it >= 0 }
                        if (size != null && size > limit) invalid()
                        var fileBytes = 0L
                        stageMedia(file, size, { dir.usableSpace }, cancellation::isCancelled) {
                            object : FilterInputStream(cancellation.input(input)) {
                                override fun read(): Int {
                                    val value = super.read()
                                    if (value >= 0) record(1)
                                    return value
                                }
                                override fun read(bytes: ByteArray, offset: Int, length: Int): Int {
                                    val n = `in`.read(bytes, offset, length)
                                    if (n > 0) record(n)
                                    return n
                                }
                                private fun record(n: Int) {
                                    fileBytes += n
                                    copied += n
                                    if (fileBytes > limit || copied > budget) invalid()
                                }
                            }
                        }
                    }
                }
            }
        }
        copyFrom(root, target, 0)
    }

    fun exportFrom(source: File, name: String, onProgress: (Float) -> Unit): String {
        checkCancelled()
        var totalBytes = 0L
        var totalEntries = 0
        source.walkTopDown().forEach { file ->
            checkCancelled()
            if (++totalEntries > MAX_TREE_ENTRIES || java.nio.file.Files.isSymbolicLink(file.toPath())) invalid()
            if (file.isFile) totalBytes = Math.addExact(totalBytes, file.length())
        }
        var copiedBytes = 0L
        fun progress(bytes: Int) {
            copiedBytes += bytes
            if (totalBytes > 0) onProgress((copiedBytes.toDouble() / totalBytes).toFloat())
        }
        if (name.isBlank() || name.length > MAX_NAME_LENGTH - 37 || name == "." || name == ".." || '/' in name || '\\' in name) invalid()
        val uniqueName = "$name-${UUID.randomUUID()}"
        val before = children(root)
        if (before.any { it.name == uniqueName }) throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_WRITE_TO_THE_SELECTED_DESTINATION))
        val parent = DocumentsContract.buildDocumentUriUsingTree(tree, root)
        val folder = DocumentsContract.createDocument(resolver, parent, directoryType, uniqueName)
            ?: throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_WRITE_TO_THE_SELECTED_DESTINATION))
        val folderId = DocumentsContract.getDocumentId(folder)
        val existingIds = before.mapTo(mutableSetOf()) { it.id }.apply { add(root) }
        if (folderId in existingIds) throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_WRITE_TO_THE_SELECTED_DESTINATION))
        val files = mutableListOf<Uri>()
        try {
            val after = children(root)
            if (after.none { it.id == folderId && it.name == uniqueName && it.directory } || children(folderId).isNotEmpty()) {
                throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_WRITE_TO_THE_SELECTED_DESTINATION))
            }
            existingIds.add(folderId)
            copyTo(source, folderId, 0, existingIds, files, ::progress)
            return uniqueName
        } catch (failure: Exception) {
            files.asReversed().forEach { uri ->
                try { DocumentsContract.deleteDocument(resolver, uri) } catch (_: Exception) { }
            }
            throw IOException(origamiAndroidError(OrigamiAndroidError.THE_EXPORT_STOPPED_BUT_THE_INCOMPLETE), failure)
        }
    }

    private fun copyTo(source: File, parent: String, depth: Int, seen: MutableSet<String>, ownedFiles: MutableList<Uri>, onCopy: (Int) -> Unit) {
        if (depth > 32 || seen.size > MAX_TREE_ENTRIES) invalid()
        val files = source.listFiles() ?: throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_TRANSFER_THE_MACHINE))
        if (files.size > MAX_DIRECTORY_ENTRIES) invalid()
        for (file in files) {
            checkCancelled()
            if (java.nio.file.Files.isSymbolicLink(file.toPath())) invalid()
            val parentUri = DocumentsContract.buildDocumentUriUsingTree(tree, parent)
            val uri = DocumentsContract.createDocument(resolver, parentUri,
                if (file.isDirectory) directoryType else "application/octet-stream", file.name)
                ?: throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_WRITE_TO_THE_SELECTED_DESTINATION))
            val id = DocumentsContract.getDocumentId(uri)
            if (seen.size >= MAX_TREE_ENTRIES || !seen.add(id)) throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_WRITE_TO_THE_SELECTED_DESTINATION))
            val entry = document(uri)
            if (entry.id != id || entry.name != file.name || entry.directory != file.isDirectory ||
                (!entry.directory && entry.size != null && entry.size != 0L)) throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_WRITE_TO_THE_SELECTED_DESTINATION))
            if (file.isDirectory) {
                if (children(id).isNotEmpty()) throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_WRITE_TO_THE_SELECTED_DESTINATION))
                copyTo(file, id, depth + 1, seen, ownedFiles, onCopy)
            } else {
                ownedFiles.add(uri)
                val descriptor = resolver.openFileDescriptor(uri, "w", cancellation.signal)
                    ?: throw IOException(origamiAndroidError(OrigamiAndroidError.COULD_NOT_WRITE_TO_THE_SELECTED_DESTINATION))
                descriptor.use { output ->
                    file.inputStream().use { input ->
                        cancellation.output(output).use { sink ->
                            val buffer = ByteArray(256 * 1024)
                            while (true) {
                                checkCancelled()
                                val count = input.read(buffer)
                                if (count < 0) break
                                sink.write(buffer, 0, count)
                                onCopy(count)
                            }
                        }
                    }
                }
            }
        }
    }

    private fun checkCancelled() {
        if (cancellation.isCancelled()) throw MediaCancelledException()
    }

    private fun invalid(): Nothing = throw IOException(origamiAndroidError(OrigamiAndroidError.THE_SELECTED_ARCHIVE_IS_INVALID))
}
