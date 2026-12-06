package fans.irix.origami

import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.origami_ffi.OrigamiPlatform
import uniffi.origami_ffi.origamiShortcutGroups

class AndroidKeyboardShortcutsCoreTest {
    @Test fun everyCoreAndroidShortcutHasANativeKeyboardRepresentation() {
        val catalog = androidShortcutCatalog(origamiShortcutGroups(OrigamiPlatform.ANDROID))

        assertTrue(catalog.unsupported.toString(), catalog.unsupported.isEmpty())
        assertTrue(androidKeyboardShortcutGroups().isNotEmpty())
    }
}
