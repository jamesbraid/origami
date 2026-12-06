package fans.irix.origami

import android.graphics.BitmapFactory
import android.graphics.Color
import android.provider.MediaStore
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.widget.FrameLayout
import androidx.test.core.app.ActivityScenario
import androidx.test.platform.app.InstrumentationRegistry
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test

class GuestScreenshotInstrumentedTest {
    @Test fun savesSurfacePixelsAsPublishedPng() {
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            lateinit var view: SurfaceView
            val ready = CountDownLatch(1)
            scenario.onActivity { activity ->
                view = SurfaceView(activity)
                view.holder.setFormat(android.graphics.PixelFormat.RGBA_8888)
                view.holder.addCallback(object : SurfaceHolder.Callback {
                    override fun surfaceCreated(holder: SurfaceHolder) {
                        val canvas = holder.lockCanvas()
                        try { canvas.drawColor(Color.rgb(0x12, 0x34, 0x56)) } finally { holder.unlockCanvasAndPost(canvas) }
                        ready.countDown()
                    }
                    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) = Unit
                    override fun surfaceDestroyed(holder: SurfaceHolder) = Unit
                })
                activity.setContentView(FrameLayout(activity).apply { addView(view, FrameLayout.LayoutParams(100, 80)) })
            }
            assertTrue("surface not ready", ready.await(10, TimeUnit.SECONDS))
            val uri = runBlocking { saveGuestScreenshot(view, "Screenshot test") }.uri
            val resolver = InstrumentationRegistry.getInstrumentation().targetContext.contentResolver
            try {
                resolver.query(uri, arrayOf(MediaStore.Images.Media.IS_PENDING, MediaStore.Images.Media.RELATIVE_PATH, MediaStore.Images.Media.MIME_TYPE), null, null, null).use { cursor ->
                    assertNotNull(cursor)
                    assertTrue(cursor!!.moveToFirst())
                    assertEquals(0, cursor.getInt(0))
                    assertEquals("Pictures/Origami/", cursor.getString(1))
                    assertEquals("image/png", cursor.getString(2))
                }
                val bitmap = resolver.openInputStream(uri)!!.use { BitmapFactory.decodeStream(it) }
                assertNotNull(bitmap)
                assertEquals(Color.rgb(0x12, 0x34, 0x56), bitmap.getPixel(50, 40))
                bitmap.recycle()
            } finally {
                resolver.delete(uri, null, null)
            }
        }
    }
}
