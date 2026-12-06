package fans.irix.origami

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class MediaSetupTest {
    @Test fun creationRequiresSupportedMachineAndBothSelectedFiles() {
        assertFalse(setupCanCreate(false, "indy", true, true, false))
        assertFalse(setupCanCreate(true, " ", true, true, false))
        assertFalse(setupCanCreate(true, "indy", false, true, false))
        assertFalse(setupCanCreate(true, "indy", true, false, false))
        assertFalse(setupCanCreate(true, "indy", true, true, true))
        assertTrue(setupCanCreate(true, "indy", true, true, false))
    }
    @Test fun readyDiskRequiresPromOnlyForIris() {
        assertTrue(requiresLocalProm("iris"))
        assertFalse(requiresLocalProm("qemu"))
    }
    @Test fun selectedMediaNameDoesNotShowProviderPath() {
        org.junit.Assert.assertEquals("ip24prom.bin", setupMediaName(null, "primary:Download/Origami/ip24prom.bin", "ROM selected"))
        org.junit.Assert.assertEquals("disk.chd", setupMediaName("disk.chd", "opaque:42", "Disk selected"))
        org.junit.Assert.assertEquals("ROM selected", setupMediaName(null, "", "ROM selected"))
    }
    @Test fun selectedMediaNameHidesOpaqueDocumentIdsWhileNameLoads() {
        org.junit.Assert.assertEquals("ROM selected", setupMediaName(null, "msf:20", "ROM selected"))
        org.junit.Assert.assertEquals("Disk selected", setupMediaName(" ", "20", "Disk selected"))
        org.junit.Assert.assertEquals("octane-prom.bin", setupMediaName("octane-prom.bin", "msf:20", "ROM selected"))
        org.junit.Assert.assertEquals("octane-prom.bin", setupMediaName(null, "raw:/Download/octane-prom.bin", "ROM selected"))
        org.junit.Assert.assertEquals("msf:20", setupMediaName("msf:20", "42", "ROM selected"))
    }
}
