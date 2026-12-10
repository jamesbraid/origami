package fans.irix.origami

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.origami_ffi.OrigamiNetworkMode

class NetworkSettingsTest {
    @Test fun unsupportedNetworkModeIsAProblemRatherThanKotlinCopy() {
        val state = NetworkSettings()
        val request = state.load("one")
        state.complete(request, OrigamiNetworkMode.TAP)
        assertEquals(NetworkProblem.InvalidMode, state.forMachine("one")?.error)
    }

    @Test fun loadingAndSavingBlockStartUntilPersisted() {
        val state = NetworkSettings()
        val load = state.load("one")
        assertFalse(state.canStart("one"))
        state.complete(load, OrigamiNetworkMode.NONE)
        assertTrue(state.canStart("one"))
        val save = requireNotNull(state.save("one"))
        assertFalse(state.canStart("one"))
        state.complete(save, OrigamiNetworkMode.USER)
        assertTrue(state.canStart("one"))
        assertEquals(OrigamiNetworkMode.USER, state.forMachine("one")?.mode)
    }

    @Test fun failuresAndStaleResultsNeverEnableStart() {
        val state = NetworkSettings()
        val old = state.load("one")
        val current = state.load("two")
        state.complete(old, OrigamiNetworkMode.USER)
        assertFalse(state.canStart("two"))
        state.fail(current, null)
        assertFalse(state.canStart("two"))
        assertEquals(NetworkProblem.Load, state.forMachine("two")?.error)
        val retry = state.load("two")
        state.complete(retry, OrigamiNetworkMode.NONE)
        assertTrue(state.canStart("two"))
        state.clear()
        assertNull(state.forMachine("two"))
        state.complete(retry, OrigamiNetworkMode.USER)
        assertFalse(state.canStart("two"))
    }

    @Test fun staleSameMachineFailureDoesNotReplaceCurrentNetworkLoad() {
        val state = NetworkSettings()
        val stale = state.load("one")
        val current = state.load("one")

        assertFalse(state.fail(stale, "Old network lookup failed."))
        assertTrue(requireNotNull(state.forMachine("one")).pending)
        assertTrue(state.fail(current, "Current network lookup failed."))
        assertEquals(NetworkProblem.Core("Current network lookup failed."), state.forMachine("one")?.error)
    }

    @Test fun genericSaveFailureUsesSaveProblem() {
        val state = NetworkSettings()
        state.complete(state.load("one"), OrigamiNetworkMode.NONE)
        val save = requireNotNull(state.save("one"))
        assertTrue(state.fail(save, null))
        assertEquals(NetworkProblem.Save, state.forMachine("one")?.error)
    }

    @Test fun unsupportedMachineCannotStartWithOutboundMode() {
        val state = NetworkSettings()
        val request = state.load("one")
        state.complete(request, OrigamiNetworkMode.USER, outboundAvailable = false)
        assertFalse(state.canStart("one"))
        assertFalse(requireNotNull(state.forMachine("one")).outboundAvailable)
        assertEquals(NetworkProblem.OutboundUnavailable, state.forMachine("one")?.error)
    }

    @Test fun persistedPrivateModeWaitsForBackendEnablement() {
        val state = NetworkSettings()
        val request = state.load("one")
        state.complete(request, OrigamiNetworkMode.PRIVATE)
        assertFalse(state.canStart("one"))
        assertTrue(state.canStart("one", privateNetworkEnabled = true))
    }

    @Test fun unsupportedPersistedModesRequireAnExplicitChoice() {
        val state = NetworkSettings()
        val request = state.load("one")
        state.complete(request, OrigamiNetworkMode.TAP)
        assertFalse(state.canStart("one"))
        assertEquals(NetworkProblem.InvalidMode, state.forMachine("one")?.error)
        assertTrue(state.save("one") != null)
    }
}
