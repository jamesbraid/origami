package fans.irix.origami

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.flow.flowOf
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Test

class PredictivePaneBackTest {
    @Test fun cancelledGestureRestoresProgressWithoutNavigating() = runBlocking {
        val pane = PredictivePaneBackState()
        var navigations = 0
        val events = flow {
            emit(PaneBackProgress(0.6f, fromRight = false))
            assertEquals(0.6f, pane.fraction, 0f)
            assertEquals(1f, pane.direction, 0f)
            throw CancellationException("cancelled")
        }
        try {
            runPredictivePaneBack(events, pane, animationsEnabled = true) { navigations++ }
        } catch (_: CancellationException) {
        }
        assertEquals(0f, pane.fraction, 0f)
        assertEquals(0, navigations)
    }

    @Test fun completedGestureNavigatesOnceAndResetsProgress() = runBlocking {
        val pane = PredictivePaneBackState()
        var navigations = 0
        val events = flow {
            emit(PaneBackProgress(0.8f, fromRight = true))
            assertEquals(-1f, pane.direction, 0f)
        }
        runPredictivePaneBack(events, pane, animationsEnabled = true) { navigations++ }
        assertEquals(0f, pane.fraction, 0f)
        assertEquals(1, navigations)
    }

    @Test fun reducedMotionSuppressesProgressButKeepsBackAction() = runBlocking {
        val pane = PredictivePaneBackState()
        var navigations = 0
        val events = flow {
            emit(PaneBackProgress(0.75f, fromRight = false))
            assertEquals(0f, pane.fraction, 0f)
        }
        runPredictivePaneBack(events, pane, animationsEnabled = false) { navigations++ }
        assertEquals(1, navigations)
    }

    @Test fun legacyBackWithNoProgressStillNavigates() = runBlocking {
        var navigations = 0
        runPredictivePaneBack(flowOf(), PredictivePaneBackState(), animationsEnabled = true) { navigations++ }
        assertEquals(1, navigations)
    }
}
