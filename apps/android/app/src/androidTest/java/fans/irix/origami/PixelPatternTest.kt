package fans.irix.origami

import android.graphics.Bitmap
import android.graphics.Color
import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import android.view.PixelCopy
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import androidx.test.core.app.ActivityScenario
import androidx.test.platform.app.InstrumentationRegistry
import java.util.concurrent.CountDownLatch
import java.util.concurrent.FutureTask
import java.util.concurrent.TimeUnit
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Test

class PixelPatternTest {
    @Test fun presentsChangingPixelsAndRecreatesSurface() {
        assumeTrue(InstrumentationRegistry.getArguments().getString("vulkanPattern") == "true")
        assumeVulkanPresentWorks()
        val thread = HandlerThread("pattern-test").apply { start() }
        val worker = Handler(thread.looper)
        fun <T> onWorker(block: () -> T): T {
            val task = FutureTask(block)
            worker.post(task)
            return task.get(30, TimeUnit.SECONDS)
        }
        try {
            ActivityScenario.launch<MainActivity>(MainActivity::class.java).use { scenario ->
                fun openSurface(): SurfaceView {
                    val ready = CountDownLatch(1)
                    lateinit var view: SurfaceView
                    scenario.onActivity { activity ->
                        view = SurfaceView(activity)
                        view.holder.addCallback(object : SurfaceHolder.Callback {
                            override fun surfaceCreated(holder: SurfaceHolder) { ready.countDown() }
                            override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) = Unit
                            override fun surfaceDestroyed(holder: SurfaceHolder) = Unit
                        })
                        activity.setContentView(view)
                    }
                    assertTrue("surface creation timed out", ready.await(10, TimeUnit.SECONDS))
                    return view
                }
                fun capture(view: SurfaceView, expected: Int) {
                    val bitmap = Bitmap.createBitmap(view.width, view.height, Bitmap.Config.ARGB_8888)
                    val copied = CountDownLatch(1)
                    var result = -1
                    PixelCopy.request(view, bitmap, { result = it; copied.countDown() }, Handler(Looper.getMainLooper()))
                    assertTrue("PixelCopy timed out", copied.await(10, TimeUnit.SECONDS))
                    assertEquals("PixelCopy result", PixelCopy.SUCCESS, result)
                    assertEquals(expected, bitmap.getPixel(bitmap.width / 2, bitmap.height / 2))
                }
                fun verify(view: SurfaceView) {
                    val handle = onWorker { DiagnosticDisplay.testVulkanPattern(view.holder.surface, 0x112233ff) }
                    assertNotEquals("native pattern attach failed", 0L, handle)
                    try {
                        capture(view, Color.rgb(17, 34, 51))
                        assertTrue("second native pattern failed", onWorker { DiagnosticDisplay.testVulkanPatternColor(handle, 0x442233ff) })
                        capture(view, Color.rgb(68, 34, 51))
                        assertTrue("out-of-date surface did not recover", onWorker {
                            DiagnosticDisplay.testVulkanSurfaceRecovery(handle, false, 0x113355ff)
                        })
                        capture(view, Color.rgb(17, 51, 85))
                        assertTrue("lost surface did not recover", onWorker {
                            DiagnosticDisplay.testVulkanSurfaceRecovery(handle, true, 0x224466ff)
                        })
                        capture(view, Color.rgb(34, 68, 102))
                    } finally {
                        assertTrue("native pattern cache retirement failed", onWorker { DiagnosticDisplay.releaseVulkanPattern(handle) })
                    }
                }
                var view = openSurface()
                verify(view)
                scenario.onActivity { it.setContentView(View(it)) }
                view = openSurface()
                verify(view)
            }
        } finally {
            thread.quitSafely()
            thread.join()
        }
    }
}
