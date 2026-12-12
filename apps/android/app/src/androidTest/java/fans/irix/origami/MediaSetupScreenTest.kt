package fans.irix.origami

import org.junit.After
import org.junit.Assert.assertFalse
import org.junit.Test

class MediaSetupScreenTest {
    private val smoke = LibrarySmoke()

    @After fun close() = smoke.close()

    @Test fun libraryOffersMachineCreation() {
        smoke.launch()
        smoke.click("New machine")
        smoke.node("New machine")
        smoke.node("Choose ROM")
    }

    @Test fun setupRequiresBothFilesAndCanCancel() {
        smoke.launch()
        smoke.click("New machine")
        val create = smoke.node("Create machine")
        assertFalse("Create must be disabled", create.parent.isEnabled)
        smoke.click("Cancel")
        smoke.node("Machines")
    }
}
