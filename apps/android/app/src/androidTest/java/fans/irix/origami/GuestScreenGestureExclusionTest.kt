package fans.irix.origami

import android.view.View
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.unit.dp
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import uniffi.origami_ffi.NoHandle
import uniffi.origami_ffi.OrigamiMachine
import kotlin.math.roundToInt

class GuestScreenGestureExclusionTest {
    @get:Rule val compose = createComposeRule()

    @Test fun exclusionsUseTheActualViewAndRestorePreviousRectsWhenTheScreenLeaves() {
        val showingGuest = mutableStateOf(false)
        var hostView: View? = null
        var previous: List<android.graphics.Rect>? = null
        compose.setContent {
            val view = LocalView.current
            SideEffect { hostView = view }
            OrigamiTheme {
                if (showingGuest.value) {
                    GuestScreen(
                        input = GuestInput(OrigamiMachine(NoHandle)),
                        pointerMode = AndroidTouchMode.TRACKPAD,
                        onPointerModeChange = {},
                        guestWidth = 640,
                        guestHeight = 480,
                        fullScreen = false,
                        onFullScreenChange = {},
                        onBack = {},
                        onConsole = {},
                        onPower = {},
                        onKeyboard = {},
                    ) { modifier -> Box(modifier) }
                } else Box(Modifier.fillMaxSize())
            }
        }

        compose.runOnIdle {
            val view = requireNotNull(hostView)
            previous = view.systemGestureExclusionRects.toList()
            showingGuest.value = true
        }
        compose.waitForIdle()
        compose.runOnIdle {
            val view = requireNotNull(hostView)
            val rects = view.systemGestureExclusionRects.drop(requireNotNull(previous).size)
            val insets = ViewCompat.getRootWindowInsets(view)?.getInsets(WindowInsetsCompat.Type.systemGestures())
            val density = view.resources.displayMetrics.density
            val fallbackWidth = (24.dp.value * density).roundToInt()
            val maximumHeight = (200.dp.value * density).roundToInt()
            val leftWidth = insets?.left?.takeIf { it > 0 } ?: fallbackWidth
            val rightWidth = insets?.right?.takeIf { it > 0 } ?: fallbackWidth

            assertEquals(2, rects.size)
            val left = rects.single { it.left == 0 }
            val right = rects.single { it.right == view.width }
            assertTrue(left.width() in 1..leftWidth)
            assertTrue(right.width() in 1..rightWidth)
            assertTrue(left.height() in 1..maximumHeight)
            assertTrue(right.height() in 1..maximumHeight)
            assertEquals(view.height, left.bottom)
            assertEquals(view.height, right.bottom)
            assertTrue(left.top >= view.height - maximumHeight)
            assertTrue(right.top >= view.height - maximumHeight)
        }

        compose.runOnIdle { showingGuest.value = false }
        compose.waitForIdle()
        compose.runOnIdle { assertEquals(previous, requireNotNull(hostView).systemGestureExclusionRects) }
    }
}
