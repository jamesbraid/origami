package fans.irix.origami

import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Test

class AndroidHardwareImportTest {
    @Test fun hardwareBuffersImportAndHandOffOnTheDeviceGpu() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        assumeTrue(InstrumentationRegistry.getArguments().getString("nativeAhbProtocol") == "true")
        val context = instrumentation.targetContext
        val binary = File(context.applicationInfo.nativeLibraryDir, "libahbrender-test.so")
        assertTrue("native render test is missing", binary.isFile)
        val output = File.createTempFile("ahb-render-", ".log", context.cacheDir)
        try {
            val builder = ProcessBuilder(binary.path, "android::", "--test-threads=1", "--nocapture")
                .redirectErrorStream(true).redirectOutput(output)
            builder.environment()["WGPU_DEBUG"] = "0"
            val process = builder.start()
            if (!process.waitFor(120, TimeUnit.SECONDS)) {
                process.destroyForcibly()
                process.waitFor(5, TimeUnit.SECONDS)
                throw AssertionError("native render test timed out")
            }
            val text = output.readText()
            assertEquals(text, 0, process.exitValue())
            // A test that finds no hardware-buffer device says so and passes: that is a failure here.
            assertFalse(text, text.contains("skipped:"))
            for (name in listOf("two_buffers_import_on_one_device", "a_buffer_the_cpu_writes_rarely_imports")) {
                assertTrue(text, text.contains("$name ... ok"))
            }
            assertTrue(text, text.contains("pixels_written_before_the_import_and_between_frames_reach_the_head ... ok"))
        } finally {
            output.delete()
        }
    }
}
