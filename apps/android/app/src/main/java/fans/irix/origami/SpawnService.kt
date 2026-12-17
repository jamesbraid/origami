package fans.irix.origami

import android.net.LocalServerSocket
import android.net.LocalSocket
import android.net.LocalSocketAddress
import android.os.Build
import android.os.ParcelFileDescriptor
import android.system.ErrnoException
import android.system.Os
import android.system.OsConstants
import android.util.Log
import java.io.ByteArrayInputStream
import java.io.DataInputStream
import java.io.File
import java.io.FileDescriptor
import java.io.IOException
import java.nio.ByteBuffer
import java.util.concurrent.Executors

/**
 * Starts every child of this app, since a fork from translated arm64 code can hang (wire format: dev/development.md).
 * The children share the app's cgroup, which the system kills when the app dies.
 */
internal class SpawnService private constructor(path: File) {
    private val owner = LocalSocket()
    private val server: LocalServerSocket
    private val handlers = Executors.newCachedThreadPool { task ->
        Thread(task, "spawn-client").apply { isDaemon = true }
    }

    init {
        try {
            owner.bind(LocalSocketAddress(path.path, LocalSocketAddress.Namespace.FILESYSTEM))
            Os.chmod(path.path, OsConstants.S_IRUSR or OsConstants.S_IWUSR)
            server = LocalServerSocket(owner.fileDescriptor)
        } catch (failure: Exception) {
            owner.close()
            path.delete()
            throw failure
        }
        Thread({
            acceptUntilClosed(
                accept = server::accept,
                closed = owner::isClosed,
                handle = { client ->
                    handlers.execute {
                        try { serve(client) } catch (failure: Exception) {
                            Log.w(TAG, "a spawn request failed", failure)
                        } finally {
                            try { client.close() } catch (_: IOException) {}
                        }
                    }
                },
                pause = { failures ->
                    // One line for the first failure and each doubling, not one every 200 ms for good.
                    if (failures and (failures - 1) == 0) Log.w(TAG, "accept failed $failures times; trying again")
                    Thread.sleep(retryDelayMillis(failures))
                },
            )
        }, "spawn-accept").apply { isDaemon = true; start() }
    }

    /** One client's connection, which the handler closes when it is done with it. */
    private class Lease(private val client: LocalSocket) {
        private var closed = false

        /** The child ended: tell the client how, and wake the handler by ending the reads. */
        @Synchronized fun ended(code: Int) {
            if (closed) return
            try { client.outputStream.write(ByteBuffer.allocate(4).putInt(code).array()) } catch (_: IOException) {}
            try { client.shutdownInput() } catch (_: IOException) {}
            try { client.shutdownOutput() } catch (_: IOException) {}
        }

        @Synchronized fun close() {
            closed = true
            try { client.close() } catch (_: IOException) {}
        }
    }

    private fun serve(client: LocalSocket) {
        val peer = client.peerCredentials
        if (peer.uid != Os.getuid()) {
            Log.w(TAG, "refused a spawn request from uid ${peer.uid} (pid ${peer.pid})")
            return
        }
        val input = DataInputStream(client.inputStream)
        val head = ByteArray(8).also(input::readFully)
        // The descriptors arrive with the first bytes.
        val received = client.ancillaryFileDescriptors.orEmpty().toList()
        val length = ByteBuffer.wrap(head, 4, 4).int
        if (String(head, 0, 4, Charsets.US_ASCII) != "OSP1" || length !in 1..MAX_REQUEST) {
            received.forEach(::closeQuietly)
            throw IOException("not a spawn request")
        }
        val request = try {
            readSpawnRequest(DataInputStream(ByteArrayInputStream(ByteArray(length).also(input::readFully))))
        } catch (failure: Exception) {
            received.forEach(::closeQuietly)
            throw failure
        } finally {
            dropStrays(client)
        }
        val process = try {
            start(request, received)
        } catch (failure: Exception) {
            reply(client, failure)
            return
        } finally {
            received.forEach(::closeQuietly)
        }
        val pid = try {
            pidOf(process)
        } catch (failure: Exception) {
            // Nobody can stop a child whose pid is unknown but this, and the client gets the reason.
            process.destroyForcibly()
            reply(client, failure)
            return
        }
        val lease = Lease(client)
        var announced = false
        try {
            client.outputStream.write(ByteBuffer.allocate(5).put(0.toByte()).putInt(pid).array())
            announced = true
            Thread({
                lease.ended(try { process.waitFor() } catch (_: InterruptedException) { 255 })
            }, "spawn-wait-$pid").apply { isDaemon = true; start() }
            // The connection is the child's lease: K kills it, and a tied child dies with its client.
            while (true) {
                val byte = client.inputStream.read()
                dropStrays(client)
                if (byte < 0) break
                if (byte == 'K'.code) kill(process, pid)
            }
        } catch (_: IOException) {
        } finally {
            // A child its client was never told about cannot be stopped by anyone else.
            if (!announced || request.tied) kill(process, pid)
            lease.close()
        }
    }

    /** Descriptors that arrive after the request's are not ours to keep. */
    private fun dropStrays(client: LocalSocket) {
        client.ancillaryFileDescriptors?.forEach(::closeQuietly)
    }

    /** SIGKILL, as `Child::kill` sends; `destroyForcibly` sends SIGTERM here. */
    private fun kill(process: Process, pid: Int) {
        if (!process.isAlive) return
        if (pid == 0) { process.destroyForcibly(); return }
        try { Os.kill(pid, OsConstants.SIGKILL) } catch (_: ErrnoException) {}
    }

    private fun start(request: SpawnRequest, received: List<FileDescriptor>): Process {
        val duplicates = ArrayList<ParcelFileDescriptor>()
        try {
            var next = 0
            fun redirect(slot: Int): File = if (request.kinds[slot] == 0) File("/dev/null") else {
                val descriptor = received.getOrNull(next++) ?: throw IOException("the request names a descriptor it did not send")
                // A path to the client's own descriptor, which the child then opens as its stream.
                File("/proc/self/fd/${ParcelFileDescriptor.dup(descriptor).also(duplicates::add).fd}")
            }
            val builder = ProcessBuilder(listOf(request.program) + request.args)
            builder.environment().apply { clear(); putAll(guestLoaderEnvironment(request.env)) }
            request.cwd?.let { builder.directory(File(it)) }
            builder.redirectInput(ProcessBuilder.Redirect.from(redirect(0)))
            builder.redirectOutput(ProcessBuilder.Redirect.appendTo(redirect(1)))
            builder.redirectError(ProcessBuilder.Redirect.appendTo(redirect(2)))
            return builder.start()
        } finally {
            duplicates.forEach { try { it.close() } catch (_: IOException) {} }
        }
    }

    private fun reply(client: LocalSocket, failure: Exception) {
        val text = (failure.message ?: failure.toString()).toByteArray(Charsets.UTF_8)
        val message = text.copyOf(minOf(text.size, 60_000))
        // libcore's message carries the errno: `Cannot run program "x": error=2, No such file or directory`.
        val errno = Regex("error=(\\d+)").find(failure.message.orEmpty())?.groupValues?.get(1)?.toInt() ?: 0
        client.outputStream.write(
            ByteBuffer.allocate(7 + message.size).put(1.toByte()).putInt(errno).putShort(message.size.toShort()).put(message).array(),
        )
    }

    companion object {
        private const val TAG = "OrigamiSpawn"
        private const val MAX_REQUEST = 4 shl 20
        private var running: SpawnService? = null

        /** Start the service under [root], the core's socket directory, once. The core finds `spawn` there. */
        @Synchronized fun ensure(root: File): SpawnService {
            running?.let { return it }
            try {
                Os.mkdir(root.path, OsConstants.S_IRWXU)
            } catch (failure: ErrnoException) {
                if (failure.errno != OsConstants.EEXIST) throw IOException("Could not prepare ${root.path}", failure)
            }
            val directory = Os.lstat(root.path)
            val shared = OsConstants.S_IRWXG or OsConstants.S_IRWXO
            if (!OsConstants.S_ISDIR(directory.st_mode) || directory.st_uid != Os.geteuid() || (directory.st_mode and shared) != 0) {
                throw IOException("The spawn socket directory must be private and owned by this app")
            }
            val path = File(root, "spawn")
            // Nothing owns a socket left by an earlier process of this app.
            path.delete()
            return SpawnService(path).also { running = it }
        }

        /** The child's process id: `Process.pid()` from API 33, else what libcore's process prints. */
        internal fun pidOf(process: Process): Int = try {
            (Process::class.java.getMethod("pid").invoke(process) as Long).toInt()
        } catch (_: NoSuchMethodException) {
            pidFromText(process.toString())
        }

        /** `Process[pid=123, hasExited=false]`, which libcore has printed since the class was written. */
        internal fun pidFromText(text: String): Int =
            Regex("pid=(\\d+)").find(text)?.groupValues?.get(1)?.toInt() ?: throw IOException("no process id in $text")

        /** Natively started arm64 programs get their loader settings from these names, not LD_LIBRARY_PATH. */
        internal fun guestLoaderEnvironment(env: Map<String, String>, translated: Boolean = Build.SUPPORTED_ABIS.firstOrNull() != "arm64-v8a"): Map<String, String> {
            if (!translated) return env
            val moved = LinkedHashMap(env)
            for (name in listOf("LD_LIBRARY_PATH", "LD_PRELOAD", "LD_CONFIG_FILE", "LD_DEBUG")) {
                moved.remove(name)?.let { moved["NDK_TRANSLATION_GUEST_$name"] = it }
            }
            return moved
        }

        private fun closeQuietly(descriptor: FileDescriptor) {
            try { Os.close(descriptor) } catch (_: ErrnoException) {}
        }
    }
}
