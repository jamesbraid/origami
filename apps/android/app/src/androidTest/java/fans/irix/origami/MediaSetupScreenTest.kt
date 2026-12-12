package fans.irix.origami

import org.junit.After
import org.junit.Assert.assertFalse
import org.junit.Test
import uniffi.origami_ffi.OrigamiTransferLabel
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiTransferLabel
import uniffi.origami_ffi.origamiUiString

class MediaSetupScreenTest {
    private val smoke = LibrarySmoke()

    @After fun close() = smoke.close()

    @Test fun libraryOffersMachineCreation() {
        smoke.launch()
        smoke.click(origamiUiString(OrigamiUiString.NEW_MACHINE))
        smoke.node(origamiUiString(OrigamiUiString.NEW_MACHINE))
        smoke.node(origamiTransferLabel(OrigamiTransferLabel.CHOOSE_DISK))
        smoke.assertRomChoice()
    }

    @Test fun setupRequiresBothFilesAndCanCancel() {
        smoke.launch()
        smoke.click(origamiUiString(OrigamiUiString.NEW_MACHINE))
        val create = smoke.node(origamiUiString(OrigamiUiString.CREATE))
        assertFalse("Create must be disabled", create.parent.isEnabled)
        smoke.click(origamiUiString(OrigamiUiString.CANCEL))
        smoke.node(origamiUiString(OrigamiUiString.MACHINES))
    }
}
