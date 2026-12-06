package fans.irix.origami

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class GuestPortraitHintTest {
    @Test fun onlyFirstReadyCompactPortraitScreenShowsHint() {
        assertTrue(shouldShowPortraitHint(true, 411, 731, false))
        assertFalse(shouldShowPortraitHint(false, 411, 731, false))
        assertFalse(shouldShowPortraitHint(true, 731, 411, false))
        assertFalse(shouldShowPortraitHint(true, 600, 900, false))
        assertFalse(shouldShowPortraitHint(true, 411, 731, true))
    }
}
