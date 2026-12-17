package fans.irix.origami

import android.os.Looper
import android.os.SystemClock
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.junit4.createComposeRule
import java.util.concurrent.ConcurrentLinkedQueue
import java.util.concurrent.CountDownLatch
import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.atomic.AtomicReference
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.withContext
import org.junit.Assert.assertEquals
import org.junit.Assert.assertSame
import org.junit.Rule
import org.junit.Test

// Production resumes these coroutines on AndroidUiDispatcher; only the test dispatcher can resume them on a worker.
@OptIn(ExperimentalCoroutinesApi::class, ExperimentalTestApi::class)
class ComposeFrameThreadTest {
    private val dispatcher = composeDispatcher()
    @get:Rule val compose = createComposeRule(dispatcher)

    @Test fun aCoroutineThatAWorkerFinishesResumesOnMain() {
        val resumedOn = AtomicReference<Thread>()
        compose.setContent {
            LaunchedEffect(Unit) {
                withContext(Dispatchers.IO) {}
                resumedOn.set(Thread.currentThread())
            }
        }
        compose.waitUntil { resumedOn.get() != null }
        assertSame(Looper.getMainLooper().thread, resumedOn.get())
    }

    @Test fun recompositionsThatWorkersRequestRunOnMain() {
        val count = mutableIntStateOf(0)
        val offMain = ConcurrentLinkedQueue<String>()
        val started = CountDownLatch(1)
        val finished = AtomicInteger(0)
        compose.setContent {
            count.intValue
            if (Looper.myLooper() != Looper.getMainLooper()) offMain.add(Thread.currentThread().name)
            repeat(EFFECTS) { effect ->
                LaunchedEffect(effect) {
                    repeat(ROUNDS) {
                        withContext(Dispatchers.IO) { started.await() }
                        count.intValue++
                    }
                    finished.incrementAndGet()
                }
            }
        }
        // The idling resource drains the test clock on main like this while workers finish coroutines.
        started.countDown()
        val deadline = SystemClock.elapsedRealtime() + DRAIN_MILLIS
        compose.runOnUiThread {
            while (finished.get() < EFFECTS && SystemClock.elapsedRealtime() < deadline) {
                dispatcher.scheduler.advanceTimeBy(16)
                dispatcher.scheduler.runCurrent()
            }
        }
        assertEquals("effects that finished their IO hops within $DRAIN_MILLIS ms", EFFECTS, finished.get())
        compose.waitForIdle()
        assertEquals(emptyList<String>(), offMain.toList())
    }

    private companion object {
        const val EFFECTS = 4
        const val ROUNDS = 1_000
        const val DRAIN_MILLIS = 120_000L
    }
}
