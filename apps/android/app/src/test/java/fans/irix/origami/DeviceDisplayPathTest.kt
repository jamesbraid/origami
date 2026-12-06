package fans.irix.origami

import org.junit.Assert.assertEquals
import org.junit.Test
import uniffi.origami_ffi.OrigamiDisplayCounters

class DeviceDisplayPathTest {
    @Test fun reportsOnlyObservedDisplayPaths() {
        assertEquals(DisplayPath.UNAVAILABLE, measuredDisplayPath(null))
        assertEquals(DisplayPath.UNAVAILABLE, measuredDisplayPath(OrigamiDisplayCounters(0uL, 0uL, 0uL, 0uL)))
        assertEquals(DisplayPath.IMPORT, measuredDisplayPath(OrigamiDisplayCounters(3uL, 768uL, 768uL, 0uL)))
        assertEquals(DisplayPath.COPY, measuredDisplayPath(OrigamiDisplayCounters(3uL, 768uL, 0uL, 3072uL)))
        assertEquals(DisplayPath.IMPORT_AND_COPY,
            measuredDisplayPath(OrigamiDisplayCounters(3uL, 768uL, 512uL, 1024uL)))
    }
}
