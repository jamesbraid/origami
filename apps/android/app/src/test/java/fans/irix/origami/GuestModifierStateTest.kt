package fans.irix.origami

import android.view.KeyEvent
import org.junit.Assert.assertEquals
import org.junit.Test

class GuestModifierStateTest {
    @Test fun modifierTapLocksOnSecondTapAndThirdTapReleases() {
        val state = GuestModifierState()
        assertEquals(GuestModifierState.State.LATCHED, state.tap("control", 100))
        assertEquals(GuestModifierState.State.LOCKED, state.tap("control", 300))
        assertEquals(GuestModifierState.State.OFF, state.tap("control", 500))
    }

    @Test fun latchedModifiersReleaseAfterTheNextKeyAndReleaseKeysClearsLocks() {
        val state = GuestModifierState()
        state.tap("shift", 100)
        assertEquals(listOf(KeyEvent.KEYCODE_SHIFT_LEFT), state.consume())
        assertEquals(GuestModifierState.State.OFF, state.state("shift"))
        state.tap("alt", 100)
        state.tap("alt", 200)
        state.clear()
        assertEquals(GuestModifierState.State.OFF, state.state("alt"))
    }

    @Test fun consumingALatchPreservesLockedModifiers() {
        val state = GuestModifierState()
        state.tap("control", 100)
        state.tap("alt", 100)
        state.tap("alt", 200)

        assertEquals(listOf(KeyEvent.KEYCODE_CTRL_LEFT), state.consume())
        assertEquals(GuestModifierState.State.OFF, state.state("control"))
        assertEquals(GuestModifierState.State.LOCKED, state.state("alt"))
        assertEquals(listOf(KeyEvent.KEYCODE_ALT_LEFT), state.releaseAll())
    }

    @Test fun resetInvalidatesAModifierPressAlreadyInProgress() {
        val state = GuestModifierState()
        val pressedAtGeneration = state.generation

        state.clear()

        assertEquals(null, state.tapAfterPress("control", 200, pressedAtGeneration))
        assertEquals(GuestModifierState.State.OFF, state.state("control"))
    }
}
