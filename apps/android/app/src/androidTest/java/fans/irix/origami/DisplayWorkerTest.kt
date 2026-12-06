package fans.irix.origami

import android.os.Handler
import android.widget.LinearLayout
import androidx.test.core.app.ActivityScenario
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

class DisplayWorkerTest {
    @Test fun replacementWaitsForPreviousViewDrain() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            lateinit var previous: Handler
            lateinit var replacement: Handler
            val workerField = FrameSurface::class.java.getDeclaredField("handler")
                .apply { isAccessible = true }
            scenario.onActivity { activity ->
                val first = FrameSurface(activity, 0L, copyMode = false) {}
                val second = FrameSurface(activity, 0L, copyMode = false) {}
                activity.setContentView(LinearLayout(activity).apply {
                    addView(first)
                    addView(second)
                })
                previous = workerField.get(first) as Handler
                replacement = workerField.get(second) as Handler
            }
            assertSame("both views must serialize work", previous.looper, replacement.looper)

            val oldSurfaceClosed = CountDownLatch(1)
            val releaseDrain = CountDownLatch(1)
            val replacementAttached = CountDownLatch(1)
            val steps = mutableListOf<String>()
            try {
                assertTrue(previous.post {
                    oldSurfaceClosed.countDown()
                    if (releaseDrain.await(5, TimeUnit.SECONDS)) steps.add("drain")
                })
                assertTrue(oldSurfaceClosed.await(3, TimeUnit.SECONDS))
                assertTrue(replacement.post {
                    steps.add("attach")
                    replacementAttached.countDown()
                })
                assertFalse(replacementAttached.await(100, TimeUnit.MILLISECONDS))
                releaseDrain.countDown()
                assertTrue(replacementAttached.await(3, TimeUnit.SECONDS))
                assertEquals(listOf("drain", "attach"), steps)
            } finally {
                releaseDrain.countDown()
            }
        }
    }
}
