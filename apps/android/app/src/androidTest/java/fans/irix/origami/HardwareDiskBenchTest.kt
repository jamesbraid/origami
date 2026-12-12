package fans.irix.origami

import android.content.Context
import android.util.Log
import androidx.test.core.app.ApplicationProvider
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertEquals
import org.junit.Assume.assumeTrue
import org.junit.Test
import uniffi.origami_ffi.*

/** Times an Octane2's boot to login and a 200 MB write inside IRIX, to compare disk cache modes. */
class HardwareDiskBenchTest {
    @Test fun qemuOctane2DiskWorkload() {
        val args = InstrumentationRegistry.getArguments()
        assumeTrue(args.getString("privateGuestDiskBench") == "octane2")
        val context = ApplicationProvider.getApplicationContext<Context>()
        val fixture = File(context.filesDir, "fixture")
        val root = File(context.filesDir, "bench-${System.nanoTime()}")
        val data = File(context.filesDir, "qemu")
        val digest = copyQemuRuntimeData(context.assets, data)
        OrigamiCore.openAndroid(root.absolutePath, context.applicationInfo.nativeLibraryDir,
            data.absolutePath, digest, context.cacheDir.absolutePath, null).use { core ->
            try {
                core.setAndroidMemoryInfo(androidHostMemory(context))
                val request = OrigamiCreateRequest("Bench", "octane2.1", null, null,
                    File(fixture, "ip30prom.bin").absolutePath, null, "qemu",
                    OrigamiSystemDisk.Image(File(fixture, "octane.chd").absolutePath, false, true), null)
                val key = core.createMachine(request).use { create ->
                    assertEquals(OrigamiOperationState.Succeeded, create.wait(300_000uL))
                    requireNotNull(create.resultMachine())
                }
                core.openMachine(key).use { machine ->
                    machine.setNetwork(OrigamiNetworkMode.NONE, "", null, null)
                    val console = Console(machine)
                    val started = System.nanoTime()
                    assertEquals(OrigamiOperationState.Succeeded, machine.start().use { it.wait(300_000uL) })
                    try {
                        console.await("login:", 1800)
                        val boot = millisSince(started)
                        Log.i("OrigamiDiskBench", "boot=$boot ms")
                        machine.consoleSend("root\n".toByteArray())
                        console.await("TERM =", 120)
                        machine.consoleSend("\n".toByteArray())
                        console.await("#", 120)
                        val asked = System.nanoTime()
                        machine.consoleSend(("dd if=/dev/zero of=/usr/tmp/origami-bench bs=64k count=3200; " +
                            "sync; rm /usr/tmp/origami-bench; sync; echo bench-\"\"done\n").toByteArray())
                        console.await("bench-done", 1800)
                        Log.i("OrigamiDiskBench", "boot=${boot} ms write200MB=${millisSince(asked)} ms")
                    } finally {
                        machine.stop(OrigamiStopKind.FORCE).use { it.wait(30_000uL) }
                    }
                }
            } finally {
                core.shutdown()
            }
        }
    }

    private class Console(private val machine: OrigamiMachine) {
        private var offset = 0uL
        private val tail = StringBuilder()

        fun await(text: String, seconds: Long) {
            val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(seconds)
            while (System.nanoTime() < deadline) {
                val chunk = machine.consoleRead(offset, 65536u)
                offset = chunk.next
                tail.append(chunk.bytes.toString(Charsets.UTF_8))
                val at = tail.indexOf(text)
                if (at >= 0) {
                    tail.delete(0, at + text.length)
                    return
                }
                if (tail.length > 8192) tail.delete(0, tail.length - 8192)
                Thread.sleep(100)
            }
            throw AssertionError("console never showed $text: $tail")
        }
    }

    private fun millisSince(start: Long) = TimeUnit.NANOSECONDS.toMillis(System.nanoTime() - start)
}
