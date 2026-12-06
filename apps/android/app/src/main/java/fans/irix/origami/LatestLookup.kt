package fans.irix.origami

import java.util.concurrent.Executor
import java.util.concurrent.atomic.AtomicBoolean

internal class LookupCancellation {
    private val cancelled = AtomicBoolean(false)
    fun cancel() { cancelled.set(true) }
    fun isCancelled() = cancelled.get()
}

internal class LatestLookup(private val executor: Executor) {
    private data class Task(val cancellation: LookupCancellation, val run: () -> Unit)
    private var running = false
    private var pending: Task? = null

    @Synchronized fun submit(cancellation: LookupCancellation, run: () -> Unit) {
        val task = Task(cancellation, run)
        if (running) {
            pending = task
        } else {
            running = true
            dispatch(task)
        }
    }

    private fun dispatch(task: Task) {
        executor.execute {
            try {
                if (!task.cancellation.isCancelled()) task.run()
            } finally {
                synchronized(this) {
                    val next = pending
                    pending = null
                    if (next == null) running = false else dispatch(next)
                }
            }
        }
    }
}

internal class CoalescedRefresh {
    private var outstanding = false
    private var dirty = false
    @Volatile var cancelled = false
        private set

    @Synchronized fun request(): Boolean {
        if (cancelled) return false
        dirty = true
        if (outstanding) return false
        outstanding = true
        return true
    }

    @Synchronized fun begin(): Boolean {
        dirty = false
        return !cancelled
    }

    @Synchronized fun complete(): Boolean {
        outstanding = dirty && !cancelled
        return outstanding
    }

    @Synchronized fun cancel() {
        cancelled = true
        dirty = false
    }

    fun post(executor: Executor, run: () -> Unit) {
        if (request()) dispatch(executor, run)
    }

    private fun dispatch(executor: Executor, run: () -> Unit) {
        executor.execute {
            try {
                if (begin()) run()
            } finally {
                if (complete()) dispatch(executor, run)
            }
        }
    }
}
