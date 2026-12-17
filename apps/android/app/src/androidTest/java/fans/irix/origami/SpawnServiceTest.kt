package fans.irix.origami

import android.net.LocalSocket
import android.net.LocalSocketAddress
import android.system.Os
import android.system.OsConstants
import android.system.StructPollfd
import androidx.test.platform.app.InstrumentationRegistry
import java.io.ByteArrayOutputStream
import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.File
import java.io.FileDescriptor
import java.io.FileInputStream
import java.nio.ByteBuffer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** The service as a client of the wire format sees it: crates/origami-machine/src/spawn_backend/android_spawn.rs. */
class SpawnServiceTest {
    private val root = File(InstrumentationRegistry.getInstrumentation().targetContext.cacheDir, "s")

    private class Started(val socket: LocalSocket, val pid: Int)

    private fun body(
        tied: Boolean, vararg words: String, kinds: ByteArray, env: Map<String, String> = mapOf("PATH" to "/system/bin"),
    ): ByteArray {
        val out = ByteArrayOutputStream()
        DataOutputStream(out).apply {
            fun string(text: String) { val bytes = text.toByteArray(); writeInt(bytes.size); write(bytes) }
            writeByte(if (tied) 1 else 0)
            string(words[0])
            writeInt(words.size - 1)
            words.drop(1).forEach(::string)
            writeInt(env.size)
            env.forEach { (key, value) -> string(key); string(value) }
            writeByte(0)
            write(kinds)
        }
        return out.toByteArray()
    }

    private fun connect(): LocalSocket {
        SpawnService.ensure(root)
        return LocalSocket().apply {
            connect(LocalSocketAddress(File(root, "spawn").path, LocalSocketAddress.Namespace.FILESYSTEM))
        }
    }

    /** Ask for [words] with stdout on [out] (a descriptor), and return once the reply is in. */
    private fun start(tied: Boolean, vararg words: String, out: FileDescriptor? = null): Started {
        val socket = connect()
        val body = body(tied, *words, kinds = byteArrayOf(0, if (out != null) 1 else 0, 0))
        val head = ByteBuffer.allocate(8).put("OSP1".toByteArray()).putInt(body.size).array()
        if (out != null) socket.setFileDescriptorsForSend(arrayOf(out))
        socket.outputStream.write(head)
        // The system sends descriptors again with every later write.
        socket.setFileDescriptorsForSend(null)
        socket.outputStream.write(body)
        val reply = DataInputStream(socket.inputStream)
        assertEquals("started", 0, reply.readUnsignedByte())
        return Started(socket, reply.readInt())
    }

    private fun exitOf(started: Started): Int = DataInputStream(started.socket.inputStream).readInt()

    private fun alive(pid: Int) = runCatching { File("/proc/$pid/stat").readText() }.getOrNull()
        ?.let { !it.substringAfter(") ").startsWith("Z") } ?: false

    @Test(timeout = 30_000) fun anExitCodeReachesTheClientAndStdoutReachesAPipe() {
        val (read, write) = Os.pipe()
        val started = start(true, "/system/bin/sh", "-c", "echo hello; exit 3", out = write)
        Os.close(write)
        assertEquals(3, exitOf(started))
        assertEquals("hello\n", FileInputStream(read).use { it.readBytes().decodeToString() })
    }

    @Test(timeout = 30_000) fun aSignalIsReportedAs128PlusItsNumber() {
        val started = start(true, "/system/bin/sh", "-c", "kill -9 \$\$")
        assertEquals(128 + OsConstants.SIGKILL, exitOf(started))
    }

    @Test(timeout = 30_000) fun aKillRequestEndsTheChild() {
        val started = start(true, "/system/bin/sleep", "60")
        assertTrue(alive(started.pid))
        assertTrue("the pid is the child's", File("/proc/${started.pid}/cmdline").readText().contains("sleep"))
        // Below API 33 the pid is read from the process's text: it must be a child of this process.
        val parent = File("/proc/${started.pid}/stat").readText().substringAfterLast(") ").split(" ")[1].toInt()
        assertEquals("the service started it", android.os.Process.myPid(), parent)
        started.socket.outputStream.write('K'.code)
        assertEquals(128 + OsConstants.SIGKILL, exitOf(started))
        assertFalse(alive(started.pid))
    }

    @Test(timeout = 30_000) fun aTiedChildDiesWhenItsConnectionCloses() {
        val started = start(true, "/system/bin/sleep", "60")
        started.socket.close()
        waitUntil { !alive(started.pid) }
    }

    @Test(timeout = 30_000) fun anUntiedChildOutlivesItsConnection() {
        val started = start(false, "/system/bin/sleep", "60")
        started.socket.close()
        Thread.sleep(500)
        assertTrue(alive(started.pid))
        Os.kill(started.pid, OsConstants.SIGKILL)
    }

    @Test(timeout = 30_000) fun aProgramThatCannotRunFailsWithItsErrno() {
        val socket = connect()
        val body = body(true, "/nonexistent/program", kinds = byteArrayOf(0, 0, 0))
        socket.outputStream.write(ByteBuffer.allocate(8).put("OSP1".toByteArray()).putInt(body.size).array())
        socket.outputStream.write(body)
        val reply = DataInputStream(socket.inputStream)
        assertEquals(1, reply.readUnsignedByte())
        assertEquals(OsConstants.ENOENT, reply.readInt())
    }

    private fun send(socket: LocalSocket, body: ByteArray) {
        socket.outputStream.write(ByteBuffer.allocate(8).put("OSP1".toByteArray()).putInt(body.size).array())
        // Descriptors go with the first write only.
        socket.setFileDescriptorsForSend(null)
        socket.outputStream.write(body)
    }

    @Test(timeout = 30_000) fun aChildNobodyWasToldAboutIsNotLeftRunning() {
        for (tied in listOf(true, false)) {
            val (read, write) = Os.pipe()
            val socket = connect()
            // The service finds nobody to tell the pid to, so no client could ever stop this child.
            socket.shutdownInput()
            socket.setFileDescriptorsForSend(arrayOf(write))
            send(socket, body(tied, "/system/bin/sh", "-c", "exec sleep 60", kinds = byteArrayOf(0, 1, 0)))
            Os.close(write)
            // The pipe ends when the last process holding its write end does, so a child left running holds it open.
            val entry = StructPollfd().apply { fd = read; events = OsConstants.POLLIN.toShort() }
            assertEquals("tied=$tied: the child is still running", 1, Os.poll(arrayOf(entry), 10_000))
            Os.close(read)
            socket.close()
        }
    }

    @Test(timeout = 30_000) fun aStartThatFailsInAnyWayIsAnsweredWithAnError() {
        val socket = connect()
        // The name of a variable cannot hold an `=`, which ProcessBuilder refuses with an unchecked exception.
        send(socket, body(true, "/system/bin/true", kinds = byteArrayOf(0, 0, 0), env = mapOf("A=B" to "c")))
        val reply = DataInputStream(socket.inputStream)
        assertEquals("an error reply", 1, reply.readUnsignedByte())
    }

    @Test(timeout = 60_000) fun manyChildrenAtOnceEachGetTheirOwnExitCode() {
        val results = java.util.concurrent.ConcurrentHashMap<Int, Int>()
        val threads = (1..40).map { code ->
            Thread { results[code] = exitOf(start(true, "/system/bin/sh", "-c", "exit $code")) }.apply { start() }
        }
        threads.forEach { it.join() }
        assertEquals((1..40).associateWith { it }, results.toMap())
    }

    private fun waitUntil(condition: () -> Boolean) {
        val end = System.nanoTime() + 10_000_000_000L
        while (!condition()) {
            assertTrue("did not happen within 10 s", System.nanoTime() < end)
            Thread.sleep(20)
        }
    }
}
