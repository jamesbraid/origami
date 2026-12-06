package fans.irix.origami

import android.net.Uri
import android.os.ParcelFileDescriptor
import android.provider.OpenableColumns
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.io.IOException
import java.nio.file.Files
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertFalse
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Assert.fail
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class MediaProviderTest {
    private val authority = InstrumentationRegistry.getInstrumentation().context.packageName + ".media.fixture.provider"

    @Test fun openedFileSizeTakesPrecedenceOverStaleProviderSize() {
        importStaleFixture("stale-file", statSize = 4)
    }

    @Test fun streamingProviderSizeIsAdvisory() {
        importStaleFixture("stale-pipe", statSize = -1)
    }

    private fun importStaleFixture(path: String, statSize: Long) {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val resolver = context.contentResolver
        val uri = Uri.parse("content://$authority/$path")
        val dir = Files.createTempDirectory(context.cacheDir.toPath(), "document-size").toFile()
        try {
            resolver.query(uri, arrayOf(OpenableColumns.SIZE), null, null, null)!!.use { cursor ->
                check(cursor.moveToFirst())
                assertEquals(2L, cursor.getLong(cursor.getColumnIndexOrThrow(OpenableColumns.SIZE)))
            }
            val descriptor = resolver.openFileDescriptor(uri, "r")!!
            ParcelFileDescriptor.AutoCloseInputStream(descriptor).use {
                assertEquals(statSize, descriptor.statSize)
                assertArrayEquals(byteArrayOf(1, 2, 3, 4), it.readBytes())
            }
            MediaCancellation().use { cancel ->
                val staged = stageDocument(resolver, uri, dir, "disk", cancel)
                assertEquals("disk.chd", staged.name)
                assertArrayEquals(byteArrayOf(1, 2, 3, 4), staged.readBytes())
            }
        } finally {
            dir.deleteRecursively()
        }
    }

    @Test fun failedReliableStreamPreservesTheStagedFile() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val dir = Files.createTempDirectory(context.cacheDir.toPath(), "document-error").toFile()
        val target = File(dir, "disk.chd").apply { writeText("existing") }
        try {
            MediaCancellation().use { cancel ->
                assertThrows(IOException::class.java) {
                    stageDocument(context.contentResolver, Uri.parse("content://$authority/failed-pipe"), dir, "disk", cancel)
                }
            }
            assertEquals("existing", target.readText())
            assertFalse(File(dir, "disk.chd.partial").exists())
        } finally {
            dir.deleteRecursively()
        }
    }

    @Test fun stalledProviderCanBeCancelled() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val dir = File(context.filesDir, "media-provider-cancel").apply { mkdirs() }
        val target = File(dir, "disk").apply { writeText("existing") }
        val cancel = MediaCancellation()
        val worker = Executors.newSingleThreadExecutor()
        try {
            val task = worker.submit<File> {
                stageDocument(context.contentResolver, Uri.parse("content://$authority/stall"), dir, "disk", cancel)
            }
            val partial = File(dir, "disk.partial")
            val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(5)
            while (partial.length() != 1L && System.nanoTime() < deadline) Thread.sleep(10)
            assertEquals("provider did not start streaming", 1L, partial.length())
            cancel.cancel()
            try {
                task.get(5, TimeUnit.SECONDS)
                fail("cancelled provider accepted")
            } catch (_: java.util.concurrent.ExecutionException) { }
            assertEquals("existing", target.readText())
            assertFalse(File(dir, "disk.partial").exists())
        } finally {
            cancel.cancel()
            worker.shutdownNow()
            target.delete()
            dir.delete()
        }
    }

    @Test fun stalledDestinationCanBeCancelled() {
        val pipe = ParcelFileDescriptor.createPipe()
        val cancel = MediaCancellation()
        val worker = Executors.newSingleThreadExecutor()
        try {
            val task = worker.submit {
                cancel.output(pipe[1]).use { it.write(ByteArray(1024 * 1024)) }
            }
            Thread.sleep(200)
            assertFalse("destination did not block", task.isDone)
            cancel.cancel()
            try {
                task.get(5, TimeUnit.SECONDS)
                fail("cancelled destination accepted")
            } catch (_: java.util.concurrent.ExecutionException) { }
        } finally {
            cancel.cancel()
            worker.shutdownNow()
            pipe[0].close()
            cancel.close()
        }
    }

    @Test fun shortProviderReadPreservesFileAndRetrySucceeds() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val dir = File(context.filesDir, "media-provider-test").apply { mkdirs() }
        val target = File(dir, "disk.img").apply { writeText("existing") }
        fun import(path: String) = stageMedia(target, 4, { dir.usableSpace }, { false }) {
            context.contentResolver.openInputStream(Uri.parse("content://$authority/$path"))!!
        }
        try {
            try {
                import("short")
                fail("short provider stream accepted")
            } catch (_: IOException) { }
            assertEquals("existing", target.readText())
            import("full")
            assertArrayEquals(byteArrayOf(1, 2, 3, 4), target.readBytes())
        } finally {
            target.delete()
            dir.delete()
        }
    }
}
