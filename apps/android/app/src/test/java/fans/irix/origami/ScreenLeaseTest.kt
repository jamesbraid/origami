package fans.irix.origami

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ScreenLeaseTest {
    @Test fun replacementAndDelayedDrainReleaseOnlyAfterRetirement() {
        var releases = 0
        val lease = ScreenLease { releases++ }
        assertTrue(lease.attach())
        assertTrue(lease.attach())
        lease.detach()
        assertEquals(0, releases)
        lease.retire()
        assertFalse(lease.attach())
        assertEquals(0, releases)
        lease.detach()
        lease.retire()
        assertEquals(1, releases)
    }

    @Test fun unrenderedSessionReleasesOnce() {
        var releases = 0
        val lease = ScreenLease { releases++ }
        lease.retire()
        lease.retire()
        assertEquals(1, releases)
    }
    @Test fun replacementInputWaitsForOldRelease() {
        val handoff = ScreenInputHandoff
        val key = "same-machine"
        val old = Any()
        val replacement = Any()
        handoff.attach(key, old)
        assertTrue(handoff.accepts(key, old))
        handoff.attach(key, replacement)
        assertFalse(handoff.accepts(key, old))
        assertFalse(handoff.accepts(key, replacement))
        handoff.drained(key, old)
        assertTrue(handoff.accepts(key, replacement))
        handoff.drained(key, replacement)
        assertFalse(handoff.accepts(key, replacement))
    }
    @Test fun recreatedActivityWaitsForOldDrainAndOtherMachinesProceed() {
        val old = Any()
        val recreated = Any()
        val other = Any()
        ScreenInputHandoff.attach("recreated-machine", old)
        ScreenInputHandoff.attach("recreated-machine", recreated)
        ScreenInputHandoff.attach("other-machine", other)
        assertFalse(ScreenInputHandoff.accepts("recreated-machine", recreated))
        assertTrue(ScreenInputHandoff.accepts("other-machine", other))
        ScreenInputHandoff.drained("recreated-machine", old)
        assertTrue(ScreenInputHandoff.accepts("recreated-machine", recreated))
        ScreenInputHandoff.drained("recreated-machine", recreated)
        ScreenInputHandoff.drained("other-machine", other)
    }
}
