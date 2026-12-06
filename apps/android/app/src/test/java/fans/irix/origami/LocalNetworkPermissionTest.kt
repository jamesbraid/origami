package fans.irix.origami

import org.junit.Assert.assertEquals
import org.junit.Test

class LocalNetworkPermissionTest {
    @Test fun localNetworkAccessFollowsThePlatformGrantOnlyOnApi37() {
        assertEquals(true, localNetworkAvailable(36, false))
        assertEquals(false, localNetworkAvailable(37, false))
        assertEquals(true, localNetworkAvailable(37, true))
    }
    @Test fun firstSharedStartExplainsLocalNetworkAccess() {
        assertEquals(true, shouldExplainLocalNetwork(37, "user", false, false))
        assertEquals(false, shouldExplainLocalNetwork(36, "user", false, false))
        assertEquals(false, shouldExplainLocalNetwork(37, "private", false, false))
        assertEquals(false, shouldExplainLocalNetwork(37, "none", false, false))
        assertEquals(false, shouldExplainLocalNetwork(37, "user", true, false))
        assertEquals(false, shouldExplainLocalNetwork(37, "user", false, true))
    }
    @Test fun permissionResultWaitsForReloadAndRejectsStaleOrBlockedStarts() {
        assertEquals(PendingNetworkStart.WAIT, localNetworkResumeDecision("a", "a", true, false, false, false))
        assertEquals(PendingNetworkStart.WAIT, localNetworkResumeDecision("a", "a", false, true, false, false))
        assertEquals(PendingNetworkStart.CANCEL, localNetworkResumeDecision("a", "b", false, true, true, true))
        assertEquals(PendingNetworkStart.CANCEL, localNetworkResumeDecision("a", "a", false, false, true, false))
        assertEquals(PendingNetworkStart.CANCEL, localNetworkResumeDecision("a", "a", false, true, true, false))
        assertEquals(PendingNetworkStart.START, localNetworkResumeDecision("a", "a", false, true, true, true))
    }
}
