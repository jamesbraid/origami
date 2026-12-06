package fans.irix.origami

import android.view.KeyEvent
import android.view.MotionEvent
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.origami_ffi.OrigamiKey
import uniffi.origami_ffi.OrigamiPointer
import uniffi.origami_ffi.OrigamiPointerButton

class GuestInputTest {
    @Test fun hardwarePositionWinsOverHostLayoutAndVirtualKeysUseLogicalCode() {
        val mapper: (UInt) -> OrigamiKey? = { if (it == 21u) OrigamiKey.Y else null }
        assertEquals(OrigamiKey.Y, guestKeyForEvent(KeyEvent.KEYCODE_Z, 21, false, mapper))
        assertEquals(OrigamiKey.Z, guestKeyForEvent(KeyEvent.KEYCODE_Z, 0, false, mapper))
        assertEquals(OrigamiKey.Z, guestKeyForEvent(KeyEvent.KEYCODE_Z, 21, true, mapper))
        assertEquals(null, guestKeyForEvent(KeyEvent.KEYCODE_Z, 999, false, mapper))
    }

    @Test fun capturePolicyKeepsOldTouchpadsInAbsoluteFollowMode() {
        assertFalse(canCapturePointer(AndroidMouseMode.FOLLOW, isTouchpad = false, sdk = 37))
        assertTrue(canCapturePointer(AndroidMouseMode.CAPTURE_ON_CLICK, isTouchpad = false, sdk = 30))
        assertFalse(canCapturePointer(AndroidMouseMode.CAPTURE_ON_CLICK, isTouchpad = true, sdk = 36))
        assertTrue(canCapturePointer(AndroidMouseMode.CAPTURE_ON_CLICK, isTouchpad = true, sdk = 37))
    }

    @Test fun ctrlAltReleaseConsumesOnlyTheCompletionAndMatchingRelease() {
        val chord = GuestMouseReleaseChord()
        assertFalse(chord.handle(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_CTRL_LEFT, 0, captured = false))
        assertFalse(chord.handle(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_CTRL_LEFT, 0, captured = true))
        assertFalse(chord.shouldRelease)
        assertTrue(chord.handle(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_ALT_LEFT, 0, captured = true))
        assertTrue(chord.shouldRelease)
        assertFalse(chord.handle(KeyEvent.ACTION_UP, KeyEvent.KEYCODE_ALT_LEFT, 0, captured = false))
        assertTrue(chord.consumeMatchingRelease(KeyEvent.ACTION_UP, KeyEvent.KEYCODE_ALT_LEFT))
        assertFalse(chord.handle(KeyEvent.ACTION_UP, KeyEvent.KEYCODE_CTRL_LEFT, 0, captured = false))
        assertFalse(chord.handle(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_CTRL_LEFT, 0, captured = false))
    }

    @Test fun capturedCtrlCModifiersStillReachTheGuest() {
        val chord = GuestMouseReleaseChord()
        assertFalse(chord.handle(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_CTRL_LEFT, 0, captured = true))
        assertFalse(chord.handle(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_C, 0, captured = true))
        assertFalse(chord.handle(KeyEvent.ACTION_UP, KeyEvent.KEYCODE_C, 0, captured = true))
        assertFalse(chord.handle(KeyEvent.ACTION_UP, KeyEvent.KEYCODE_CTRL_LEFT, 0, captured = true))
        assertFalse(chord.shouldRelease)
    }

    @Test fun directTouchMapsTheLetterboxedPictureAndRejectsMargins() {
        assertEquals(null, guestTouchPosition(0f, 99f, 400, 400, 400, 200))
        assertEquals(200 to 100, guestTouchPosition(200f, 200f, 400, 400, 400, 200))
    }

    @Test fun oneFingerTouchMovesRelativePointerAndClicksLeft() {
        val touch = GuestTouchGestures(touchSlop = 8f, scrollFactor = 10f)

        assertEquals(emptyList<GuestInputCommand>(), touch.down(20f, 30f))
        assertEquals(listOf(pointer(OrigamiPointer.Move(12, -5))), touch.move(32f, 25f))
        assertEquals(emptyList<GuestInputCommand>(), touch.up())
    }

    @Test fun longPressHoldsLeftUntilRelease() {
        val touch = GuestTouchGestures(touchSlop = 8f, scrollFactor = 10f)
        touch.down(10f, 12f)
        assertEquals(listOf(pointer(OrigamiPointer.Button(OrigamiPointerButton.LEFT, true))), touch.longPress())
        assertEquals(listOf(pointer(OrigamiPointer.Move(4, 0))), touch.move(14f, 12f))
        assertEquals(listOf(pointer(OrigamiPointer.Button(OrigamiPointerButton.LEFT, false))), touch.up())
    }

    @Test fun trackpadTapClicks() {
        val touch = GuestTouchGestures(touchSlop = 8f, scrollFactor = 10f)
        touch.down(0f, 0f)
        assertEquals(listOf(pointer(OrigamiPointer.Button(OrigamiPointerButton.LEFT, true)), pointer(OrigamiPointer.Button(OrigamiPointerButton.LEFT, false))), touch.up())
    }

    @Test fun twoFingerVerticalDragProducesWheelNotPointerMovement() {
        val touch = GuestTouchGestures(touchSlop = 8f, scrollFactor = 10f)

        touch.down(10f, 40f)
        assertEquals(emptyList<GuestInputCommand>(), touch.secondFingerDown(40f, 40f))
        assertEquals(listOf(pointer(OrigamiPointer.Wheel(2))), touch.twoFingerMove(20f))
        touch.secondFingerUp()
        assertEquals(emptyList<GuestInputCommand>(), touch.up())
    }

    @Test fun pictureGestureSuppressesTheGuestRightClick() {
        val touch = GuestTouchGestures(8f, 10f)
        touch.down(10f, 20f)
        touch.secondFingerDown(20f, 20f)
        touch.consumeMultiGesture()
        assertEquals(emptyList<GuestInputCommand>(), touch.secondFingerUp())
        assertEquals(emptyList<GuestInputCommand>(), touch.up())
    }

    @Test fun twoFingerTapClicksRight() {
        val touch = GuestTouchGestures(touchSlop = 8f, scrollFactor = 10f)
        touch.down(10f, 20f)
        touch.secondFingerDown(20f, 20f)
        assertEquals(listOf(pointer(OrigamiPointer.Button(OrigamiPointerButton.RIGHT, true)), pointer(OrigamiPointer.Button(OrigamiPointerButton.RIGHT, false))), touch.secondFingerUp())
        assertEquals(emptyList<GuestInputCommand>(), touch.up())
    }

    @Test fun fastMovementAcceleratesAndTapDragHoldsLeft() {
        val touch = GuestTouchGestures(8f, 10f, density = 1f)
        touch.down(0f, 0f, 1000)
        touch.up(1010)
        assertEquals(emptyList<GuestInputCommand>(), touch.down(0f, 0f, 1100))
        assertEquals(listOf(pointer(OrigamiPointer.Button(OrigamiPointerButton.LEFT, true)), pointer(OrigamiPointer.Move(60, 0))), touch.move(20f, 0f, 1110))
        assertEquals(listOf(pointer(OrigamiPointer.Button(OrigamiPointerButton.LEFT, false))), touch.up(1120))
    }

    @Test fun threeFingerTapClicksMiddle() {
        val touch = GuestTouchGestures(8f, 10f)
        touch.down(0f, 0f)
        touch.secondFingerDown(0f, 0f)
        touch.thirdFingerDown()
        assertEquals(emptyList<GuestInputCommand>(), touch.secondFingerUp())
        assertEquals(listOf(pointer(OrigamiPointer.Button(OrigamiPointerButton.MIDDLE, true)), pointer(OrigamiPointer.Button(OrigamiPointerButton.MIDDLE, false))), touch.up())
    }

    @Test fun twoFingerJitterDoesNotScrollBeforeRightClick() {
        val touch = GuestTouchGestures(8f, 10f)
        touch.down(0f, 0f)
        touch.secondFingerDown(0f, 0f)
        assertEquals(emptyList<GuestInputCommand>(), touch.twoFingerMove(3f))
        assertEquals(emptyList<GuestInputCommand>(), touch.twoFingerMove(6f))
        assertEquals(listOf(pointer(OrigamiPointer.Button(OrigamiPointerButton.RIGHT, true)), pointer(OrigamiPointer.Button(OrigamiPointerButton.RIGHT, false))), touch.secondFingerUp())
    }

    @Test fun touchExplorationCancellationReleasesOnlyTheHeldPointerButton() {
        val touch = GuestTouchGestures(8f, 10f)
        touch.down(0f, 0f)
        touch.longPress()
        assertEquals(listOf(pointer(OrigamiPointer.Button(OrigamiPointerButton.LEFT, false))), touch.cancelPointer())
        assertEquals(emptyList<GuestInputCommand>(), touch.up())
    }

    @Test fun touchCancellationReleasesAnyGuestButtons() {
        val touch = GuestTouchGestures(touchSlop = 8f, scrollFactor = 10f)

        touch.down(0f, 0f)

        assertEquals(listOf(GuestInputCommand.ReleaseAll), touch.cancel())
        assertEquals(emptyList<GuestInputCommand>(), touch.up())
    }

    @Test fun releasingVirtualControlPreservesHeldPhysicalControl() {
        val events = mutableListOf<Pair<OrigamiKey, Boolean>>()
        val input = GuestInputController(object : GuestInputTarget {
            override fun sendKey(key: OrigamiKey, down: Boolean) { events += key to down }
            override fun sendPointer(event: OrigamiPointer) = Unit
            override fun releaseAllKeys() = Unit
        })
        input.key(KeyEvent.KEYCODE_CTRL_LEFT, true)
        input.virtualKey(KeyEvent.KEYCODE_CTRL_LEFT, true)
        input.virtualKey(KeyEvent.KEYCODE_CTRL_LEFT, false)
        assertEquals(listOf(OrigamiKey.CONTROL_LEFT to true), events)
        input.key(KeyEvent.KEYCODE_CTRL_LEFT, false)
        assertEquals(listOf(OrigamiKey.CONTROL_LEFT to true, OrigamiKey.CONTROL_LEFT to false), events)
    }

    @Test fun physicalControlPressKeepsAnAlreadyLatchedVirtualControlHeld() {
        val events = mutableListOf<Pair<OrigamiKey, Boolean>>()
        val input = GuestInputController(object : GuestInputTarget {
            override fun sendKey(key: OrigamiKey, down: Boolean) { events += key to down }
            override fun sendPointer(event: OrigamiPointer) = Unit
            override fun releaseAllKeys() = Unit
        })
        input.virtualKey(KeyEvent.KEYCODE_CTRL_LEFT, true)
        input.key(KeyEvent.KEYCODE_CTRL_LEFT, true)
        input.virtualKey(KeyEvent.KEYCODE_CTRL_LEFT, false)
        assertEquals(listOf(OrigamiKey.CONTROL_LEFT to true), events)
        input.key(KeyEvent.KEYCODE_CTRL_LEFT, false)
        assertEquals(listOf(OrigamiKey.CONTROL_LEFT to true, OrigamiKey.CONTROL_LEFT to false), events)
    }

    @Test fun reassertAfterTextPreservesPhysicalAndVirtualKeysWithoutDuplicateControl() {
        val events = mutableListOf<Pair<OrigamiKey, Boolean>>()
        val input = GuestInputController(object : GuestInputTarget {
            override fun sendKey(key: OrigamiKey, down: Boolean) { events += key to down }
            override fun sendPointer(event: OrigamiPointer) = Unit
            override fun releaseAllKeys() = Unit
        })
        input.key(KeyEvent.KEYCODE_CTRL_LEFT, true)
        input.virtualKey(KeyEvent.KEYCODE_CTRL_LEFT, true)
        input.virtualKey(KeyEvent.KEYCODE_SHIFT_LEFT, true)
        events.clear()
        input.reassertKeys()
        assertEquals(setOf(OrigamiKey.CONTROL_LEFT to true, OrigamiKey.SHIFT_LEFT to true), events.toSet())
        assertEquals(2, events.size)
    }

    @Test fun releasingOneKeyboardDoesNotReleaseAnotherKeyboardsControl() {
        val events = mutableListOf<Pair<OrigamiKey, Boolean>>()
        val input = GuestInputController(object : GuestInputTarget {
            override fun sendKey(key: OrigamiKey, down: Boolean) { events += key to down }
            override fun sendPointer(event: OrigamiPointer) = Unit
            override fun releaseAllKeys() = Unit
        })
        input.physicalKey(OrigamiKey.CONTROL_LEFT, true, 1)
        input.physicalKey(OrigamiKey.CONTROL_LEFT, true, 2)
        input.physicalKey(OrigamiKey.CONTROL_LEFT, false, 1)
        assertEquals(listOf(OrigamiKey.CONTROL_LEFT to true), events)
        input.physicalKey(OrigamiKey.CONTROL_LEFT, false, 2)
        assertEquals(listOf(OrigamiKey.CONTROL_LEFT to true, OrigamiKey.CONTROL_LEFT to false), events)
    }

    @Test fun tapKeySendsOrderedPressAndReleaseAndRejectsUnknownKeys() {
        val events = mutableListOf<Pair<OrigamiKey, Boolean>>()
        val input = GuestInputController(object : GuestInputTarget {
            override fun sendKey(key: OrigamiKey, down: Boolean) { events += key to down }
            override fun sendPointer(event: OrigamiPointer) = Unit
            override fun releaseAllKeys() = Unit
        })

        assertFalse(input.tapKey(KeyEvent.KEYCODE_UNKNOWN))
        assertTrue(input.tapKey(KeyEvent.KEYCODE_ESCAPE))

        assertEquals(
            listOf(OrigamiKey.ESCAPE to true, OrigamiKey.ESCAPE to false),
            events,
        )
    }

    @Test fun capturedButtonSnapshotIsSafeToUseAfterMotionEventChanges() {
        val events = mutableListOf<OrigamiPointer>()
        val input = GuestInputController(object : GuestInputTarget {
            override fun sendKey(key: OrigamiKey, down: Boolean) = Unit
            override fun sendPointer(event: OrigamiPointer) { events += event }
            override fun releaseAllKeys() = Unit
        })
        var eventAction = MotionEvent.ACTION_BUTTON_PRESS
        val snapshot = guestPointerButton(eventAction, MotionEvent.BUTTON_PRIMARY)
        eventAction = MotionEvent.ACTION_BUTTON_RELEASE
        val delayedDispatch = { input.pointer(requireNotNull(snapshot)) }

        delayedDispatch()

        assertEquals(
            listOf(OrigamiPointer.Button(OrigamiPointerButton.LEFT, true)),
            events,
        )
    }

    @Test fun mapsAndroidKeysToPhysicalGuestPositionsAndIgnoresUnknownKeys() {
        val events = mutableListOf<Pair<OrigamiKey, Boolean>>()
        val input = GuestInputController(object : GuestInputTarget {
            override fun sendKey(key: OrigamiKey, down: Boolean) { events += key to down }
            override fun sendPointer(event: OrigamiPointer) = Unit
            override fun releaseAllKeys() = Unit
        })

        assertTrue(input.key(KeyEvent.KEYCODE_A, true))
        assertTrue(input.key(KeyEvent.KEYCODE_A, false))
        assertTrue(input.key(KeyEvent.KEYCODE_Z, true))
        assertTrue(input.key(KeyEvent.KEYCODE_0, true))
        assertTrue(input.key(KeyEvent.KEYCODE_9, true))
        assertTrue(input.key(KeyEvent.KEYCODE_F1, true))
        assertTrue(input.key(KeyEvent.KEYCODE_F12, true))
        assertTrue(input.key(KeyEvent.KEYCODE_CTRL_LEFT, true))
        assertTrue(input.key(KeyEvent.KEYCODE_LEFT_BRACKET, true))
        assertFalse(input.key(KeyEvent.KEYCODE_UNKNOWN, true))

        assertEquals(
            listOf(
                OrigamiKey.A to true,
                OrigamiKey.A to false,
                OrigamiKey.Z to true,
                OrigamiKey.DIGIT0 to true,
                OrigamiKey.DIGIT9 to true,
                OrigamiKey.F1 to true,
                OrigamiKey.F12 to true,
                OrigamiKey.CONTROL_LEFT to true,
                OrigamiKey.BRACKET_LEFT to true,
            ),
            events,
        )
    }

    @Test fun emitsRelativePointerButtonsWheelAndReleaseAll() {
        val events = mutableListOf<OrigamiPointer>()
        var releases = 0
        val input = GuestInputController(object : GuestInputTarget {
            override fun sendKey(key: OrigamiKey, down: Boolean) = Unit
            override fun sendPointer(event: OrigamiPointer) { events += event }
            override fun releaseAllKeys() { releases++ }
        })

        input.move(7, -3)
        input.button(OrigamiPointerButton.LEFT, true)
        input.wheel(-1)
        input.releaseAll()

        assertEquals(
            listOf(
                OrigamiPointer.Move(7, -3),
                OrigamiPointer.Button(OrigamiPointerButton.LEFT, true),
                OrigamiPointer.Wheel(-1),
            ),
            events,
        )
        assertEquals(1, releases)
    }

    private fun pointer(event: OrigamiPointer) = GuestInputCommand.Pointer(event)
}
