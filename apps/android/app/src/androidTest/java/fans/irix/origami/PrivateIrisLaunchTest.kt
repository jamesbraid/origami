package fans.irix.origami

import android.content.Context
import android.util.Log
import androidx.test.core.app.ApplicationProvider
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import java.security.MessageDigest
import java.util.concurrent.TimeUnit
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Test
import uniffi.origami_ffi.*

class PrivateIrisLaunchTest {
    @Test fun bootsOfflineIndyWithProtectedBase() {
        assumeTrue(InstrumentationRegistry.getArguments().getString("privateIris") == "true")
        bootIndy(online = false)
    }

    @Test fun resolvesDnsFromAnOptedInIndy() {
        assumeTrue(InstrumentationRegistry.getArguments().getString("privateIrisDns") == "true")
        bootIndy(online = true)
    }

    private fun bootIndy(online: Boolean) {
        val context = ApplicationProvider.getApplicationContext<Context>()
        val fixture = File(context.filesDir, "fixture")
        val prom = File(fixture, "ip24prom.bin")
        val disk = File(fixture, "indy.chd")
        assertTrue("PROM fixture missing", prom.isFile)
        assertTrue("disk fixture missing", disk.isFile)
        fun hash(file: File): String {
            val digest = MessageDigest.getInstance("SHA-256")
            file.inputStream().use { input ->
                val buffer = ByteArray(1024 * 1024)
                while (true) {
                    val count = input.read(buffer)
                    if (count < 0) break
                    digest.update(buffer, 0, count)
                }
            }
            return digest.digest().joinToString("") { "%02x".format(it) }
        }
        val original = hash(disk)
        assertEquals("ad5c07c61c6e4f64eb3c864e3af501a3ffe13f5dead40102fd4322ca31dd02b5", original)
        val root = File(context.filesDir, "indy-${System.nanoTime()}")
        val core = openAndroidCore(root.absolutePath, context.applicationInfo.nativeLibraryDir,
            File(context.filesDir, "qemu").absolutePath, "", context.cacheDir.absolutePath, null)
        // The machine's own copy of the disk, which Iris protects with an overlay of the guest's writes.
        var base: File? = null
        try {
            core.setAndroidMemoryInfo(androidHostMemory(context))
            val offering = core.catalogue().first { it.engine == "iris" && it.product == "indy" }
            val create = core.createMachine(localMachineRequest("Private Indy", offering.id, "iris",
                prom.absolutePath, disk.absolutePath))
            val created = create.wait(300_000uL)
            assertEquals("create: $created", OrigamiOperationState.Succeeded, created)
            val key = requireNotNull(create.resultMachine())
            base = File(key, "drives/${disk.name}")
            assertEquals("copied CHD differs", original, hash(base))
            val machine = core.openMachine(key)
            try {
                assertEquals(OrigamiNetworkMode.NONE, machine.settings().network.mode)
                val dns = if (online) {
                    machine.setNetwork(OrigamiNetworkMode.USER, "", null, null)
                    assertEquals(OrigamiNetworkMode.USER, machine.settings().network.mode)
                    val socket = File(context.cacheDir, "s/dns")
                    assertTrue("DNS socket must be free before launch", !socket.exists())
                    val denied = machine.start().use { it.wait(120_000uL) }
                    assertTrue("online launch without a DNS endpoint returned $denied",
                        denied is OrigamiOperationState.Failed &&
                            denied.message.contains("Android DNS service is unavailable"))
                    SessionDns.open(context)
                } else null
                try {
                    val started = machine.start().use { it.wait(120_000uL) }
                    assertEquals("start: $started; view=${machine.view()}", OrigamiOperationState.Succeeded, started)
                    try {
                        val record = JSONObject(File(key, "state/run.json").readText())
                        assertEquals(0, record.getInt("control_port"))
                        assertEquals(0, record.getInt("console_port"))
                        assertTrue(record.optString("control_socket").isNotBlank())
                        val console = IndyConsole(machine)
                        console.await("serial login", 180) { it.contains("login:", ignoreCase = true) }
                        Log.i("OrigamiIndy", "machine=$key record=$record console=${console.output}")
                        if (online) {
                            console.resolveExample()
                            InstrumentationRegistry.getArguments().getString("guestTcpPort")?.let {
                                console.checkTcp(it.toInt())
                            }
                        }
                    } finally {
                        val stopped = machine.stop(OrigamiStopKind.FORCE).use { it.wait(30_000uL) }
                        assertEquals("stop: $stopped", OrigamiOperationState.Succeeded, stopped)
                    }
                } finally {
                    dns?.close()
                }
            } finally {
                machine.close()
            }
        } finally {
            core.shutdown()
            core.close()
            base?.let { assertEquals("base CHD changed", original, hash(it)) }
            Log.i("OrigamiIndy", "base=$original")
        }
    }

    private class IndyConsole(private val machine: OrigamiMachine) {
        val output = StringBuilder()
        private var offset = 0uL

        fun await(description: String, seconds: Long, match: (CharSequence) -> Boolean) {
            val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(seconds)
            while (System.nanoTime() < deadline) {
                val chunk = machine.consoleRead(offset, 65536u)
                offset = chunk.next
                output.append(chunk.bytes.toString(Charsets.UTF_8))
                if (match(output)) return
                Thread.sleep(100)
            }
            throw AssertionError("$description not seen: $output")
        }

        private fun send(command: String) {
            machine.consoleSend((command + "\r").toByteArray(Charsets.US_ASCII))
        }

        fun resolveExample() {
            output.clear()
            send("root")
            await("terminal prompt", 15) { it.contains("TERM =") }
            send("")
            await("root prompt", 15) { Regex("""indy-53 [0-9]+# """).containsMatchIn(it) }
            send("""/bin/sh -c '/usr/etc/ifconfig ec0 192.168.0.2 netmask 0xffffff00 up && echo LINK_"READY"'""")
            await("network interface setup", 10) { it.contains("LINK_READY") }
            send("""/bin/sh -c '(echo nameserver 192.168.0.1; echo hostresorder bind) >/etc/resolv.conf && echo RESOLVER_"READY"'""")
            await("resolver setup", 10) { it.contains("RESOLVER_READY") }
            // Split the markers so terminal echo cannot satisfy the checks.
            send(
                """/bin/sh -c 'echo ORIGAMI_DNS_"BEGIN"; """ +
                    """PATH=/etc:/sbin:/usr/sbin:/usr/etc:/usr/bsd:/usr/bin:/bin ping -c 1 example.com; echo ORIGAMI_DNS_"END"'""",
            )
            await("DNS command completion", 40) { it.contains("ORIGAMI_DNS_END") }
            val reply = output.toString().substringAfter("ORIGAMI_DNS_BEGIN", "")
                .substringBefore("ORIGAMI_DNS_END")
            assertTrue("guest DNS lookup had no IPv4 answer: $reply",
                Regex("""(?im)^PING\s+example\.com\.?\s+\(\d+\.\d+\.\d+\.\d+\)""")
                    .containsMatchIn(reply))
            Log.i("OrigamiIndy", "guest DNS response: $reply")
        }

        fun checkTcp(port: Int) {
            require(port in 1024..65535)
            output.clear()
            send("""/bin/sh -c '/usr/etc/route add net default 192.168.0.1 1; echo ROUTE_"READY"'""")
            await("route command", 10) { it.contains("ROUTE_READY") }
            send("telnet 10.0.2.2 $port")
            await("controlled TCP server response", 15) { it.contains("ORIGAMI_TCP_CONNECTED") }
            Log.i("OrigamiIndy", "guest TCP response: $output")
        }
    }
}
