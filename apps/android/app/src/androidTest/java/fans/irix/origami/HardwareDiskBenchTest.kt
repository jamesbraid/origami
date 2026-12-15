package fans.irix.origami

import android.content.Context
import android.util.Log
import androidx.test.core.app.ApplicationProvider
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Test
import uniffi.origami_ffi.*

/**
 * Times an Octane2's boot to login and a 200 MB write inside IRIX, to compare disk cache modes, then
 * powers it off and checks a file written before that is still there after the next boot.
 */
class HardwareDiskBenchTest {
    @Test fun qemuOctane2DiskWorkload() {
        val args = InstrumentationRegistry.getArguments()
        assumeTrue(args.getString("privateGuestDiskBench") == "octane2")
        // The first start of a 1.4 GB overlay on an emulated arm64 CPU outlasts the 120 s default.
        android.system.Os.setenv("ORIGAMI_QMP_TIMEOUT", "900", true)
        val context = ApplicationProvider.getApplicationContext<Context>()
        val fixture = File(context.filesDir, "fixture")
        val root = File(context.filesDir, "bench-${System.nanoTime()}")
        val data = File(context.filesDir, "qemu")
        val digest = copyQemuRuntimeData(context.assets, data)
        openAndroidCore(root.absolutePath, context.applicationInfo.nativeLibraryDir,
            data.absolutePath, digest, context.cacheDir.absolutePath, null).use { core ->
            try {
                core.setAndroidMemoryInfo(androidHostMemory(context))
                val request = localMachineRequest("Bench", "octane2.1", "qemu",
                    File(fixture, "ip30prom.bin").absolutePath, File(fixture, "octane.chd").absolutePath)
                val key = core.createMachine(request).use { create ->
                    // The create copies the 1.4 GB disk into the machine.
                    assertEquals(OrigamiOperationState.Succeeded, create.wait(900_000uL))
                    requireNotNull(create.resultMachine())
                }
                core.openMachine(key).use { machine ->
                    machine.setNetwork(OrigamiNetworkMode.NONE, "", null, null)
                    val marker = "origami-persist-${System.nanoTime()}"
                    val console = Console(machine)
                    val started = System.nanoTime()
                    assertEquals(OrigamiOperationState.Succeeded, machine.start().use { it.wait(300_000uL) })
                    try {
                        console.login(1800)
                        val boot = millisSince(started)
                        val asked = System.nanoTime()
                        machine.consoleSend(("dd if=/dev/zero of=/usr/tmp/origami-bench bs=64k count=3200; " +
                            "sync; rm /usr/tmp/origami-bench; sync; echo bench-\"\"done\n").toByteArray())
                        console.await("bench-done", 1800)
                        Log.i("OrigamiDiskBench", "boot=${boot} ms write200MB=${millisSince(asked)} ms")
                        // A write that must reach the disk through the power off the app sends.
                        machine.consoleSend("echo $marker > /var/tmp/origami-marker; sync; echo marker-\"\"written\n".toByteArray())
                        console.await("marker-written", 120)
                        powerOff(machine, key)
                    } finally {
                        forceStopIfRunning(machine)
                    }
                    assertEquals(OrigamiOperationState.Succeeded, machine.start().use { it.wait(300_000uL) })
                    try {
                        val again = Console(machine)
                        again.login(1800)
                        machine.consoleSend("cat /var/tmp/origami-marker; echo marker-\"\"read\n".toByteArray())
                        val line = again.awaitLine(marker, 120)
                        again.await("marker-read", 120)
                        Log.i("OrigamiDiskBench", "marker after restart: $line")
                    } finally {
                        forceStopIfRunning(machine)
                    }
                }
            } finally {
                core.shutdown()
            }
        }
    }

    // The stop the Power off button sends. QEMU folds the disk as it quits, which can outlast the
    // 30 s the stop call waits and answer BUSY, so wait for the exit itself; a kill there loses writes.
    private fun powerOff(machine: OrigamiMachine, key: String) {
        val asked = System.nanoTime()
        val stop = machine.stop(OrigamiStopKind.CLEAN).use { it.wait(300_000uL) }
        assertTrue("power off: $stop", stop == OrigamiOperationState.Succeeded ||
            (stop is OrigamiOperationState.Failed && stop.kind == OrigamiErrorKind.BUSY))
        val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(600)
        val record = File(key, "state/run.json")
        while ((record.exists() || machine.view().state == OrigamiMachineState.RUNNING) && System.nanoTime() < deadline) {
            Thread.sleep(100)
        }
        val view = machine.view()
        Log.i("OrigamiDiskBench", "power off: $stop; ended after ${millisSince(asked)} ms; state=${view.state} exitCode=${view.exitCode}")
        assertTrue("QEMU still running after power off: $view", !record.exists() && view.state != OrigamiMachineState.RUNNING)
        assertEquals("QEMU did not exit cleanly: $view", 0, view.exitCode)
    }

    private fun forceStopIfRunning(machine: OrigamiMachine) {
        val state = machine.view().state
        if (state == OrigamiMachineState.RUNNING || state == OrigamiMachineState.PAUSED) {
            machine.stop(OrigamiStopKind.FORCE).use { it.wait(30_000uL) }
        }
    }

    private class Console(private val machine: OrigamiMachine) {
        private var offset = 0uL
        private val tail = StringBuilder()

        fun login(seconds: Long) {
            await("login:", seconds)
            machine.consoleSend("root\n".toByteArray())
            await("TERM =", 120)
            machine.consoleSend("\n".toByteArray())
            await("#", 120)
        }

        /** Waits for [text] alone on a console line, which the echo of a typed command never is. */
        fun awaitLine(text: String, seconds: Long): String =
            Regex("(?m)^" + Regex.escape(text) + "\r?$").let { await(it, seconds) }

        fun await(text: String, seconds: Long) {
            await(Regex(Regex.escape(text)), seconds)
        }

        private fun await(pattern: Regex, seconds: Long): String {
            val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(seconds)
            while (System.nanoTime() < deadline) {
                val chunk = machine.consoleRead(offset, 65536u)
                offset = chunk.next
                tail.append(chunk.bytes.toString(Charsets.UTF_8))
                val found = pattern.find(tail)
                if (found != null) {
                    tail.delete(0, found.range.last + 1)
                    return found.value.trim()
                }
                if (tail.length > 8192) tail.delete(0, tail.length - 8192)
                Thread.sleep(100)
            }
            throw AssertionError("console never showed ${pattern.pattern}: $tail")
        }
    }

    private fun millisSince(start: Long) = TimeUnit.NANOSECONDS.toMillis(System.nanoTime() - start)
}
