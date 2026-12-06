package fans.irix.origami

import android.content.Context
import android.util.Log
import androidx.test.core.app.ApplicationProvider
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.security.MessageDigest
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Test

class OverlayProbeTest {
    @Test fun qcowOverlayKeepsChdBaseUnchanged() {
        assumeTrue(InstrumentationRegistry.getArguments().getString("overlayProbe") == "true")
        val context = ApplicationProvider.getApplicationContext<Context>()
        val lib = File(context.applicationInfo.nativeLibraryDir)
        val base = File(context.filesDir, "fixture/octane.chd")
        val overlay = File(context.cacheDir, "probe-${System.nanoTime()}.qcow2")
        fun sha256(file: File): String {
            val hash = MessageDigest.getInstance("SHA-256")
            file.inputStream().use { input ->
                val buffer = ByteArray(1024 * 1024)
                while (true) {
                    val n = input.read(buffer)
                    if (n < 0) break
                    hash.update(buffer, 0, n)
                }
            }
            return hash.digest().joinToString("") { "%02x".format(it) }
        }
        fun run(vararg arguments: String): String {
            val process = ProcessBuilder(*arguments).redirectErrorStream(true).apply {
                environment()["LD_LIBRARY_PATH"] = lib.absolutePath
            }.start()
            val finished = process.waitFor(120, TimeUnit.SECONDS)
            if (!finished) process.destroyForcibly()
            val output = process.inputStream.bufferedReader().readText()
            assertTrue("command timed out: $output", finished)
            assertEquals(output, 0, process.exitValue())
            return output
        }
        val original = sha256(base)
        assertEquals("961102a88165a1ed9c23d416605084cefebf799c75ad2a044bfff34484e07a8a", original)
        try {
            val img = File(lib, "libqemu-img.so").absolutePath
            Log.i("OrigamiOverlay", run(img, "create", "-f", "qcow2", "-F", "chd", "-b", base.absolutePath, overlay.absolutePath))
            val info = run(img, "info", "--output=json", "--backing-chain", overlay.absolutePath)
            Log.i("OrigamiOverlay", info)
            assertTrue(info, info.contains(base.absolutePath))
            val io = File(lib, "libqemu-io.so")
            if (io.isFile) Log.i("OrigamiOverlay", run(io.absolutePath, "-f", "qcow2", "-c", "write -P 0x5a 0 512", overlay.absolutePath))
            assertEquals(original, sha256(base))
            assertTrue("overlay missing", overlay.isFile)
        } finally {
            overlay.delete()
        }
    }
}
