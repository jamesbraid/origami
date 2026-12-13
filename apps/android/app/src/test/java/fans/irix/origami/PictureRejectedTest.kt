package fans.irix.origami

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class PictureRejectedTest {
    @Test fun anInvalidPicturePlaceIsRejectedAndOtherFailuresAreNot() {
        assertTrue(pictureRejected(-2))
        assertFalse(pictureRejected(-5))
        assertFalse(pictureRejected(0))
    }
}
