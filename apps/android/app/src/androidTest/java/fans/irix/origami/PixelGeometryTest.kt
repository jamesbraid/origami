package fans.irix.origami

import android.graphics.Bitmap
import android.graphics.Color
import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import android.view.PixelCopy
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.widget.FrameLayout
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

class PixelGeometryTest {
    @Test fun fitIntegerSwapAndLetterboxUseExpectedPixels() {
        assumeTrue(InstrumentationRegistry.getArguments().getString("vulkanGeometry") == "true")
        assumeVulkanPresentWorks()
        val workerThread = HandlerThread("geometry-test").apply { start() }
        val worker = Handler(workerThread.looper)
        fun <T> onWorker(block: () -> T): T {
            val task = FutureTask(block)
            worker.post(task)
            return task.get(30, TimeUnit.SECONDS)
        }
        try {
            ActivityScenario.launch<MainActivity>(MainActivity::class.java).use { scenario ->
                val ready = CountDownLatch(1)
                lateinit var view: SurfaceView
                scenario.onActivity { activity ->
                    view = SurfaceView(activity)
                    view.holder.addCallback(object : SurfaceHolder.Callback {
                        override fun surfaceCreated(holder: SurfaceHolder) = Unit
                        override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
                            if (width > 0 && height > 0) ready.countDown()
                        }
                        override fun surfaceDestroyed(holder: SurfaceHolder) = Unit
                    })
                    val root = FrameLayout(activity)
                    root.addView(view, FrameLayout.LayoutParams(250, 160))
                    activity.setContentView(root)
                }
                assertTrue("surface timed out", ready.await(10, TimeUnit.SECONDS))
                assertTrue("surface is not wide", view.width > view.height)
                val handle = onWorker { DiagnosticDisplay.testVulkanPattern(view.holder.surface, 0x112233ff) }
                assertNotEquals("native attach failed", 0L, handle)
                try {
                    for (fit in listOf(true, false)) {
                        for (swap in listOf(false, true)) {
                            assertTrue("geometry present failed", onWorker {
                                DiagnosticDisplay.testVulkanPatternGeometry(handle, 0x112233ff, fit, swap)
                            })
                            val bitmap = Bitmap.createBitmap(view.width, view.height, Bitmap.Config.ARGB_8888)
                            val copied = CountDownLatch(1)
                            var result = -1
                            PixelCopy.request(view, bitmap, { result = it; copied.countDown() }, Handler(Looper.getMainLooper()))
                            assertTrue("PixelCopy timed out", copied.await(10, TimeUnit.SECONDS))
                            assertEquals("PixelCopy result", PixelCopy.SUCCESS, result)
                            val interior = if (swap) Color.rgb(51, 34, 17) else Color.rgb(17, 34, 51)
                            assertEquals("center fit=$fit swap=$swap", interior, bitmap.getPixel(bitmap.width / 2, bitmap.height / 2))
                            assertEquals("bar fit=$fit swap=$swap", Color.rgb(16, 16, 16), bitmap.getPixel(2, bitmap.height / 2))
                        }
                    }
                } finally {
                    assertTrue("native cache retirement failed", onWorker { DiagnosticDisplay.releaseVulkanPattern(handle) })
                }
            }
        } finally {
            workerThread.quitSafely()
            workerThread.join()
        }
    }
    @Test fun spatialBufferKeepsCorrectPixelsAcrossFitAndStillFrameCrop() {
        assumeTrue(InstrumentationRegistry.getArguments().getString("vulkanGeometry") == "true")
        assumeVulkanPresentWorks()
        val thread = HandlerThread("spatial-geometry-test").apply { start() }
        val worker = Handler(thread.looper)
        fun <T> onWorker(block: () -> T): T {
            val task = FutureTask(block)
            worker.post(task)
            return task.get(30, TimeUnit.SECONDS)
        }
        try {
            ActivityScenario.launch<MainActivity>(MainActivity::class.java).use { scenario ->
                val ready = CountDownLatch(1)
                lateinit var view: SurfaceView
                scenario.onActivity { activity ->
                    view = SurfaceView(activity)
                    view.holder.addCallback(object : SurfaceHolder.Callback {
                        override fun surfaceCreated(holder: SurfaceHolder) = Unit
                        override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
                            if (width == 64 && height == 64) ready.countDown()
                        }
                        override fun surfaceDestroyed(holder: SurfaceHolder) = Unit
                    })
                    val root = FrameLayout(activity)
                    root.addView(view, FrameLayout.LayoutParams(64, 64))
                    activity.setContentView(root)
                }
                assertTrue("64px surface timed out", ready.await(10, TimeUnit.SECONDS))
                val handle = onWorker { DiagnosticDisplay.testVulkanPattern(view.holder.surface, 0x112233ff) }
                assertNotEquals("native attach failed", 0L, handle)
                try {
                    fun observe(expected: Int) {
                        val deadline = System.nanoTime() + TimeUnit.SECONDS.toNanos(5)
                        var observed = 0
                        do {
                            val bitmap = Bitmap.createBitmap(64, 64, Bitmap.Config.ARGB_8888)
                            try {
                                val done = CountDownLatch(1)
                                var result = -1
                                PixelCopy.request(view, bitmap, { result = it; done.countDown() }, Handler(Looper.getMainLooper()))
                                assertTrue("surface observation timed out", done.await(10, TimeUnit.SECONDS))
                                assertEquals(PixelCopy.SUCCESS, result)
                                observed = bitmap.getPixel(8, 8)
                                if (observed == expected) {
                                    assertEquals(Color.rgb(128, 128, 51), bitmap.getPixel(32, 32))
                                    return
                                }
                            } finally {
                                bitmap.recycle()
                            }
                            Thread.sleep(30)
                        } while (System.nanoTime() < deadline)
                        assertEquals("surface did not show expected pixel", expected, observed)
                    }
                    assertTrue("spatial Fit failed", onWorker { DiagnosticDisplay.testVulkanSpatial(handle, false) })
                    observe(Color.rgb(32, 32, 51))
                    assertTrue("still-frame crop failed", onWorker { DiagnosticDisplay.testVulkanSpatial(handle, true) })
                    observe(Color.rgb(80, 80, 51))
                } finally {
                    assertTrue("native pattern retirement failed", onWorker { DiagnosticDisplay.releaseVulkanPattern(handle) })
                }
            }
        } finally {
            thread.quitSafely()
            thread.join()
        }
    }

}
