package fans.irix.origami

import android.content.Intent
import android.net.Uri
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class ScreenshotResultTest {
    @Test fun showIntentUsesTheMediaStoreUriAndGrantsReadAccess() {
        val uri = Uri.parse("content://media/external/images/media/42")

        val intent = screenshotShowIntent(ScreenshotResult(uri))

        assertEquals(Intent.ACTION_VIEW, intent.action)
        assertEquals(uri, intent.data)
        assertEquals("image/png", intent.type)
        assertTrue(intent.flags and Intent.FLAG_GRANT_READ_URI_PERMISSION != 0)
    }
}
