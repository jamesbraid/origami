package fans.irix.origami

import androidx.test.platform.app.InstrumentationRegistry
import java.io.File
import org.junit.After
import org.junit.Test
import uniffi.origami_ffi.OrigamiEmptyKind
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiEmptyState
import uniffi.origami_ffi.origamiUiString
import uniffi.origami_ffi.OrigamiLibraryLabel
import uniffi.origami_ffi.OrigamiSettingsLabel
import uniffi.origami_ffi.origamiLibraryLabel
import uniffi.origami_ffi.origamiSettingsLabel

class LibraryDestinationsSmokeTest {
    private val smoke = LibrarySmoke()

    @After fun close() = smoke.close()

    @Test fun emptyLibraryOpensPreferencesAndAbout() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val context = instrumentation.targetContext
        smoke.launch()
        smoke.node(origamiEmptyState(OrigamiEmptyKind.NO_MACHINES).title)
        val image = requireNotNull(instrumentation.uiAutomation.takeScreenshot()) { "Could not capture the library" }
        try {
            image.writePng(File(context.getExternalFilesDir(null), "live-empty-library.png"))
        } finally {
            image.recycle()
        }
        smoke.click(origamiLibraryLabel(OrigamiLibraryLabel.MORE_OPTIONS))
        smoke.click(origamiUiString(OrigamiUiString.PREFERENCES))
        smoke.node(origamiSettingsLabel(OrigamiSettingsLabel.IN_THE_BACKGROUND))
        smoke.click(origamiUiString(OrigamiUiString.BACK))
        smoke.node(origamiEmptyState(OrigamiEmptyKind.NO_MACHINES).title)
        smoke.click(origamiLibraryLabel(OrigamiLibraryLabel.MORE_OPTIONS))
        smoke.click(origamiUiString(OrigamiUiString.ABOUT_ORIGAMI))
        smoke.node(origamiUiString(OrigamiUiString.ABOUT_ORIGAMI))
        smoke.node(origamiUiString(OrigamiUiString.ACKNOWLEDGEMENTS))
        smoke.click(origamiUiString(if (smoke.expanded) OrigamiUiString.CLOSE else OrigamiUiString.BACK))
        smoke.node(origamiEmptyState(OrigamiEmptyKind.NO_MACHINES).title)
    }
}
