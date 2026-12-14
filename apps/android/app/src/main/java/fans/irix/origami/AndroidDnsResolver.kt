package fans.irix.origami

import android.content.Context
import android.net.ConnectivityManager
import android.net.DnsResolver
import android.net.LinkProperties
import android.net.LocalServerSocket
import android.net.LocalSocket
import android.net.LocalSocketAddress
import android.net.Network
import android.os.CancellationSignal
import android.system.ErrnoException
import android.system.Os
import android.system.OsConstants
import android.system.StructPollfd
import java.io.Closeable
import java.io.File
import java.io.FileDescriptor
import java.io.IOException
import java.nio.ByteBuffer
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executor
import java.util.concurrent.RejectedExecutionException
import java.util.concurrent.Semaphore
import java.util.concurrent.SynchronousQueue
import java.util.concurrent.ThreadPoolExecutor
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.locks.ReentrantLock
import kotlin.concurrent.withLock
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.AtomicReference

internal interface DnsNetwork<N : Any> {
    fun current(): N?
    fun watch(change: () -> Unit): Closeable
    fun query(network: N, packet: ByteArray, signal: CancellationSignal, done: (ByteArray?) -> Unit)
    // True means the local resolver session is closed once query() returns.
    fun cancel(signal: CancellationSignal): Boolean { signal.cancel(); return false }
}

private const val MAX_PACKET = 4096
private const val MAX_CLIENTS = 32
private const val MAX_MILLIS = 5000L
private const val POLL_MILLIS = 25L
// MSG_NOSIGNAL is not exposed by Android's OsConstants.
private const val MSG_NOSIGNAL = 0x4000
private val clients = Semaphore(MAX_CLIENTS)
private val resolutions = Semaphore(MAX_CLIENTS)
// The client semaphore is the cap. A pool maximum would count threads that have returned their slot but
// not yet gone idle, and reject a connection that has a slot.
private val handlers = ThreadPoolExecutor(0, Int.MAX_VALUE, 30, TimeUnit.SECONDS, SynchronousQueue()) { task ->
    Thread(task, "dns-client").apply { isDaemon = true }
}
private val invocations = ThreadPoolExecutor(4, 4, 30, TimeUnit.SECONDS, ArrayBlockingQueue(32)) { task ->
    Thread(task, "dns-resolver").apply { isDaemon = true }
}.apply { allowCoreThreadTimeOut(true) }
private val cancellations = ThreadPoolExecutor(2, 2, 30, TimeUnit.SECONDS, ArrayBlockingQueue(32)) { task ->
    Thread(task, "dns-cancel").apply { isDaemon = true }
}.apply { allowCoreThreadTimeOut(true) }
private val pending = Any()
private val failed = Any()

private class Resolution(private val cancelQuery: (CancellationSignal) -> Boolean) {
    val signal = CancellationSignal()
    val cancelled = AtomicBoolean(false)
    private val released = AtomicBoolean(false)
    private val returned = AtomicBoolean(false)
    private val completed = AtomicBoolean(false)

    fun queryReturned() {
        returned.set(true)
        releaseIfCompleted()
    }

    fun complete() {
        completed.set(true)
        releaseIfCompleted()
    }

    private fun releaseIfCompleted() {
        if (returned.get() && completed.get()) release()
    }

    fun release() {
        if (released.compareAndSet(false, true)) resolutions.release()
    }

    fun cancel() {
        if (!cancelled.compareAndSet(false, true)) return
        try {
            cancellations.execute {
                if (cancelQuery(signal)) {
                    complete()
                }
            }
        } catch (_: RejectedExecutionException) {
            // Keep the slot until the resolver callback completes.
        }
    }
}

private fun deadline(millis: Long) = System.nanoTime() + TimeUnit.MILLISECONDS.toNanos(millis)
private fun leftMillis(until: Long): Int {
    val nanos = until - System.nanoTime()
    if (nanos <= 0) throw java.net.SocketTimeoutException("DNS request timed out")
    return ((nanos + 999_999) / 1_000_000).coerceAtMost(Int.MAX_VALUE.toLong()).toInt()
}

private fun poll(fd: FileDescriptor, events: Int, until: Long, maximum: Int = Int.MAX_VALUE): Int {
    val entry = StructPollfd().apply { this.fd = fd; this.events = events.toShort() }
    while (true) {
        try {
            val count = Os.poll(arrayOf(entry), minOf(leftMillis(until), maximum))
            if (count == 0) return 0
            val ready = entry.revents.toInt()
            if ((ready and OsConstants.POLLNVAL) != 0) throw IOException("invalid DNS socket")
            return ready
        } catch (e: ErrnoException) {
            if (e.errno != OsConstants.EINTR) throw IOException("DNS socket poll failed", e)
        }
    }
}

private fun readExact(fd: FileDescriptor, bytes: ByteArray, until: Long) {
    var offset = 0
    while (offset < bytes.size) {
        if (poll(fd, OsConstants.POLLIN, until) == 0) continue
        try {
            val count = Os.read(fd, bytes, offset, bytes.size - offset)
            if (count <= 0) throw IOException("DNS client closed")
            offset += count
        } catch (e: ErrnoException) {
            if (e.errno != OsConstants.EAGAIN && e.errno != OsConstants.EINTR) throw IOException("DNS socket read failed", e)
        }
    }
}

private fun peerClosed(fd: FileDescriptor, until: Long): Boolean {
    val ready = poll(fd, OsConstants.POLLIN, until, POLL_MILLIS.toInt())
    if (ready == 0) return false
    if ((ready and (OsConstants.POLLHUP or OsConstants.POLLERR)) != 0) return true
    if ((ready and OsConstants.POLLIN) == 0) return false
    return try {
        // Any further client bytes violate the one-request protocol.
        Os.recvfrom(fd, ByteArray(1), 0, 1, OsConstants.MSG_PEEK, null) >= 0
    } catch (e: ErrnoException) {
        e.errno != OsConstants.EAGAIN && e.errno != OsConstants.EINTR
    }
}

internal class PrivateDnsEndpoint<N : Any>(root: File, private val path: File, private val network: DnsNetwork<N>,
    private val beforeAnswerWrite: () -> Unit = {},
    private val afterRouteInvalidated: () -> Unit = {},
    private val afterAccept: () -> Unit = {}) : Closeable {
    private val stopped = AtomicBoolean(false)
    private val lifecycle = Any()
    private val generation = AtomicLong()
    private val sockets = ConcurrentHashMap.newKeySet<LocalSocket>()
    // Handlers still running; close() waits for them so their client slots are back before it returns.
    private val handlerCount = AtomicInteger()
    private val handlerLock = ReentrantLock()
    private val handlersIdle = handlerLock.newCondition()
    private val signals = ConcurrentHashMap.newKeySet<Resolution>()
    private val owner = LocalSocket()
    private val server: LocalServerSocket
    private val watch: Closeable
    private val acceptThread: Thread
    private val device: Long
    private val inode: Long

    init {
        require(path.isAbsolute && path.parentFile?.canonicalFile == root.canonicalFile)
        require(path.path.toByteArray(Charsets.UTF_8).size < 108)
        try {
            Os.lstat(path.path)
            throw IOException("DNS socket path already exists")
        } catch (e: ErrnoException) {
            if (e.errno != OsConstants.ENOENT) throw IOException("cannot inspect DNS socket path", e)
        }
        var created: android.system.StructStat? = null
        try {
            owner.bind(LocalSocketAddress(path.path, LocalSocketAddress.Namespace.FILESYSTEM))
            val stat = Os.lstat(path.path)
            created = stat
            device = stat.st_dev
            inode = stat.st_ino
            server = LocalServerSocket(owner.fileDescriptor)
            watch = network.watch {
                val previousSockets = synchronized(lifecycle) {
                    generation.incrementAndGet()
                    sockets.toList()
                }
                afterRouteInvalidated()
                previousSockets.forEach { try { it.close() } catch (_: IOException) {} }
            }
            acceptThread = Thread({ acceptLoop() }, "dns-accept").apply { isDaemon = true; start() }
        } catch (e: Exception) {
            owner.close()
            if (created != null) removeOwnedSocket(path, created.st_dev, created.st_ino)
            throw e
        }
    }

    private fun acceptLoop() {
        while (!stopped.get()) {
            val socket = try { server.accept() } catch (_: IOException) { return }
            afterAccept()
            val admitted = synchronized(lifecycle) {
                if (stopped.get() || !clients.tryAcquire()) false
                else { sockets.add(socket); true }
            }
            if (!admitted) {
                if (stopped.get()) socket.close() else rejectBusy(socket)
                continue
            }
            handlerLock.withLock { handlerCount.incrementAndGet() }
            try {
                handlers.execute {
                    try { serve(socket) } finally {
                        sockets.remove(socket)
                        try { socket.close() } catch (_: IOException) {}
                        clients.release()
                        handlerDone()
                    }
                }
            } catch (_: RejectedExecutionException) {
                sockets.remove(socket)
                clients.release()
                handlerDone()
                rejectBusy(socket)
            }
        }
    }

    private fun handlerDone() {
        handlerLock.withLock { if (handlerCount.decrementAndGet() == 0) handlersIdle.signalAll() }
    }

    private fun awaitHandlers(millis: Long): Boolean {
        var left = TimeUnit.MILLISECONDS.toNanos(millis)
        handlerLock.withLock {
            while (handlerCount.get() > 0) {
                if (left <= 0) return false
                left = handlersIdle.awaitNanos(left)
            }
        }
        return true
    }

    private fun prepare(socket: LocalSocket): FileDescriptor {
        // A socket closed before its handler started has no descriptor, and polling none just waits out the timeout.
        val fd: FileDescriptor = socket.fileDescriptor ?: throw IOException("DNS client closed")
        val flags = Os.fcntlInt(fd, OsConstants.F_GETFL, 0)
        Os.fcntlInt(fd, OsConstants.F_SETFL, flags or OsConstants.O_NONBLOCK)
        return fd
    }

    private fun rejectBusy(socket: LocalSocket) {
        try { reply(prepare(socket), 3, null, deadline(100)) } catch (_: Exception) {}
        try { socket.close() } catch (_: IOException) {}
    }

    private fun reply(fd: FileDescriptor, status: Int, packet: ByteArray?, until: Long,
        expectedGeneration: Long? = null) {
        val size = packet?.size ?: 0
        val bytes = ByteBuffer.allocate(5 + size).put(status.toByte()).putInt(size)
        packet?.let { bytes.put(it) }
        val reply = bytes.array()
        var offset = 0
        fun send() = Os.sendto(fd, reply, offset, reply.size - offset, MSG_NOSIGNAL, null as java.net.SocketAddress?)
        while (offset < reply.size) {
            if (poll(fd, OsConstants.POLLOUT, until) == 0) continue
            try {
                val count = if (expectedGeneration == null) send() else synchronized(lifecycle) {
                    if (stopped.get() || generation.get() != expectedGeneration) {
                        throw IOException("DNS route changed before publication")
                    }
                    leftMillis(until)
                    // Only the nonblocking send holds the route lock.
                    send()
                }
                if (count <= 0) throw IOException("DNS client closed")
                offset += count
            } catch (e: ErrnoException) {
                if (e.errno != OsConstants.EAGAIN && e.errno != OsConstants.EINTR) throw IOException("DNS socket write failed", e)
            }
        }
    }

    private fun serve(socket: LocalSocket) {
        val acceptedUntil = deadline(MAX_MILLIS)
        var resolution: Resolution? = null
        var completed = false
        try {
            val fd = prepare(socket)
            val header = ByteArray(8)
            readExact(fd, header, acceptedUntil)
            val values = ByteBuffer.wrap(header)
            val timeout = values.int
            val size = values.int
            if (timeout !in 1..MAX_MILLIS.toInt() || size !in 12..MAX_PACKET) return
            val until = minOf(acceptedUntil, deadline(timeout.toLong()))
            val packet = ByteArray(size)
            readExact(fd, packet, until)
            val currentGeneration = generation.get()
            val selected = network.current()
            if (selected == null || stopped.get()) { reply(fd, 1, null, until); return }
            if (!resolutions.tryAcquire()) { reply(fd, 3, null, until); return }
            val request = Resolution(network::cancel)
            resolution = request
            signals.add(request)
            val result = AtomicReference<Any>(pending)
            try {
                invocations.execute {
                    if (!request.cancelled.get() && !stopped.get() && generation.get() == currentGeneration) {
                        try {
                            network.query(selected, packet, request.signal) { answer ->
                                result.compareAndSet(pending, answer ?: failed)
                                request.complete()
                            }
                        } catch (_: Exception) {
                            result.compareAndSet(pending, failed)
                            request.complete()
                        } finally {
                            request.queryReturned()
                        }
                    } else {
                        request.release()
                    }
                }
            } catch (_: RejectedExecutionException) {
                request.release()
                reply(fd, 3, null, until)
                return
            }
            while (true) {
                if (stopped.get() || generation.get() != currentGeneration) {
                    request.cancel()
                    reply(fd, 1, null, minOf(acceptedUntil, deadline(100)))
                    return
                }
                val answer = result.get()
                if (answer !== pending) {
                    if (answer !is ByteArray || answer.size !in 12..MAX_PACKET || (answer[2].toInt() and 0x80) == 0) {
                        reply(fd, 4, null, until)
                    } else {
                        val response = answer.clone()
                        response[0] = packet[0]; response[1] = packet[1]
                        beforeAnswerWrite()
                        try {
                            reply(fd, 0, response, until, currentGeneration)
                        } catch (_: java.net.SocketTimeoutException) {
                            return
                        }
                    }
                    completed = true
                    return
                }
                if (peerClosed(fd, until)) return
            }
        } catch (_: java.net.SocketTimeoutException) {
            resolution?.cancel()
            try { reply(socket.fileDescriptor, 2, null, minOf(acceptedUntil, deadline(100))) } catch (_: Exception) {}
        } catch (_: IOException) {
        } catch (_: ErrnoException) {
        } finally {
            resolution?.let {
                signals.remove(it)
                if (!completed) it.cancel()
            }
        }
    }

    override fun close() {
        synchronized(lifecycle) {
            if (!stopped.compareAndSet(false, true)) return
            // Closing a descriptor does not wake a handler polling it, and its number can be reused under the
            // poll. Shut it down instead; the handler wakes, sees the end and closes its own socket.
            sockets.forEach { try { Os.shutdown(it.fileDescriptor, OsConstants.SHUT_RDWR) } catch (_: Exception) {} }
        }
        generation.incrementAndGet()
        var failure: Exception? = null
        try { watch.close() } catch (e: Exception) { failure = e }
        signals.forEach { it.cancel() }
        try { Os.shutdown(owner.fileDescriptor, OsConstants.SHUT_RDWR) } catch (_: Exception) {}
        try { server.close() } catch (e: IOException) { if (failure == null) failure = e }
        try { owner.close() } catch (e: IOException) { if (failure == null) failure = e }
        try { acceptThread.join(1000) } catch (e: InterruptedException) {
            Thread.currentThread().interrupt()
            if (failure == null) failure = e
        }
        if (acceptThread.isAlive && failure == null) failure = IOException("DNS accept thread did not stop")
        try {
            if (!acceptThread.isAlive && !awaitHandlers(1000) && failure == null) failure = IOException("DNS handlers did not stop")
        } catch (e: InterruptedException) {
            Thread.currentThread().interrupt()
            if (failure == null) failure = e
        }
        if (!acceptThread.isAlive) {
            try { removeOwnedSocket(path, device, inode) } catch (e: IOException) { if (failure == null) failure = e }
        }
        failure?.let { throw IOException("DNS endpoint did not close cleanly", it) }
    }
}

private fun removeOwnedSocket(path: File, device: Long, inode: Long) {
    try {
        val stat = Os.lstat(path.path)
        if (stat.st_dev == device && stat.st_ino == inode && OsConstants.S_ISSOCK(stat.st_mode) && !path.delete()) {
            throw IOException("cannot remove DNS socket")
        }
    } catch (e: ErrnoException) {
        if (e.errno != OsConstants.ENOENT) throw IOException("cannot inspect DNS socket", e)
    }
}

private class AndroidDnsNetwork(context: Context) : DnsNetwork<Network> {
    private val manager = context.getSystemService(ConnectivityManager::class.java)
    override fun current(): Network? = manager.activeNetwork
    override fun watch(change: () -> Unit): Closeable {
        val callback = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) = change()
            override fun onLost(network: Network) = change()
            override fun onLinkPropertiesChanged(network: Network, properties: LinkProperties) = change()
        }
        manager.registerDefaultNetworkCallback(callback)
        return Closeable { manager.unregisterNetworkCallback(callback) }
    }
    override fun cancel(signal: CancellationSignal): Boolean { signal.cancel(); return true }
    override fun query(network: Network, packet: ByteArray, signal: CancellationSignal, done: (ByteArray?) -> Unit) {
        DnsResolver.getInstance().rawQuery(network, packet, DnsResolver.FLAG_EMPTY, Executor { it.run() }, signal,
            object : DnsResolver.Callback<ByteArray> {
                override fun onAnswer(answer: ByteArray, rcode: Int) = done(answer)
                override fun onError(error: DnsResolver.DnsException) = done(null)
            })
    }
}

class AndroidDnsResolver(context: Context, socket: File) : Closeable {
    private val endpoint: PrivateDnsEndpoint<Network>
    init {
        val privateRoot = File(context.applicationInfo.dataDir).canonicalFile
        val parent = socket.parentFile?.canonicalFile ?: throw IOException("DNS socket has no parent")
        require(parent == privateRoot || parent.path.startsWith(privateRoot.path + File.separator))
        endpoint = PrivateDnsEndpoint(parent, socket.absoluteFile, AndroidDnsNetwork(context))
    }
    override fun close() = endpoint.close()
}

internal object SessionDns {
    private var owner: AndroidDnsResolver? = null

    @Synchronized fun open(context: Context): Closeable {
        check(owner == null) { "Another session owns the DNS endpoint" }
        val root = File(context.cacheDir, "s")
        val directory = try {
            try {
                Os.mkdir(root.path, OsConstants.S_IRWXU)
            } catch (failure: ErrnoException) {
                if (failure.errno != OsConstants.EEXIST) throw failure
            }
            Os.lstat(root.path)
        } catch (failure: ErrnoException) {
            throw IOException("Could not prepare the DNS socket directory", failure)
        }
        val sharedPermissions = OsConstants.S_IRWXG or OsConstants.S_IRWXO
        if (!OsConstants.S_ISDIR(directory.st_mode) || directory.st_uid != Os.geteuid() ||
            (directory.st_mode and sharedPermissions) != 0) {
            throw IOException("DNS socket directory must be private and owned by this app")
        }
        val path = File(root, "dns")
        try {
            val stat = Os.lstat(path.path)
            if (!OsConstants.S_ISSOCK(stat.st_mode)) throw IOException("DNS path is not a socket")
            // No local owner remains after the app process dies.
            removeOwnedSocket(path, stat.st_dev, stat.st_ino)
        } catch (failure: ErrnoException) {
            if (failure.errno != OsConstants.ENOENT) throw IOException("Could not clear the DNS socket", failure)
        }
        val resolver = AndroidDnsResolver(context, path)
        owner = resolver
        return Closeable { close(resolver) }
    }

    @Synchronized private fun close(resolver: AndroidDnsResolver) {
        if (owner !== resolver) return
        try {
            resolver.close()
        } finally {
            owner = null
        }
    }
}
