package fans.irix.origami

import android.graphics.Bitmap
import android.hardware.display.DisplayManager
import android.util.DisplayMetrics
import android.view.Display
import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import org.junit.Assert.assertTrue

internal fun Bitmap.writePng(file: File) {
    file.outputStream().use { assertTrue("Could not save $file", compress(Bitmap.CompressFormat.PNG, 100, it)) }
}

/** The layout a capture is named for: the `window` runner argument, else the one this window shows. */
internal fun captureWindow(): String = InstrumentationRegistry.getArguments().getString("window")
    ?: if (InstrumentationRegistry.getInstrumentation().targetContext.resources.configuration.screenWidthDp >= 600) "expanded" else "compact"

/** The display's size in its current rotation, which is the size of a screenshot. */
internal fun displayPixels(): Pair<Int, Int> {
    val context = InstrumentationRegistry.getInstrumentation().targetContext
    val metrics = DisplayMetrics()
    context.getSystemService(DisplayManager::class.java).getDisplay(Display.DEFAULT_DISPLAY).getRealMetrics(metrics)
    return metrics.widthPixels to metrics.heightPixels
}
