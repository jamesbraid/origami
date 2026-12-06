package fans.irix.origami

import org.junit.Assert.assertEquals
import org.junit.Test

class AndroidIdentityDraftTest {
    @Test fun automaticIdentityLeavesAllocationToCore() {
        assertEquals("" to null, AndroidIdentityDraft().previewInput())
    }

    @Test fun manualIdentityPassesUnparsedValuesToCore() {
        val draft = AndroidIdentityDraft(
            mode = AndroidIdentityMode.MANUAL,
            id = " 007 ",
            addressMode = AndroidAddressMode.CUSTOM,
            address = "not parsed here",
        )
        assertEquals(" 007 " to "not parsed here", draft.previewInput())
    }

    @Test fun manualIdentityCanRequestAnAddressDerivedFromItsId() {
        val draft = AndroidIdentityDraft(mode = AndroidIdentityMode.MANUAL, id = "7")
        assertEquals("7" to null, draft.previewInput())
    }
}
