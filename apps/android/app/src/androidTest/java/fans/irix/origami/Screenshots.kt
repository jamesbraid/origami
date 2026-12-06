package fans.irix.origami

import android.graphics.Bitmap
import java.io.File
import org.junit.Assert.assertTrue

internal fun Bitmap.writePng(file: File) {
    file.outputStream().use { assertTrue("Could not save $file", compress(Bitmap.CompressFormat.PNG, 100, it)) }
}
