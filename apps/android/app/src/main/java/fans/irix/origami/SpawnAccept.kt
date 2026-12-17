package fans.irix.origami

import java.io.IOException

/** Accept until the server socket is closed; a failed accept is retried after `pause(failures in a row)`, so no client waits forever. */
internal fun <T> acceptUntilClosed(accept: () -> T, closed: () -> Boolean, handle: (T) -> Unit, pause: (Int) -> Unit) {
    var failures = 0
    while (true) {
        val client = try {
            accept()
        } catch (_: IOException) {
            if (closed()) return
            pause(++failures)
            continue
        }
        failures = 0
        handle(client)
    }
}

/** 200 ms after the first failure, doubling to 5 s, so a descriptor shortage neither spins nor floods the log. */
internal fun retryDelayMillis(failures: Int): Long = minOf(5_000L, 200L shl minOf(failures - 1, 5))
