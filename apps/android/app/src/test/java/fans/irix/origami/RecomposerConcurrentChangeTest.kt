package fans.irix.origami

import androidx.compose.runtime.AbstractApplier
import androidx.compose.runtime.Composable
import androidx.compose.runtime.ControlledComposition
import androidx.compose.runtime.MonotonicFrameClock
import androidx.compose.runtime.Recomposer
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.runtime.snapshots.StateObject
import androidx.compose.runtime.snapshots.StateRecord
import androidx.compose.runtime.snapshots.readable
import androidx.compose.runtime.snapshots.writable
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.concurrent.thread
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

// Compose runtime before 1.9 loses the change to `shown` here, so this guards the Compose BOM version.
class RecomposerConcurrentChangeTest {
    @Test fun aChangeAppliedWhileTheRecomposerRecordsAnotherStillRecomposes() {
        var raced = 0
        repeat(10) { round ->
            when (changeAppliedWhileRecording()) {
                true -> raced++
                false -> fail("round $round: the change to shown never recomposed")
                null -> {}
            }
        }
        assertTrue("the gate never ran while the Recomposer recorded changes", raced > 0)
    }

    /** Null when the Recomposer took the gate's change by another path, so the race did not happen. */
    private fun changeAppliedWhileRecording(): Boolean? {
        val executor = Executors.newSingleThreadExecutor()
        val recomposerThread = executor.submit<Thread> { Thread.currentThread() }.get()
        val frames = object : MonotonicFrameClock {
            override suspend fun <R> withFrameNanos(onFrame: (Long) -> R): R = onFrame(System.nanoTime())
        }
        val scope = CoroutineScope(executor.asCoroutineDispatcher() + frames)
        val recomposer = Recomposer(scope.coroutineContext)
        scope.launch { recomposer.runRecomposeAndApplyChanges() }
        val shown = mutableStateOf(false)
        val sawShown = CountDownLatch(1)
        val armed = AtomicBoolean(false)
        val composition = ControlledComposition(UnitApplier(), recomposer)
        // The Recomposer hashes each changed object while it hands the changes to its compositions;
        // the gate applies another change from a second thread at exactly that moment.
        val gate = Gate {
            if (Thread.currentThread() === recomposerThread && !composition.isComposing && armed.compareAndSet(true, false)) {
                thread { shown.value = true; Snapshot.sendApplyNotifications() }.join()
            }
        }
        try {
            composition.setContent {
                ReadGate(gate)
                ReadShown(shown) { sawShown.countDown() }
            }
            runBlocking { withTimeout(5_000) { recomposer.currentState.first { it == Recomposer.State.Idle } } }
            armed.set(true)
            Snapshot.withMutableSnapshot { gate.value++ }
            val recomposed = sawShown.await(5, TimeUnit.SECONDS)
            return if (armed.get()) null else recomposed
        } finally {
            composition.dispose()
            recomposer.cancel()
            scope.cancel()
            executor.shutdown()
        }
    }
}

@Composable private fun ReadGate(gate: Gate) { gate.value }

@Composable private fun ReadShown(shown: State<Boolean>, onShown: () -> Unit) {
    if (shown.value) SideEffect(onShown)
}

private class Gate(private val onHash: () -> Unit) : StateObject {
    private var first = Record(0)
    override val firstStateRecord: StateRecord get() = first
    override fun prependStateRecord(value: StateRecord) { first = value as Record }
    var value: Int
        get() = first.readable(this).value
        set(value) { first.writable(this) { this.value = value } }
    override fun hashCode(): Int { onHash(); return System.identityHashCode(this) }
    override fun equals(other: Any?) = this === other

    private class Record(var value: Int) : StateRecord() {
        override fun assign(value: StateRecord) { this.value = (value as Record).value }
        override fun create(): StateRecord = Record(value)
    }
}

private class UnitApplier : AbstractApplier<Unit>(Unit) {
    override fun insertTopDown(index: Int, instance: Unit) {}
    override fun insertBottomUp(index: Int, instance: Unit) {}
    override fun remove(index: Int, count: Int) {}
    override fun move(from: Int, to: Int, count: Int) {}
    override fun onClear() {}
}
