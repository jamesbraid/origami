package fans.irix.origami

import android.animation.ValueAnimator
import androidx.activity.BackEventCompat
import androidx.activity.compose.PredictiveBackHandler
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.collect
import kotlinx.coroutines.flow.map

internal class PredictiveLibraryPreview {
    var visible by mutableStateOf(false)
}

internal val LocalPredictiveLibraryPreview = staticCompositionLocalOf<PredictiveLibraryPreview?> { null }
internal val LocalPredictiveReturnsToLibrary = staticCompositionLocalOf { false }

internal data class PaneBackProgress(val fraction: Float, val fromRight: Boolean)

internal class PredictivePaneBackState {
    var fraction by mutableFloatStateOf(0f)
        private set
    var direction by mutableFloatStateOf(1f)
        private set

    fun progress(event: PaneBackProgress, animationsEnabled: Boolean) {
        fraction = if (animationsEnabled) event.fraction.coerceIn(0f, 1f) else 0f
        direction = if (event.fromRight) -1f else 1f
    }

    fun reset() { fraction = 0f }
}

internal suspend fun runPredictivePaneBack(
    events: Flow<PaneBackProgress>,
    state: PredictivePaneBackState,
    animationsEnabled: Boolean,
    onBack: () -> Unit,
) {
    try {
        events.collect { state.progress(it, animationsEnabled) }
    } finally {
        state.reset()
    }
    onBack()
}

@Composable
internal fun predictivePaneBack(previewLibrary: Boolean = false, onBack: () -> Unit): Modifier {
    val state = remember { PredictivePaneBackState() }
    val preview = LocalPredictiveLibraryPreview.current
    val currentBack by rememberUpdatedState(onBack)
    val currentPreview by rememberUpdatedState(previewLibrary)
    PredictiveBackHandler { events ->
        val animationsEnabled = ValueAnimator.areAnimatorsEnabled()
        try {
            runPredictivePaneBack(events.map {
                preview?.visible = currentPreview && animationsEnabled && it.progress > 0f
                PaneBackProgress(it.progress, it.swipeEdge == BackEventCompat.EDGE_RIGHT)
            }, state, animationsEnabled) { currentBack() }
        } finally {
            preview?.visible = false
        }
    }
    return Modifier.graphicsLayer {
        translationX = size.width * 0.08f * state.fraction * state.direction
    }
}
