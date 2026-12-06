package fans.irix.origami

import android.content.Intent
import android.net.Uri
import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertEquals
import org.junit.Assert.assertSame
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class ExternalMediaIntentTest {
    @Test fun readsOneGrantedShareUriAndKeepsTheMimeHint() {
        val uri = Uri.parse("content://fixture/media/disk.iso")
        val intent = Intent(Intent.ACTION_SEND)
            .setType("application/octet-stream")
            .putExtra(Intent.EXTRA_STREAM, uri)
            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)

        val result = ExternalMediaIntent.read(intent) as ExternalMediaIntentResult.Accepted

        assertEquals(uri, result.reference.uri)
        assertEquals(ExternalMediaSource.SEND, result.reference.source)
        assertEquals("application/octet-stream", result.reference.mimeTypeHint)
    }

    @Test fun refusesAnIntentWithoutTheReadGrantFlag() {
        val intent = Intent(Intent.ACTION_VIEW).setData(Uri.parse("content://fixture/media/disk.iso"))

        assertSame(ExternalMediaIntentResult.MissingReadGrant, ExternalMediaIntent.read(intent))
    }

    @Test fun rejectsMoreThanOneSharedDocument() {
        val uris = arrayListOf(
            Uri.parse("content://fixture/media/one.iso"),
            Uri.parse("content://fixture/media/two.iso"),
        )
        val intent = Intent(Intent.ACTION_SEND_MULTIPLE)
            .setType("application/octet-stream")
            .putParcelableArrayListExtra(Intent.EXTRA_STREAM, uris)
            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)

        assertEquals(ExternalMediaIntentResult.TooMany(2), ExternalMediaIntent.read(intent))
    }
}
