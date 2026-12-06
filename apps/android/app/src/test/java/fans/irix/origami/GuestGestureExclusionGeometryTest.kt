package fans.irix.origami

import androidx.compose.ui.geometry.Rect
import org.junit.Assert.assertEquals
import org.junit.Test

class GuestGestureExclusionGeometryTest {
    @Test fun narrowDetailOnlyExcludesTheDeviceEdgeItTouches() {
        val rects = guestScreenGestureExclusions(
            viewWidth = 1_000,
            viewHeight = 1_000,
            guestBounds = Rect(200f, 100f, 1_000f, 1_000f),
            leftGestureInset = 30,
            rightGestureInset = 40,
            maximumVerticalExtent = 200,
            fallbackEdgeWidth = 24,
        )

        assertEquals(listOf(GuestGestureExclusionRect(960, 800, 1_000, 1_000)), rects)
    }

    @Test fun missingGestureInsetsUseTheBoundedFallbackStrip() {
        val rects = guestScreenGestureExclusions(
            viewWidth = 1_000,
            viewHeight = 1_000,
            guestBounds = Rect(0f, 0f, 1_000f, 1_000f),
            leftGestureInset = 0,
            rightGestureInset = 0,
            maximumVerticalExtent = 200,
            fallbackEdgeWidth = 24,
        )

        assertEquals(
            listOf(
                GuestGestureExclusionRect(0, 800, 24, 1_000),
                GuestGestureExclusionRect(976, 800, 1_000, 1_000),
            ),
            rects,
        )
    }
}
