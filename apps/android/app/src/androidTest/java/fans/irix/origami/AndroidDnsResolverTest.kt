package fans.irix.origami

import android.content.Context
import android.content.ContextWrapper
import android.net.LocalSocket
import android.net.LocalSocketAddress
import android.os.CancellationSignal
import android.system.Os
import android.system.OsConstants
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import java.io.Closeable
import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.File
import java.io.IOException
import java.nio.file.Files
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger
import org.junit.Assert.*
import org.junit.Assume.assumeTrue
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class AndroidDnsResolverTest {
    private class Fake : DnsNetwork<String> {
        @Volatile var network: String? = "test"
        @Volatile var changed: (() -> Unit)? = null
        @Volatile var signal: CancellationSignal? = null
        @Volatile var answer: ByteArray? = null
        val started = CountDownLatch(1)
        val calls = AtomicInteger()
        val completions = CopyOnWriteArrayList<(ByteArray?) -> Unit>()
        @Volatile var ignoreCancellation = false
        override fun current(): String? = network
        override fun watch(change: () -> Unit): Closeable { changed = change; return Closeable { changed = null } }
        override fun query(network: String, packet: ByteArray, signal: CancellationSignal, done: (ByteArray?) -> Unit) {
            calls.incrementAndGet()
            this.signal = signal
            started.countDown()
            completions.add(done)
            if (!ignoreCancellation) signal.setOnCancelListener { done(null) }
            answer?.let(done)
        }
    }

    private fun permits(name: String): Int {
        val field = Class.forName("fans.irix.origami.AndroidDnsResolverKt").getDeclaredField(name)
        field.isAccessible = true
        return (field.get(null) as java.util.concurrent.Semaphore).availablePermits()
    }

    private fun endpoint(fake: Fake): Pair<PrivateDnsEndpoint<String>, File> {
        val root = InstrumentationRegistry.getInstrumentation().targetContext.cacheDir
        val path = File(root, "dns-${System.nanoTime()}.sock")
        return PrivateDnsEndpoint(root, path, fake) to path
    }

    private fun connect(path: File, timeout: Int = 1000): LocalSocket {
        return LocalSocket().apply {
            connect(LocalSocketAddress(path.path, LocalSocketAddress.Namespace.FILESYSTEM))
            soTimeout = timeout
        }
    }

    private fun request(socket: LocalSocket, timeout: Int = 1000) {
        val packet = ByteArray(12).also { it[0] = 0x12; it[1] = 0x34 }
        DataOutputStream(socket.outputStream).apply {
            writeInt(timeout); writeInt(packet.size); write(packet); flush()
        }
    }

    @Test fun closeRejectsClientAcceptedBeforeShutdown() {
        val root = InstrumentationRegistry.getInstrumentation().targetContext.cacheDir
        val path = File(root, "dns-${System.nanoTime()}.sock")
        val accepted = CountDownLatch(1)
        val resume = CountDownLatch(1)
        val endpoint = PrivateDnsEndpoint(root, path, Fake()) {
            accepted.countDown()
            assertTrue(resume.await(3, TimeUnit.SECONDS))
        }
        val socket = connect(path, 1500)
        var closeFailure: Throwable? = null
        val closer = Thread { try { endpoint.close() } catch (e: Throwable) { closeFailure = e } }
        try {
            assertTrue(accepted.await(2, TimeUnit.SECONDS))
            closer.start()
            val until = System.nanoTime() + TimeUnit.SECONDS.toNanos(2)
            while (closer.state != Thread.State.TIMED_WAITING && System.nanoTime() < until) Thread.sleep(5)
            assertEquals(Thread.State.TIMED_WAITING, closer.state)
            resume.countDown()
            closer.join(2000)
            assertFalse(closer.isAlive)
            closeFailure?.let { throw AssertionError("endpoint close failed", it) }
            assertEquals(-1, socket.inputStream.read())
            val field = Class.forName("fans.irix.origami.AndroidDnsResolverKt").getDeclaredField("clients")
            field.isAccessible = true
            val permits = field.get(null) as java.util.concurrent.Semaphore
            assertEquals(32, permits.availablePermits())
            assertFalse(path.exists())
        } finally {
            resume.countDown()
            socket.close()
            closer.join(2000)
            endpoint.close()
        }
    }

    @Test fun invalidationBeforePublicationDropsAnOldAnswer() {
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val path = File(context.cacheDir, "dns-race-${System.nanoTime()}.sock")
        val fake = Fake().apply { answer = ByteArray(12).also { it[2] = 0x80.toByte() } }
        val writing = CountDownLatch(1)
        val resumeWrite = CountDownLatch(1)
        val invalidated = CountDownLatch(1)
        val resumeClose = CountDownLatch(1)
        val endpoint = PrivateDnsEndpoint(context.cacheDir, path, fake,
            beforeAnswerWrite = {
                writing.countDown()
                check(resumeWrite.await(3, TimeUnit.SECONDS))
            },
            afterRouteInvalidated = {
                invalidated.countDown()
                check(resumeClose.await(3, TimeUnit.SECONDS))
            },
        )
        val route = Thread { fake.changed!!.invoke() }
        try {
            connect(path, 2000).use { socket ->
                request(socket, 2500)
                assertTrue(writing.await(1, TimeUnit.SECONDS))
                route.start()
                assertTrue(invalidated.await(1, TimeUnit.SECONDS))
                resumeWrite.countDown()
                assertEquals(-1, socket.inputStream.read())
            }
        } finally {
            resumeWrite.countDown()
            resumeClose.countDown()
            route.join(3000)
            endpoint.close()
        }
    }

    private fun withIsolatedCache(block: (Context) -> Unit) {
        val app = InstrumentationRegistry.getInstrumentation().targetContext
        val cache = Files.createTempDirectory(app.cacheDir.toPath(), "dns-").toFile()
        val context = object : ContextWrapper(app) {
            override fun getCacheDir(): File = cache
        }
        try {
            block(context)
        } finally {
            cache.deleteRecursively()
        }
    }

    @Test fun sessionResolverCreatesMissingPrivateSocketDirectory() = withIsolatedCache { context ->
        val root = File(context.cacheDir, "s")
        val socket = File(root, "dns")
        assertFalse(root.exists())
        SessionDns.open(context).use {
            val stat = Os.lstat(root.path)
            assertTrue(OsConstants.S_ISDIR(stat.st_mode))
            assertEquals(Os.geteuid(), stat.st_uid)
            assertEquals(OsConstants.S_IRWXU, stat.st_mode and (OsConstants.S_IRWXU or OsConstants.S_IRWXG or OsConstants.S_IRWXO))
            connect(socket).close()
        }
        assertFalse(socket.exists())
        assertTrue(root.isDirectory)
    }

    @Test fun sessionResolverRejectsRedirectedSocketDirectory() = withIsolatedCache { context ->
        val actual = File(context.cacheDir, "actual")
        Os.mkdir(actual.path, OsConstants.S_IRWXU)
        val redirected = File(context.cacheDir, "s")
        Os.symlink(actual.path, redirected.path)
        try {
            assertThrows(IOException::class.java) { SessionDns.open(context).close() }
            assertFalse(File(actual, "dns").exists())
        } finally {
            Files.delete(redirected.toPath())
        }
    }

    @Test fun sessionResolverReplacesAStaleSocketAndPreservesTheLiveOwner() = withIsolatedCache { context ->
        val root = File(context.cacheDir, "s")
        Os.mkdir(root.path, OsConstants.S_IRWXU)
        val socket = File(root, "dns")
        LocalSocket().use {
            it.bind(LocalSocketAddress(socket.path, LocalSocketAddress.Namespace.FILESYSTEM))
        }

        SessionDns.open(context).use {
            assertTrue(socket.exists())
            assertThrows(IllegalStateException::class.java) { SessionDns.open(context) }
            assertTrue(socket.exists())
        }
        assertFalse(socket.exists())
    }

    @Test fun realAndroidResolverAnswersThroughPrivateSocket() {
        assumeTrue("requires explicit network diagnostic", InstrumentationRegistry.getArguments().getString("realDns") == "true")
        val context = InstrumentationRegistry.getInstrumentation().targetContext
        val path = File(context.cacheDir, "real-dns-${System.nanoTime()}.sock")
        val packet = byteArrayOf(0x12, 0x34, 0x01, 0, 0, 1, 0, 0, 0, 0, 0, 0,
            7, 101, 120, 97, 109, 112, 108, 101, 3, 99, 111, 109, 0, 0, 1, 0, 1)
        AndroidDnsResolver(context, path).use {
            // Allow the initial default-network callback to settle.
            Thread.sleep(500)
            connect(path, 6500).use { socket ->
                DataOutputStream(socket.outputStream).apply {
                    writeInt(5000); writeInt(packet.size); write(packet); flush()
                }
                val input = DataInputStream(socket.inputStream)
                val status = input.readUnsignedByte()
                val length = input.readInt()
                assertEquals("Android resolver status $status", 0, status)
                assertTrue("DNS response length $length", length in 12..4096)
                val answer = ByteArray(length)
                input.readFully(answer)
                assertEquals(0x12, answer[0].toInt() and 0xff)
                assertEquals(0x34, answer[1].toInt() and 0xff)
                assertTrue((answer[2].toInt() and 0x80) != 0)
                assertEquals("DNS response code", 0, answer[3].toInt() and 0x0f)
                assertTrue("DNS answer count", ((answer[6].toInt() and 0xff) shl 8 or (answer[7].toInt() and 0xff)) > 0)
                println("Android DNS example.com: status=$status bytes=$length answers=${(answer[6].toInt() and 0xff) shl 8 or (answer[7].toInt() and 0xff)}")
            }
        }
        assertFalse(path.exists())
    }

    @Test fun offlineFailsWithoutQuery() {
        val fake = Fake().apply { network = null }
        val (service, path) = endpoint(fake)
        service.use {
            connect(path).use { socket ->
                request(socket)
                val input = DataInputStream(socket.inputStream)
                assertEquals(1, input.readUnsignedByte())
                assertEquals(0, input.readInt())
            }
        }
        assertEquals(0, fake.calls.get())
        assertFalse(path.exists())
    }

    @Test fun restoresTransactionIdOnRawAnswer() {
        val fake = Fake().apply { answer = ByteArray(12).also { it[2] = 0x80.toByte() } }
        val (service, path) = endpoint(fake)
        service.use {
            connect(path).use { socket ->
                request(socket)
                val input = DataInputStream(socket.inputStream)
                assertEquals(0, input.readUnsignedByte())
                assertEquals(12, input.readInt())
                val answer = ByteArray(12); input.readFully(answer)
                assertEquals(0x12, answer[0].toInt() and 0xff)
                assertEquals(0x34, answer[1].toInt() and 0xff)
                assertEquals(0x80, answer[2].toInt() and 0xff)
            }
        }
    }

    @Test fun rustClientTalksToEndpoint() {
        assumeTrue("requires native DNS diagnostic", InstrumentationRegistry.getArguments().getString("nativeDns") == "true")
        val fake = Fake().apply { answer = ByteArray(12).also { it[2] = 0x80.toByte() } }
        val (service, path) = endpoint(fake)
        service.use {
            val context = InstrumentationRegistry.getInstrumentation().targetContext
            val binary = File(context.applicationInfo.nativeLibraryDir, "libdnsclient.so")
            val process = ProcessBuilder(binary.path, "android_dns::tests::connects_to_android_service", "--exact", "--ignored", "--nocapture")
                .redirectErrorStream(true)
                .apply { environment()["ORIGAMI_DNS_SERVICE"] = path.path }
                .start()
            assertTrue("DNS client timed out", process.waitFor(5, TimeUnit.SECONDS))
            val output = process.inputStream.bufferedReader().readText()
            assertEquals(output, 0, process.exitValue())
            assertTrue(output, output.contains("Android DNS client and service exchanged a packet"))
        }
    }

    @Test fun timeoutCancelsTheResolver() {
        val fake = Fake()
        val (service, path) = endpoint(fake)
        service.use {
            connect(path).use { socket ->
                request(socket, 80)
                val input = DataInputStream(socket.inputStream)
                assertEquals(2, input.readUnsignedByte())
                assertEquals(0, input.readInt())
                assertTrue(fake.started.await(1, TimeUnit.SECONDS))
                val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(1)
                while (!fake.signal!!.isCanceled && System.nanoTime() < deadline) Thread.sleep(5)
                assertTrue(fake.signal!!.isCanceled)
            }
        }
    }

    @Test fun clientDisconnectCancelsTheResolver() {
        val fake = Fake()
        val (service, path) = endpoint(fake)
        service.use {
            val socket = connect(path)
            request(socket)
            assertTrue(fake.started.await(1, TimeUnit.SECONDS))
            socket.close()
            val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(1)
            while (!fake.signal!!.isCanceled && System.nanoTime() < deadline) Thread.sleep(5)
            assertTrue(fake.signal!!.isCanceled)
        }
    }

    @Test fun malformedHeaderNeverReachesTheResolver() {
        val fake = Fake()
        val (service, path) = endpoint(fake)
        service.use {
            connect(path).use { socket ->
                DataOutputStream(socket.outputStream).apply { writeInt(1000); writeInt(4097); flush() }
                assertEquals(-1, socket.inputStream.read())
            }
        }
        assertEquals(0, fake.calls.get())
    }

    @Test fun limitsConcurrentRequestsAcrossConnections() {
        val fake = Fake()
        val (service, path) = endpoint(fake)
        val sockets = mutableListOf<LocalSocket>()
        service.use {
            try {
                repeat(32) { n ->
                    sockets += connect(path).also {
                        try { request(it, 5000) } catch (e: IOException) {
                            throw AssertionError("request $n refused: clients=${permits("clients")} resolutions=${permits("resolutions")}", e)
                        }
                    }
                }
                val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(3)
                while (fake.calls.get() < 32 && System.nanoTime() < deadline) Thread.sleep(5)
                assertEquals("clients=${permits("clients")} resolutions=${permits("resolutions")}", 32, fake.calls.get())
                connect(path).use { extra ->
                    // The endpoint answers a refused client and hangs up at accept, so the request may meet a closed socket.
                    try { request(extra, 5000) } catch (_: IOException) {}
                    val input = DataInputStream(extra.inputStream)
                    assertEquals(3, input.readUnsignedByte())
                    assertEquals(0, input.readInt())
                }
            } finally {
                sockets.forEach { it.close() }
            }
        }
    }

    // close() has to return the client slots it holds, or the next endpoint in the process is refused as busy.
    @Test fun closeReturnsEveryClientSlotBeforeItReturns() {
        repeat(20) { round ->
            val (service, path) = endpoint(Fake())
            val sockets = mutableListOf<LocalSocket>()
            try {
                repeat(32) { sockets += connect(path) }
                val until = System.nanoTime() + TimeUnit.SECONDS.toNanos(5)
                while (permits("clients") != 0 && System.nanoTime() < until) Thread.sleep(2)
                assertEquals("round $round: not every client was admitted", 0, permits("clients"))
            } finally {
                service.close()
                sockets.forEach { it.close() }
            }
            assertEquals("round $round: client slots still held after close returned", 32, permits("clients"))
        }
    }

    @Test fun ignoredCancellationKeepsResolutionSlotsUntilCompletion() {
        val fake = Fake().apply { ignoreCancellation = true }
        val (service, path) = endpoint(fake)
        service.use {
            try {
                repeat(32) {
                    connect(path).use { socket ->
                        request(socket, 80)
                        assertEquals(2, DataInputStream(socket.inputStream).readUnsignedByte())
                    }
                }
                connect(path).use { socket ->
                    request(socket)
                    assertEquals(3, DataInputStream(socket.inputStream).readUnsignedByte())
                }
                assertEquals(32, fake.calls.get())
            } finally {
                fake.completions.forEach { it(null) }
            }
        }
    }

    @Test fun cancelledQueuedQueryNeverStarts() {
        val entered = CountDownLatch(4)
        val unblock = CountDownLatch(1)
        val calls = AtomicInteger()
        val fake = object : DnsNetwork<String> {
            override fun current() = "test"
            override fun watch(change: () -> Unit) = Closeable {}
            override fun query(network: String, packet: ByteArray, signal: CancellationSignal, done: (ByteArray?) -> Unit) {
                if (calls.incrementAndGet() <= 4) {
                    entered.countDown()
                    unblock.await(3, TimeUnit.SECONDS)
                }
                done(ByteArray(12).also { it[2] = 0x80.toByte() })
            }
        }
        val root = InstrumentationRegistry.getInstrumentation().targetContext.cacheDir
        val path = File(root, "dns-${System.nanoTime()}.sock")
        val sockets = mutableListOf<LocalSocket>()
        PrivateDnsEndpoint(root, path, fake).use {
            try {
                repeat(4) { sockets += connect(path).also { request(it, 5000) } }
                assertTrue(entered.await(2, TimeUnit.SECONDS))
                connect(path).use { queued ->
                    request(queued, 80)
                    assertEquals(2, DataInputStream(queued.inputStream).readUnsignedByte())
                }
                unblock.countDown()
                connect(path).use { probe ->
                    request(probe)
                    assertEquals(0, DataInputStream(probe.inputStream).readUnsignedByte())
                }
                assertEquals(5, calls.get())
            } finally {
                unblock.countDown()
                sockets.forEach { it.close() }
            }
        }
    }

    @Test fun callbackDoesNotReleaseSlotBeforeQueryReturns() {
        val entered = CountDownLatch(4)
        val unblock = CountDownLatch(1)
        val fake = object : DnsNetwork<String> {
            override fun current() = "test"
            override fun watch(change: () -> Unit) = Closeable {}
            override fun query(network: String, packet: ByteArray, signal: CancellationSignal, done: (ByteArray?) -> Unit) {
                done(ByteArray(12).also { it[2] = 0x80.toByte() })
                entered.countDown()
                unblock.await(5, TimeUnit.SECONDS)
            }
        }
        val root = InstrumentationRegistry.getInstrumentation().targetContext.cacheDir
        val path = File(root, "dns-${System.nanoTime()}.sock")
        val sockets = mutableListOf<LocalSocket>()
        PrivateDnsEndpoint(root, path, fake).use {
            try {
                repeat(4) {
                    connect(path).use { socket ->
                        request(socket, 5000)
                        assertEquals(0, DataInputStream(socket.inputStream).readUnsignedByte())
                    }
                }
                assertTrue(entered.await(2, TimeUnit.SECONDS))
                repeat(28) { sockets += connect(path).also { request(it, 5000) } }
                val field = Class.forName("fans.irix.origami.AndroidDnsResolverKt").getDeclaredField("resolutions")
                field.isAccessible = true
                val permits = field.get(null) as java.util.concurrent.Semaphore
                val until = System.nanoTime() + TimeUnit.SECONDS.toNanos(2)
                while (permits.availablePermits() != 0 && System.nanoTime() < until) Thread.sleep(5)
                assertEquals(0, permits.availablePermits())
                connect(path, 3000).use { extra ->
                    request(extra, 500)
                    assertEquals(3, DataInputStream(extra.inputStream).readUnsignedByte())
                }
            } finally {
                sockets.forEach { it.close() }
                unblock.countDown()
            }
        }
    }

    @Test fun networkChangeCancelsTheResolver() {
        val fake = Fake()
        val (service, path) = endpoint(fake)
        service.use {
            connect(path).use { socket ->
                request(socket)
                assertTrue(fake.started.await(1, TimeUnit.SECONDS))
                fake.network = null
                fake.changed!!.invoke()
                try {
                    val input = DataInputStream(socket.inputStream)
                    assertEquals(1, input.readUnsignedByte())
                    assertEquals(0, input.readInt())
                } catch (_: java.io.IOException) {}
                val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(1)
                while (!fake.signal!!.isCanceled && System.nanoTime() < deadline) Thread.sleep(5)
                assertTrue(fake.signal!!.isCanceled)
            }
        }
    }
}
