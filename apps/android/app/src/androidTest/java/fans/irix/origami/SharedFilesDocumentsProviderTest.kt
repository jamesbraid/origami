package fans.irix.origami

import android.provider.DocumentsContract
import android.system.ErrnoException
import android.system.OsConstants
import android.system.StructStat
import android.system.Os
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.nio.file.Files
import java.util.UUID
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class SharedFilesDocumentsProviderTest {
    @Test fun sharedFilesAreAccessibleAndCannotEscapeOrOverwrite() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val resolver = context.contentResolver
        val authority = context.packageName + ".shared.documents"
        val root = DocumentsContract.buildDocumentUri(authority, "shared")
        val name = "test-${UUID.randomUUID()}"
        val outside = File(context.cacheDir, "$name-outside").apply { writeText("outside") }
        val topPath = File(context.filesDir, "$SHARED_FILES_ROOT/$name")
        val folderPath = File(topPath, "inside")
        var folder: android.net.Uri? = null
        try {
            resolver.query(DocumentsContract.buildRootsUri(authority), null, null, null, null)!!.use {
                assertTrue(it.moveToFirst())
                assertEquals("shared", it.getString(it.getColumnIndexOrThrow(DocumentsContract.Root.COLUMN_ROOT_ID)))
                val flags = it.getInt(it.getColumnIndexOrThrow(DocumentsContract.Root.COLUMN_FLAGS))
                assertEquals(0, flags and DocumentsContract.Root.FLAG_SUPPORTS_CREATE)
                assertTrue(flags and DocumentsContract.Root.FLAG_SUPPORTS_IS_CHILD != 0)
                assertTrue(it.getInt(it.getColumnIndexOrThrow(DocumentsContract.Root.COLUMN_ICON)) != 0)
            }
            resolver.query(root, null, null, null, null)!!.use {
                assertTrue(it.moveToFirst())
                val flags = it.getInt(it.getColumnIndexOrThrow(DocumentsContract.Document.COLUMN_FLAGS))
                assertEquals(0, flags and DocumentsContract.Document.FLAG_DIR_SUPPORTS_CREATE)
            }
            assertThrows(Exception::class.java) { DocumentsContract.createDocument(resolver, root, DocumentsContract.Document.MIME_TYPE_DIR, name) }
            assertTrue(topPath.mkdir())
            val sharedFolder = DocumentsContract.buildDocumentUri(authority, "shared/$name")
            resolver.query(sharedFolder, null, null, null, null)!!.use {
                assertTrue(it.moveToFirst())
                val flags = it.getInt(it.getColumnIndexOrThrow(DocumentsContract.Document.COLUMN_FLAGS))
                assertEquals(0, flags and DocumentsContract.Document.FLAG_SUPPORTS_DELETE)
                assertEquals(0, flags and DocumentsContract.Document.FLAG_SUPPORTS_RENAME)
                assertTrue(flags and DocumentsContract.Document.FLAG_DIR_SUPPORTS_CREATE != 0)
            }
            assertThrows(Exception::class.java) { DocumentsContract.renameDocument(resolver, sharedFolder, "$name-renamed") }
            assertThrows(Exception::class.java) { DocumentsContract.deleteDocument(resolver, sharedFolder) }
            assertTrue(topPath.isDirectory)
            assertThrows(Exception::class.java) { DocumentsContract.createDocument(resolver, root, "application/octet-stream", "$name-file") }
            val createdFolder = requireNotNull(DocumentsContract.createDocument(resolver, sharedFolder, DocumentsContract.Document.MIME_TYPE_DIR, "inside"))
            folder = createdFolder
            val document = requireNotNull(DocumentsContract.createDocument(resolver, createdFolder, "application/octet-stream", "guest.txt"))
            resolver.openOutputStream(document)!!.use { it.write(byteArrayOf(1, 2, 3)) }
            assertArrayEquals(byteArrayOf(1, 2, 3), File(folderPath, "guest.txt").readBytes())
            assertThrows(Exception::class.java) { DocumentsContract.deleteDocument(resolver, sharedFolder) }
            assertArrayEquals(byteArrayOf(1, 2, 3), File(folderPath, "guest.txt").readBytes())
            File(folderPath, "from-guest.txt").writeText("guest")
            val guest = DocumentsContract.buildDocumentUri(authority, "shared/$name/inside/from-guest.txt")
            assertEquals("guest", resolver.openInputStream(guest)!!.bufferedReader().use { it.readText() })
            val renamed = requireNotNull(DocumentsContract.renameDocument(resolver, document, "renamed.txt"))
            assertArrayEquals(byteArrayOf(1, 2, 3), resolver.openInputStream(renamed)!!.use { it.readBytes() })
            assertThrows(Exception::class.java) { DocumentsContract.renameDocument(resolver, renamed, "from-guest.txt") }
            assertEquals("guest", File(folderPath, "from-guest.txt").readText())
            assertArrayEquals(byteArrayOf(1, 2, 3), File(folderPath, "renamed.txt").readBytes())
            val first = requireNotNull(DocumentsContract.createDocument(resolver, createdFolder, DocumentsContract.Document.MIME_TYPE_DIR, "first"))
            DocumentsContract.createDocument(resolver, createdFolder, DocumentsContract.Document.MIME_TYPE_DIR, "second")
            File(folderPath, "second/keep").writeText("keep")
            assertThrows(Exception::class.java) { DocumentsContract.renameDocument(resolver, first, "second") }
            assertEquals("keep", File(folderPath, "second/keep").readText())
            val link = File(folderPath, "link")
            Files.createSymbolicLink(link.toPath(), outside.toPath())
            val linkUri = DocumentsContract.buildDocumentUri(authority, "shared/$name/inside/link")
            assertThrows(Exception::class.java) { resolver.openFileDescriptor(linkUri, "r") }
            val traversal = DocumentsContract.buildDocumentUri(authority, "shared/../$name-outside")
            assertThrows(Exception::class.java) { resolver.openFileDescriptor(traversal, "r") }
            assertEquals("outside", outside.readText())
            assertTrue(DocumentsContract.deleteDocument(resolver, renamed))
            assertTrue(DocumentsContract.deleteDocument(resolver, guest))
            File(folderPath, "nested").mkdir()
            File(folderPath, "nested/data").writeText("nested")
            assertTrue(DocumentsContract.deleteDocument(resolver, createdFolder))
            folder = null
            assertFalse(folderPath.exists())
            assertTrue(topPath.isDirectory)
            assertEquals("outside", outside.readText())
        } finally {
            File(folderPath, "link").toPath().let { Files.deleteIfExists(it) }
            File(folderPath, "guest.txt").delete()
            File(folderPath, "renamed.txt").delete()
            File(folderPath, "from-guest.txt").delete()
            File(folderPath, "nested/data").delete()
            File(folderPath, "nested").delete()
            File(folderPath, "second/keep").delete()
            File(folderPath, "second").delete()
            File(folderPath, "first").delete()
            folder?.let { DocumentsContract.deleteDocument(resolver, it) }
            topPath.delete()
            outside.delete()
        }
    }
    @Test fun overDepthDeletePreservesEveryFile() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val resolver = context.contentResolver
        val authority = context.packageName + ".shared.documents"
        val name = "depth-${UUID.randomUUID()}"
        val topPath = File(context.filesDir, "$SHARED_FILES_ROOT/$name")
        File(context.filesDir, SHARED_FILES_ROOT).mkdirs()
        assertTrue(topPath.mkdir())
        val sharedFolder = DocumentsContract.buildDocumentUri(authority, "shared/$name")
        val folder = requireNotNull(DocumentsContract.createDocument(resolver, sharedFolder, DocumentsContract.Document.MIME_TYPE_DIR, "inside"))
        val folderPath = File(topPath, "inside")
        try {
            val marker = File(folderPath, "marker").apply { writeText("keep") }
            var deep = folderPath
            repeat(33) { index -> deep = File(deep, "d$index").apply { mkdir() } }
            val leaf = File(deep, "leaf").apply { writeText("keep") }
            assertThrows(Exception::class.java) { DocumentsContract.deleteDocument(resolver, folder) }
            assertEquals("keep", marker.readText())
            assertEquals("keep", leaf.readText())
        } finally {
            folderPath.deleteRecursively()
            topPath.delete()
        }
    }
    @Test fun hardLinkPreventsFolderDeletionWithoutChangingFiles() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val resolver = context.contentResolver
        val authority = context.packageName + ".shared.documents"
        val name = "hardlink-${UUID.randomUUID()}"
        val topPath = File(context.filesDir, "$SHARED_FILES_ROOT/$name")
        val outside = File(context.filesDir, "$name-outside").apply { writeText("outside") }
        File(context.filesDir, SHARED_FILES_ROOT).mkdirs()
        assertTrue(topPath.mkdir())
        val sharedFolder = DocumentsContract.buildDocumentUri(authority, "shared/$name")
        val folder = requireNotNull(DocumentsContract.createDocument(resolver, sharedFolder, DocumentsContract.Document.MIME_TYPE_DIR, "inside"))
        val folderPath = File(topPath, "inside")
        try {
            val marker = File(folderPath, "marker").apply { writeText("keep") }
            val local = File(folderPath, "local").apply { writeText("local") }
            val localLink = File(folderPath, "local-link")
            try {
                Os.link(local.absolutePath, localLink.absolutePath)
            } catch (failure: ErrnoException) {
                if (failure.errno == OsConstants.EACCES || failure.errno == OsConstants.EPERM) {
                    assumeTrue("Android denied same-directory hardlink creation (errno ${failure.errno})", false)
                }
                throw AssertionError("same-directory link failed with errno ${failure.errno}", failure)
            }
            Files.delete(localLink.toPath())
            local.delete()
            try {
                Os.link(outside.absolutePath, File(folderPath, "link").absolutePath)
            } catch (failure: ErrnoException) {
                if (failure.errno == OsConstants.EACCES || failure.errno == OsConstants.EPERM) {
                    assumeTrue("Android denied cross-directory hardlink creation (errno ${failure.errno})", false)
                }
                throw AssertionError("cross-directory link failed with errno ${failure.errno}", failure)
            }
            assertThrows(Exception::class.java) { DocumentsContract.deleteDocument(resolver, folder) }
            assertEquals("keep", marker.readText())
            assertEquals("outside", outside.readText())
        } finally {
            Files.deleteIfExists(File(folderPath, "link").toPath())
            File(folderPath, "marker").delete()
            File(folderPath, "local-link").delete()
            File(folderPath, "local").delete()
            folderPath.delete()
            topPath.delete()
            outside.delete()
        }
    }
    @Test fun reportedHardLinkPreventsDeletionBeforeAnyFileIsRemoved() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val resolver = context.contentResolver
        val authority = context.packageName + ".shared.documents"
        val name = "reported-link-${UUID.randomUUID()}"
        val root = File(context.filesDir, SHARED_FILES_ROOT).apply { mkdirs() }
        val topPath = File(root, name).apply { mkdir() }
        val sharedFolder = DocumentsContract.buildDocumentUri(authority, "shared/$name")
        val folder = requireNotNull(DocumentsContract.createDocument(resolver, sharedFolder, DocumentsContract.Document.MIME_TYPE_DIR, "inside"))
        val folderPath = File(topPath, "inside")
        try {
            val marker = File(folderPath, "marker").apply { writeText("keep") }
            val link = File(folderPath, "link").apply { writeText("linked") }
            resolver.acquireContentProviderClient(folder)!!.use { client ->
                val provider = client.localContentProvider as SharedFilesDocumentsProvider
                assertThrows(Exception::class.java) {
                    provider.deleteDocumentWithStat("shared/$name/inside") { path ->
                        val actual = Os.lstat(path)
                        if (path.substringAfterLast('/') != "link") actual else StructStat(
                            actual.st_dev, actual.st_ino, actual.st_mode, 2L, actual.st_uid, actual.st_gid,
                            actual.st_rdev, actual.st_size, actual.st_atim, actual.st_mtim, actual.st_ctim,
                            actual.st_blksize, actual.st_blocks,
                        )
                    }
                }
            }
            assertEquals("keep", marker.readText())
            assertEquals("linked", link.readText())
        } finally {
            File(folderPath, "marker").delete()
            File(folderPath, "link").delete()
            folderPath.delete()
            topPath.delete()
        }
    }
}
