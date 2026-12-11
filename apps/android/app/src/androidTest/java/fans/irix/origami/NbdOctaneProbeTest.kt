package fans.irix.origami

import android.content.Context
import android.net.LocalSocket
import android.net.LocalSocketAddress
import android.util.Log
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.security.MessageDigest
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Test
import uniffi.origami_ffi.*

class NbdOctaneProbeTest {
    @Test fun protectedBaseAndOverlaySurviveGuestWriteAndRestart() {
        val args = InstrumentationRegistry.getArguments()
        assumeTrue(args.getString("nbdOctane") == "true")
        val context = ApplicationProvider.getApplicationContext<Context>()
        val fixture = File(context.filesDir, "fixture")
        val prom = File(fixture, "ip30prom.bin")
        val existing = args.getString("existingMachine")
        val root = if (existing == null) File(context.filesDir, "nbd-machines").canonicalFile else {
            val requested = requireNotNull(args.getString("libraryRoot")) { "libraryRoot is required with existingMachine" }
            File(requested).canonicalFile
        }
        val privateRoot = context.filesDir.canonicalFile
        assertTrue("library root must be inside app-private files", root.toPath().startsWith(privateRoot.toPath()) && root != privateRoot)
        val existingMachine = existing?.let {
            val machine = File(it).canonicalFile
            assertEquals("machine must be a direct child of the library root", root, machine.parentFile)
            assertTrue("existing machine missing", machine.isDirectory)
            machine
        }
        val disk = if (existingMachine == null) {
            assertTrue("PROM fixture missing", prom.isFile)
            File(fixture, "octane.chd")
        } else {
            val receipts = File(existingMachine, "state/overlays").walkTopDown()
                .filter { it.name == "base.json" && it.isFile }.toList()
            assertEquals("existing overlay receipt count", 1, receipts.size)
            val stored = File(JSONObject(receipts.single().readText()).getString("path")).canonicalFile
            val drives = File(existingMachine, "drives").canonicalFile
            assertEquals("existing base outside managed drives", drives, stored.parentFile)
            stored
        }
        assertTrue("CHD base missing", disk.isFile)
        assertTrue("CHD base must be inside app-private files", disk.canonicalFile.toPath().startsWith(privateRoot.toPath()))
        fun hash(): String {
            val digest = MessageDigest.getInstance("SHA-256")
            disk.inputStream().use { input ->
                val buffer = ByteArray(1024 * 1024)
                while (true) {
                    val n = input.read(buffer)
                    if (n < 0) break
                    digest.update(buffer, 0, n)
                }
            }
            return digest.digest().joinToString("") { "%02x".format(it.toInt() and 255) }
        }
        val original = hash()
        args.getString("expectedChdSha256")?.let { assertEquals("unexpected CHD fixture", it, original) }
        val data = File(context.filesDir, "qemu")
        val digest = copyQemuRuntimeData(context.assets, data)
        val core = OrigamiCore.openAndroid(root.absolutePath, context.applicationInfo.nativeLibraryDir,
            data.absolutePath, digest, context.cacheDir.absolutePath, null)
        try {
            val key = if (existingMachine != null) {
                existingMachine.absolutePath
            } else {
                val offering = core.catalogue().first { it.engine == "qemu" && it.product == "octane2" }
                val create = core.createMachine(OrigamiCreateRequest("NBD Octane", offering.id, null, null,
                    prom.absolutePath, null, "qemu", OrigamiSystemDisk.Image(disk.absolutePath, false, true), null))
                val result = create.wait(300_000uL)
                assertEquals("create: $result", OrigamiOperationState.Succeeded, result)
                requireNotNull(create.resultMachine())
            }
            fun overlayFile(): File {
                val overlays = File(key, "state/overlays").walkTopDown().filter { it.name == "disk.qcow2" && it.isFile }.toList()
                assertEquals("private overlay count", 1, overlays.size)
                return overlays.single()
            }
            fun info(overlay: File): JSONObject {
                val native = File(context.applicationInfo.nativeLibraryDir)
                val proc = ProcessBuilder(File(native, "libqemu-img.so").absolutePath, "info", "-U", "--output=json", overlay.absolutePath)
                    .redirectErrorStream(true).apply { environment()["LD_LIBRARY_PATH"] = native.absolutePath }.start()
                if (!proc.waitFor(30, TimeUnit.SECONDS)) { proc.destroyForcibly(); error("qemu-img info timed out") }
                val text = proc.inputStream.bufferedReader().readText()
                assertEquals("qemu-img info: $text", 0, proc.exitValue())
                return JSONObject(text)
            }
            val oldBacking = if (args.getString("requireOldBacking") == "true") {
                val old = info(overlayFile())
                assertEquals("chd", old.optString("backing-filename-format"))
                assertEquals(disk.canonicalPath, File(old.getString("full-backing-filename")).canonicalPath)
                old.getString("backing-filename")
            } else null
            val machine = core.openMachine(key)
            try {
                if (existingMachine == null) machine.setNetwork(OrigamiNetworkMode.NONE, "", null, null)
                assertEquals(OrigamiNetworkMode.NONE, machine.settings().network.mode)
                val copyMode = args.getString("copyMode") == "true"
                core.setAndroidCopyMode(copyMode)
                ActivityScenario.launch(MainActivity::class.java).use { scenario ->
                    for (pass in 0..1) {
                        val started = machine.start().wait(300_000uL)
                        assertEquals("start $pass: $started; view=${machine.view()}", OrigamiOperationState.Succeeded, started)
                        val record = JSONObject(File(key, "state/run.json").readText())
                        val socketDir = requireNotNull(File(record.getString("qmp_socket")).parentFile)
                        val socketNames = { socketDir.list()?.filter { it.matches(Regex("b[0-9a-f]+")) }?.toSet().orEmpty() }
                        assertTrue("NBD socket missing during run", socketNames().isNotEmpty())
                        val handle = machine.framePlaneHandle().toLong()
                        assertTrue("no frame plane", handle != 0L)
                        val attached = CountDownLatch(1)
                        val frames = AtomicInteger()
                        val displayError = AtomicInteger()
                        var ready = false
                        scenario.onActivity { activity ->
                            val surface = FrameSurface(activity, handle, copyMode,
                                onPresented = { frames.incrementAndGet() }, onError = { displayError.set(it) }) { ok ->
                                ready = ok
                                attached.countDown()
                            }
                            activity.setContentView(surface)
                        }
                        try {
                            assertTrue("surface attachment timeout", attached.await(120, TimeUnit.SECONDS))
                            assertTrue("surface attachment failed", ready)
                            val console = GuestConsole(machine) {
                                Log.i("NbdEvidence", "pass=$pass frames=${frames.get()} error=${displayError.get()} view=${machine.view()} counters=${machine.androidDisplayCounters()}")
                                qmpEvidence(record)
                            }
                            console.evidence()
                            console.login()
                            if (pass == 0) {
                                console.line("echo NBD_PERSIST_20261202 > /var/tmp/nbd_probe")
                                console.line("sync; echo NBD_WRITE_DONE")
                                console.expect(Regex("(?m)^(?:# )?NBD_WRITE_DONE\\r?$"), 120)
                            } else {
                                console.line("cat /var/tmp/nbd_probe")
                                console.expect(Regex("(?m)^(?:# )?NBD_PERSIST_20261202\\r?$"), 120)
                            }
                            val overlay = overlayFile()
                            val identity = JSONObject(File(overlay.parentFile, "base.json").readText())
                            assertEquals("overlay base receipt", disk.canonicalPath, File(identity.getString("path")).canonicalPath)
                            val metadata = info(overlay)
                            if (oldBacking != null) {
                                assertEquals("CHD backing filename changed", oldBacking, metadata.optString("backing-filename"))
                                assertEquals("chd", metadata.optString("backing-filename-format"))
                            } else {
                                assertTrue("fresh overlay recorded a backing filename", !metadata.has("backing-filename"))
                            }
                            Log.i("NbdOctaneProbe", "pass=$pass machine=$key overlay=${overlay.absolutePath} size=${overlay.length()}")
                        } finally {
                            scenario.onActivity { it.setContentView(android.view.View(it)) }
                            NativeDisplay.releaseMachine(handle)
                            val stopped = machine.stop(OrigamiStopKind.CLEAN).wait(60_000uL)
                            assertEquals("stop $pass: $stopped", OrigamiOperationState.Succeeded, stopped)
                        }
                        val end = System.nanoTime() + TimeUnit.SECONDS.toNanos(15)
                        while (File(key, "state/run.json").exists() && System.nanoTime() < end) Thread.sleep(100)
                        assertTrue("runner record remains after stop", !File(key, "state/run.json").exists())
                        val socketDeadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(15)
                        while (socketNames().isNotEmpty() && System.nanoTime() < socketDeadline) Thread.sleep(100)
                        assertTrue("NBD socket remains after stop", socketNames().isEmpty())
                    }
                }
            } finally {
                machine.close()
            }
        } finally {
            core.shutdown()
            core.close()
            assertEquals("protected CHD changed", original, hash())
            Log.i("NbdOctaneProbe", "protected CHD SHA-256=$original")
        }
    }

    private fun qmpEvidence(record: JSONObject) {
        try {
            LocalSocket().use { socket ->
                socket.connect(LocalSocketAddress(record.getString("qmp_socket"), LocalSocketAddress.Namespace.FILESYSTEM))
                socket.soTimeout = 3000
                val input = socket.inputStream.bufferedReader()
                val output = socket.outputStream.bufferedWriter()
                fun receive(): JSONObject {
                    while (true) {
                        val message = JSONObject(input.readLine() ?: error("QMP closed"))
                        if (!message.has("event")) return message
                    }
                }
                fun command(name: String): JSONObject {
                    output.write(JSONObject().put("execute", name).toString() + "\n")
                    output.flush()
                    return receive()
                }
                assertTrue("QMP greeting missing", receive().has("QMP"))
                check(!command("qmp_capabilities").has("error"))
                val name = command("query-name").getJSONObject("return").optString("name")
                check(name == record.getString("name")) { "QMP endpoint identity mismatch" }
                Log.i("NbdEvidence", "status=${command("query-status")} blockstats=${command("query-blockstats")}")
            }
        } catch (error: Exception) {
            Log.w("NbdEvidence", "QMP observation failed: $error")
        }
    }

    private class GuestConsole(private val machine: OrigamiMachine, val evidence: () -> Unit) {
        private var offset = 0uL
        fun line(text: String) = machine.consoleSend((text + "\r").toByteArray(Charsets.US_ASCII))
        fun expect(pattern: Regex, seconds: Long): String {
            val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(seconds)
            val text = StringBuilder()
            var nextEvidence = System.nanoTime() + TimeUnit.SECONDS.toNanos(30)
            while (System.nanoTime() < deadline) {
                val chunk = machine.consoleRead(offset, 65536u)
                offset = chunk.next
                text.append(chunk.bytes.toString(Charsets.UTF_8))
                if (text.contains("password:", ignoreCase = true)) error("guest requested a password; stopping")
                if (pattern.containsMatchIn(text)) return text.toString()
                if (System.nanoTime() >= nextEvidence) {
                    evidence()
                    nextEvidence = System.nanoTime() + TimeUnit.SECONDS.toNanos(30)
                }
                if (text.length > 32768) text.delete(0, text.length - 16384)
                Thread.sleep(250)
            }
            error("timed out waiting for $pattern; last console output: ${text.takeLast(1000)}")
        }
        fun login() {
            line("")
            while (true) {
                val prompt = expect(Regex("Option\\? |login: ", RegexOption.IGNORE_CASE), 720)
                if (prompt.contains("login:", ignoreCase = true)) break
                line("1")
            }
            line("root")
            expect(Regex("TERM = \\(vt100\\) "), 120)
            line("")
            expect(Regex("# "), 120)
            line("exec /bin/sh")
            Thread.sleep(2000)
            line("true; echo NBD_SHELL_READY")
            expect(Regex("(?m)^(?:# )?NBD_SHELL_READY\\r?$"), 60)
        }
    }
}
