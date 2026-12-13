package fans.irix.origami

import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Test

class AndroidHardwareBufferProtocolTest {
    @Test fun producerKeepsPublishingWhileTheFirstBufferIsHeld() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        assumeTrue(InstrumentationRegistry.getArguments().getString("nativeAhbProtocol") == "true")
        val context = instrumentation.targetContext
        val binary = File(context.applicationInfo.nativeLibraryDir, "libahbproducer-test.so")
        assertTrue("native AHB producer test is missing", binary.isFile)
        val name = "path::tests::a_viewer_holding_its_first_gpu_buffer_is_sent_the_next_picture_in_another_slot"

        fun run(vararg args: String): String {
            val output = File.createTempFile("ahb-protocol-", ".log", context.cacheDir)
            try {
                val process = ProcessBuilder(binary.path, *args).redirectErrorStream(true)
                    .redirectOutput(output).start()
                if (!process.waitFor(30, TimeUnit.SECONDS)) {
                    process.destroyForcibly()
                    process.waitFor(5, TimeUnit.SECONDS)
                    throw AssertionError("native AHB producer test timed out")
                }
                val bytes = ByteArray(65536)
                val count = output.inputStream().use { it.read(bytes).coerceAtLeast(0) }
                val text = String(bytes, 0, count, Charsets.UTF_8)
                assertEquals(text, 0, process.exitValue())
                return text
            } finally {
                output.delete()
            }
        }

        assertTrue("test binary does not contain the requested test", run("--list").contains(name))
        val result = run(name, "--exact", "--nocapture", "--test-threads=1")
        assertTrue(result, result.contains("1 passed"))
    }
}
