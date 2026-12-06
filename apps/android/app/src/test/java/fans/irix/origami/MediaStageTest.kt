package fans.irix.origami

import java.io.ByteArrayInputStream
import java.io.File
import java.io.IOException
import java.io.InputStream
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assert.assertThrows
import org.junit.Assert.fail
import org.junit.Test

class MediaStageTest {
    @Test fun cleanupRemovesOnlyMarkedStagesAndPreservesSymlinks() {
        val root = File("build/media-stage-cleanup").apply { deleteRecursively(); mkdirs() }
        val stage = File(root, "e7215a7e-b38e-45c9-b918-12cdb8581ae7")
        val legacy = File(root, "17a28a55-f9d5-442f-a7b6-3c607ac0cdd6").apply { mkdir() }
        val outside = File(root, "outside").apply { mkdir() }
        val link = File(root, "4efb4c2e-706d-48eb-8d05-09875e6f9660")
        reserveMediaStage(stage)
        stage.mkdir()
        File(stage, "drives").mkdir()
        File(stage, "drives/disk.img.partial").writeText("partial")
        File(legacy, "data").writeText("keep")
        File(outside, "data").writeText("outside")
        java.nio.file.Files.createSymbolicLink(link.toPath(), outside.toPath().toAbsolutePath())
        try {
            clearAbandonedMedia(root)
            assertFalse(stage.exists())
            assertEquals("keep", File(legacy, "data").readText())
            assertEquals("outside", File(outside, "data").readText())
            assertTrue(java.nio.file.Files.isSymbolicLink(link.toPath()))
        } finally {
            root.deleteRecursively()
        }
    }

    @Test fun cancelledCopyReportsTypedCancellationAndRemovesPartial() {
        val root = File("build/media-stage-cancelled").apply { mkdirs() }
        try {
            val target = File(root, "disk.img")
            assertThrows(MediaCancelledException::class.java) {
                stageMedia(target, 4, { 100 }, { true }) { ByteArrayInputStream(byteArrayOf(1, 2, 3, 4)) }
            }
            assertFalse(target.exists())
            assertFalse(File(root, "disk.img.partial").exists())
        } finally { root.deleteRecursively() }
    }

    @Test fun reportsKnownCopyProgressAndKeepsUnknownLengthIndeterminate() {
        val root = File("build/media-stage-progress").apply { mkdirs() }
        val target = File(root, "disk.chd")
        val bytes = ByteArray(512 * 1024) { it.toByte() }
        try {
            for (length in listOf(bytes.size.toLong(), null)) {
                val fractions = mutableListOf<Float>()
                stageMedia(target, length, { Long.MAX_VALUE }, { false }, onProgress = { fractions += it }) {
                    ByteArrayInputStream(bytes)
                }
                assertArrayEquals(bytes, target.readBytes())
                assertEquals(if (length == null) emptyList<Float>() else listOf(0.5f, 1f), fractions)
            }
        } finally {
            target.delete()
            root.delete()
        }
    }

    @Test fun failureAndCancellationPreserveExistingFile() {
        val dir = File("build/media-stage-test").apply { mkdirs() }
        val target = File(dir, "disk.img").apply { writeText("existing") }
        try {
            try {
                stageMedia(target, 4, { 100 }, { false }) { ByteArrayInputStream(byteArrayOf(1, 2)) }
                fail("short input accepted")
            } catch (_: IOException) { }
            assertEquals("existing", target.readText())
            try {
                stageMedia(target, null, { 100 }, { false }) {
                    object : InputStream() {
                        private var readOnce = false
                        override fun read(): Int {
                            if (readOnce) throw IOException("provider failed")
                            readOnce = true
                            return 1
                        }
                    }
                }
                fail("provider failure accepted")
            } catch (_: IOException) { }
            assertEquals("existing", target.readText())
            try {
                stageMedia(target, 4, { 100 }, { true }) { ByteArrayInputStream(byteArrayOf(1, 2, 3, 4)) }
                fail("cancelled input accepted")
            } catch (_: IOException) { }
            assertEquals("existing", target.readText())
            try {
                stageMedia(target, 4, { 3 }, { false }) { ByteArrayInputStream(byteArrayOf(1, 2, 3, 4)) }
                fail("insufficient space accepted")
            } catch (_: IOException) { }
            assertEquals("existing", target.readText())
            assertFalse(File(dir, "disk.img.partial").exists())
            stageMedia(target, 4, { 100 }, { false }) { ByteArrayInputStream(byteArrayOf(1, 2, 3, 4)) }
            assertArrayEquals(byteArrayOf(1, 2, 3, 4), target.readBytes())
        } finally {
            target.delete()
            dir.delete()
        }
    }
}
