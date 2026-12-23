package fans.irix.origami

import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Process
import android.provider.DocumentsContract
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.nio.file.Files
import org.junit.Assert.assertEquals
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertTrue
import org.junit.Assert.assertThrows
import java.io.IOException
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class MachineArchiveDocumentsTest {
    private fun grantTree(documentId: String): Uri {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val context = instrumentation.targetContext
        val authority = instrumentation.context.packageName + ".archive.fixture"
        context.contentResolver.call(Uri.parse("content://$authority.grants"), "grant", documentId, null)
        val tree = DocumentsContract.buildTreeDocumentUri("$authority.provider", documentId)
        val flags = Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION
        assertEquals(PackageManager.PERMISSION_GRANTED, context.checkUriPermission(tree, Process.myPid(), Process.myUid(), flags))
        return tree
    }

    @Test fun folderRoundTripCopiesNestedMachineFiles() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val context = instrumentation.targetContext
        val tree = grantTree("root")
        val source = Files.createTempDirectory(context.cacheDir.toPath(), "machine-source").toFile()
        val restored = source.resolveSibling(source.name + "-restored")
        val rejected = source.resolveSibling(source.name + "-rejected")
        var exportedName: String? = null
        try {
            source.resolve("machine.toml").writeText("name = 'Indy'\n")
            source.resolve("host.toml").writeText("engine = 'iris'\n")
            source.resolve("machine.toml.format0004").writeText("old machine settings\n")
            source.resolve("drives").mkdir()
            source.resolve("drives/disk.img").writeBytes(byteArrayOf(0, 1, 2, 3))
            val progress = mutableListOf<Float>()
            MediaCancellation().use { cancellation ->
                exportedName = MachineArchiveDocuments(context.contentResolver, tree, cancellation).exportFrom(source, "fixture") { progress.add(it) }
            }
            assertTrue(progress.isNotEmpty())
            assertTrue(progress.last() == 1f)
            val folder = DocumentsContract.buildDocumentUriUsingTree(tree, "root/$exportedName")
            val importedTree = grantTree("root/$exportedName")
            MediaCancellation().use { cancellation ->
                MachineArchiveDocuments(context.contentResolver, importedTree, cancellation).importTo(restored)
            }
            assertArrayEquals(source.resolve("machine.toml").readBytes(), restored.resolve("machine.toml").readBytes())
            assertArrayEquals(source.resolve("host.toml").readBytes(), restored.resolve("host.toml").readBytes())
            assertArrayEquals(source.resolve("machine.toml.format0004").readBytes(), restored.resolve("machine.toml.format0004").readBytes())
            assertArrayEquals(source.resolve("drives/disk.img").readBytes(), restored.resolve("drives/disk.img").readBytes())
            DocumentsContract.createDocument(context.contentResolver, folder, "application/octet-stream", "unrelated")!!
            MediaCancellation().use { cancellation ->
                assertThrows(IOException::class.java) {
                    MachineArchiveDocuments(context.contentResolver, importedTree, cancellation).importTo(rejected)
                }
            }
        } finally {
            exportedName?.let { name ->
                val fixture = DocumentsContract.buildDocumentUriUsingTree(tree, "root/$name")
                try { DocumentsContract.deleteDocument(context.contentResolver, fixture) } catch (_: Exception) { }
            }
            source.deleteRecursively()
            restored.deleteRecursively()
            rejected.deleteRecursively()
        }
    }
    @Test fun reusedExportFolderIsNeverDeletedOrModified() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val context = instrumentation.targetContext
        val tree = grantTree("root")
        val root = DocumentsContract.buildDocumentUriUsingTree(tree, "root")
        val source = Files.createTempDirectory(context.cacheDir.toPath(), "machine-reuse").toFile()
        var keep: android.net.Uri? = null
        try {
            val existing = DocumentsContract.createDocument(context.contentResolver, root, DocumentsContract.Document.MIME_TYPE_DIR, "keep")!!
            keep = existing
            val sentinel = DocumentsContract.createDocument(context.contentResolver, existing, "application/octet-stream", "sentinel")!!
            context.contentResolver.openOutputStream(sentinel)!!.use { it.write(byteArrayOf(42)) }
            source.resolve("machine.toml").writeText("test")
            MediaCancellation().use { cancellation ->
                assertThrows(IOException::class.java) {
                    MachineArchiveDocuments(context.contentResolver, tree, cancellation).exportFrom(source, "reuse") { }
                }
            }
            assertArrayEquals(byteArrayOf(42), context.contentResolver.openInputStream(sentinel)!!.use { it.readBytes() })
        } finally {
            keep?.let { DocumentsContract.deleteDocument(context.contentResolver, it) }
            source.deleteRecursively()
        }
    }
    @Test fun oversizedDirectoryIsRejected() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val context = instrumentation.targetContext
        val tree = grantTree("root/wide")
        val stage = Files.createTempDirectory(context.cacheDir.toPath(), "machine-wide").toFile()
        val destination = stage.resolve("source")
        try {
            MediaCancellation().use { cancellation ->
                assertThrows(IOException::class.java) {
                    MachineArchiveDocuments(context.contentResolver, tree, cancellation).importTo(destination)
                }
            }
        } finally {
            stage.deleteRecursively()
        }
    }
    @Test fun exportAcceptsUnknownDocumentSize() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val context = instrumentation.targetContext
        val tree = grantTree("root")
        val source = Files.createTempDirectory(context.cacheDir.toPath(), "machine-unknown-size").toFile()
        var exportedName: String? = null
        try {
            source.resolve("machine.toml").writeText("test")
            MediaCancellation().use { cancellation ->
                exportedName = MachineArchiveDocuments(context.contentResolver, tree, cancellation).exportFrom(source, "unknown") { }
            }
            val doc = DocumentsContract.buildDocumentUriUsingTree(tree, "root/$exportedName/machine.toml")
            assertArrayEquals("test".toByteArray(), context.contentResolver.openInputStream(doc)!!.use { it.readBytes() })
        } finally {
            exportedName?.let { name ->
                DocumentsContract.deleteDocument(context.contentResolver, DocumentsContract.buildDocumentUriUsingTree(tree, "root/$name"))
            }
            source.deleteRecursively()
        }
    }
}
