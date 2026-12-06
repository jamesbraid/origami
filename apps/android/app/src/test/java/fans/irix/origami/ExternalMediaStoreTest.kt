package fans.irix.origami

import java.io.File
import java.io.IOException
import java.nio.file.Files
import java.nio.file.attribute.PosixFilePermissions
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

class ExternalMediaStoreTest {
    @Test fun rejectsRootWithoutParent() {
        assertThrows(IOException::class.java) { ExternalMediaStore(File("")) }
    }

    @Test fun rejectsFilesWithoutParentPaths() {
        val root = File("build/external-store-parentless").apply { deleteRecursively(); mkdirs() }
        try {
            val store = ExternalMediaStore(root)
            val bareFile = File("bare-media")
            assertThrows(IOException::class.java) { store.publish(bareFile, "bare-media", null) }
            assertThrows(IOException::class.java) { store.release(bareFile) }
        } finally { root.deleteRecursively() }
    }

    @Test fun selectionCanBeClaimedOnlyOnceAndLivesUntilReleased() {
        val root = File("build/external-store-claim").apply { deleteRecursively(); mkdirs() }
        try {
            val store = ExternalMediaStore(root)
            val file = store.newStage("one.img").apply { writeText("data") }
            val selection = store.publish(file, "one.img", "application/octet-stream")
            assertEquals(selection, store.pending())
            val claimed = assertNotNullClaim(store.claim(selection.id))
            assertNull(store.pending())
            assertNull(store.claim(selection.id))
            assertFalse(store.discard(selection.id))
            assertEquals("data", claimed.readText())
            store.release(claimed)
            assertFalse(claimed.exists())
        } finally { root.deleteRecursively() }
    }

    @Test fun existingSelectionIsPreservedAndRestartRemovesOwnedOrphans() {
        val root = File("build/external-store-restart").apply { deleteRecursively(); mkdirs() }
        try {
            val store = ExternalMediaStore(root)
            val first = store.newStage("a.img").apply { writeText("a") }
            val old = store.publish(first, "a.img", null)
            val second = store.newStage("b.img").apply { writeText("b") }
            assertThrows(IOException::class.java) { store.publish(second, "b.img", null) }
            assertEquals(old, store.pending())
            assertEquals("a", first.readText())
            store.release(second)
            val restarted = ExternalMediaStore(root)
            assertNull(restarted.pending())
            assertFalse(first.exists())
            assertNull(restarted.claim(old.id))
        } finally { root.deleteRecursively() }
    }

    @Test fun replacingPendingSelectionDoesNotDeleteAClaimedFile() {
        val root = File("build/external-store-consumer").apply { deleteRecursively(); mkdirs() }
        try {
            val store = ExternalMediaStore(root)
            val first = store.newStage("first.img").apply { writeText("first") }
            val selection = store.publish(first, "first.img", null)
            val consumer = requireNotNull(store.claim(selection.id))
            val second = store.newStage("second.img").apply { writeText("second") }
            val replacement = store.publish(second, "second.img", null)
            assertTrue(store.discard(replacement.id))
            assertEquals("first", consumer.readText())
            store.release(consumer)
            assertFalse(consumer.exists())
        } finally { root.deleteRecursively() }
    }

    @Test fun restartPreservesUnmarkedUuidDirectory() {
        val root = File("build/external-store-unowned").apply { deleteRecursively(); mkdirs() }
        try {
            val unowned = File(root, "f10467b9-1424-4da9-8998-27a6ea3711fb").apply { mkdir() }
            val marker = File(unowned, "data").apply { writeText("keep") }
            val store = ExternalMediaStore(root)
            assertNull(store.pending())
            assertEquals("keep", marker.readText())
        } finally { root.deleteRecursively() }
    }

    @Test fun restartDoesNotFollowSymlinkedStage() {
        val root = File("build/external-store-symlink").apply { deleteRecursively(); mkdirs() }
        try {
            val outside = File(root, "outside").apply { mkdir() }
            File(outside, ".origami-external-media-v1").createNewFile()
            val data = File(outside, "data").apply { writeText("keep") }
            val link = File(root, "4364fa93-cfdc-488a-a132-f9ea8103f553")
            Files.createSymbolicLink(link.toPath(), outside.toPath().toAbsolutePath())
            ExternalMediaStore(root)
            assertTrue(Files.isSymbolicLink(link.toPath()))
            assertEquals("keep", data.readText())
        } finally { root.deleteRecursively() }
    }

    @Test fun emptyInterruptedCreatingDirectoryIsAdoptedWithoutReplacingIt() {
        val root = File("build/external-store-adopt").apply { deleteRecursively(); mkdirs() }
        try {
            val creating = File(root, ".creating")
            Files.createDirectory(creating.toPath(), PosixFilePermissions.asFileAttribute(PosixFilePermissions.fromString("rwx------")))
            val inode = Files.getAttribute(creating.toPath(), "unix:ino")
            val store = ExternalMediaStore(root)
            assertEquals(inode, Files.getAttribute(creating.toPath(), "unix:ino"))
            assertTrue(File(creating, ".origami-external-media-v1").isFile)
            val file = store.newStage("disk.img").apply { writeText("data") }
            assertEquals("data", file.readText())
            store.release(file)
        } finally { root.deleteRecursively() }
    }

    @Test fun markedInterruptedCreatingDirectoryIsCleaned() {
        val root = File("build/external-store-marked").apply { deleteRecursively(); mkdirs() }
        try {
            val creating = File(root, ".creating")
            Files.createDirectory(creating.toPath(), PosixFilePermissions.asFileAttribute(PosixFilePermissions.fromString("rwx------")))
            Files.createFile(File(creating, ".origami-external-media-v1").toPath(),
                PosixFilePermissions.asFileAttribute(PosixFilePermissions.fromString("rw-------")))
            ExternalMediaStore(root)
            assertFalse(creating.exists())
        } finally { root.deleteRecursively() }
    }

    @Test fun nonemptyUnmarkedCreatingDirectoryIsPreserved() {
        val root = File("build/external-store-unknown").apply { deleteRecursively(); mkdirs() }
        try {
            val creating = File(root, ".creating")
            Files.createDirectory(creating.toPath(), PosixFilePermissions.asFileAttribute(PosixFilePermissions.fromString("rwx------")))
            val data = File(creating, "unknown").apply { writeText("keep") }
            assertThrows(IOException::class.java) { ExternalMediaStore(root) }
            assertEquals("keep", data.readText())
        } finally { root.deleteRecursively() }
    }

    @Test fun symlinkedCreatingDirectoryIsPreserved() {
        val root = File("build/external-store-creating-link").apply { deleteRecursively(); mkdirs() }
        try {
            val outside = File(root, "outside").apply { mkdir() }
            val data = File(outside, "data").apply { writeText("keep") }
            val creating = File(root, ".creating")
            Files.createSymbolicLink(creating.toPath(), outside.toPath().toAbsolutePath())
            assertThrows(IOException::class.java) { ExternalMediaStore(root) }
            assertTrue(Files.isSymbolicLink(creating.toPath()))
            assertEquals("keep", data.readText())
        } finally { root.deleteRecursively() }
    }

    @Test fun sizeLimitRejectsOversizedUnknownInputAndRemovesPartial() {
        val root = File("build/external-store-limit").apply { deleteRecursively(); mkdirs() }
        try {
            val target = File(root, "disk.img")
            assertThrows(IOException::class.java) {
                stageMedia(target, null, { Long.MAX_VALUE }, { false }, maxBytes = 3) {
                    java.io.ByteArrayInputStream(byteArrayOf(1, 2, 3, 4))
                }
            }
            assertFalse(target.exists())
            assertFalse(File(root, "disk.img.partial").exists())
        } finally { root.deleteRecursively() }
    }

    private fun assertNotNullClaim(file: File?): File {
        assertNotNull(file)
        return requireNotNull(file)
    }
}
