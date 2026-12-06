package fans.irix.origami

import org.junit.Assert.assertEquals
import org.junit.Assert.assertSame
import org.junit.Test

class ExternalMediaIntakeTest {
    @Test fun acceptsOneReadGrantedContentUri() {
        assertEquals(
            ExternalMediaIntakeSelection.Accepted(ExternalMediaSource.VIEW, "content://provider/media/1", null),
            externalMediaSelection(ExternalMediaSource.VIEW, listOf("content://provider/media/1"), true),
        )
    }

    @Test fun acceptsCaseInsensitiveContentSchemes() {
        assertEquals(
            ExternalMediaIntakeSelection.Accepted(ExternalMediaSource.VIEW, "CONTENT://provider/media/1", null),
            externalMediaSelection(ExternalMediaSource.VIEW, listOf("CONTENT://provider/media/1"), true),
        )
    }

    @Test fun duplicateShareReferencesCountAsOneDocument() {
        assertEquals(
            ExternalMediaIntakeSelection.Accepted(ExternalMediaSource.SEND, "content://provider/media/1", "application/octet-stream"),
            externalMediaSelection(
                ExternalMediaSource.SEND,
                listOf("content://provider/media/1", "content://provider/media/1"),
                true,
                "application/octet-stream",
            ),
        )
    }

    @Test fun refusesMultipleDocumentsBeforeRouting() {
        assertEquals(
            ExternalMediaIntakeSelection.TooMany(2),
            externalMediaSelection(
                ExternalMediaSource.SEND_MULTIPLE,
                listOf("content://provider/media/1", "content://provider/media/2"),
                true,
            ),
        )
    }

    @Test fun refusesUrisWithoutAnActivityReadGrant() {
        assertSame(
            ExternalMediaIntakeSelection.MissingReadGrant,
            externalMediaSelection(ExternalMediaSource.VIEW, listOf("content://provider/media/1"), false),
        )
    }

    @Test fun refusesNonContentUris() {
        assertSame(
            ExternalMediaIntakeSelection.Unsupported,
            externalMediaSelection(ExternalMediaSource.VIEW, listOf("file:///sdcard/disk.img"), true),
        )
    }

    @Test fun boundsUriAndMimeHints() {
        assertSame(
            ExternalMediaIntakeSelection.Unsupported,
            externalMediaSelection(ExternalMediaSource.VIEW, listOf("content://provider/" + "x".repeat(4096)), true),
        )
        assertSame(
            ExternalMediaIntakeSelection.Unsupported,
            externalMediaSelection(ExternalMediaSource.SEND, listOf("content://provider/media/1"), true, "x".repeat(128)),
        )
    }
}
