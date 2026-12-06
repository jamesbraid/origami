package fans.irix.origami

import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executor
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class SurfaceRecoveryTest {
    @Test fun surfaceDestructionStopsWaitingForAStuckRenderThread() {
        assertFalse(awaitDetach(CountDownLatch(1), timeoutMs = 10))
        assertTrue(awaitDetach(CountDownLatch(1).also { it.countDown() }, timeoutMs = 10))
    }

    @Test fun repeatedInvalidationResumesOnTheNextDrawRequest() {
        val recovery = SurfaceRecovery()
        val calls = mutableListOf<String>()
        val results = ArrayDeque(listOf(true, true, false))
        val resize = { calls.add("resize"); true }
        val present = { calls.add("present"); results.removeFirst() }

        recovery.draw(resize, present)
        assertEquals(listOf("present", "resize", "present"), calls)

        calls.clear()
        recovery.draw(resize, present)
        assertEquals(listOf("resize", "present"), calls)
        calls.clear()
        recovery.draw({ error("completed surface should stay attached") }, { calls.add("present"); false })
        assertEquals(listOf("present"), calls)
    }

    @Test fun failedReattachDefersTheDrawUntilAnotherRequest() {
        val recovery = SurfaceRecovery()
        var presentations = 0
        recovery.draw({ false }) { presentations++; true }
        recovery.draw({ false }) { error("no surface to draw to") }
        assertEquals(1, presentations)
        recovery.draw({ true }) { presentations++; false }
        assertEquals(2, presentations)
    }
}

class PresentedPictureUpdatesTest {
    @Test fun delayedUiAppliesOnlyTheNewestCurrentPicture() {
        val queue = ArrayDeque<Runnable>()
        val drawn = mutableListOf<SurfaceUpdate>()
        var generation = 1
        val updates = PresentedPictureUpdates(Executor(queue::addLast), { it == generation }) { drawn.add(it) }

        repeat(4_000) { updates.presented(1, frame(1, it.toLong()).picture) }
        assertEquals(1, queue.size)
        assertTrue(drawn.isEmpty())
        queue.removeFirst().run()
        assertEquals(listOf(frame(1, 3_999)), drawn)

        updates.presented(1, frame(1, 4_001).picture)
        updates.invalidate()
        generation = 2
        updates.presented(1, frame(1, 4_002).picture)
        queue.removeFirst().run()
        assertEquals(listOf(frame(1, 3_999)), drawn)

        updates.presented(2, frame(2, 1).picture)
        updates.presented(2, frame(2, 2).picture)
        assertEquals(1, queue.size)
        queue.removeFirst().run()
        assertEquals(listOf(frame(1, 3_999), frame(2, 2)), drawn)
    }

    @Test fun invalidatingClearsPendingAndClosingCancelsLaterDraws() {
        val queue = ArrayDeque<Runnable>()
        val drawn = mutableListOf<SurfaceUpdate>()
        val updates = PresentedPictureUpdates(Executor(queue::addLast), { true }) { drawn.add(it) }
        updates.presented(1, frame(1, 1).picture)
        updates.invalidate()
        queue.removeFirst().run()
        assertTrue(drawn.isEmpty())

        val fit = SurfaceUpdate(2, null, hasPresented = true)
        updates.presented(2, null)
        queue.removeFirst().run()
        assertEquals(listOf(fit), drawn)
        updates.presented(2, frame(2, 2).picture)
        updates.close()
        queue.removeFirst().run()
        updates.presented(2, frame(2, 3).picture)
        assertEquals(listOf(fit), drawn)
        assertTrue(queue.isEmpty())
    }

    @Test fun recoveredDrawSupersedesTheQueuedError() {
        val queue = ArrayDeque<Runnable>()
        val shown = mutableListOf<SurfaceUpdate>()
        val updates = PresentedPictureUpdates(Executor(queue::addLast), { true }) { shown.add(it) }
        val first = frame(1, 1)
        val recovered = frame(1, 2)
        updates.presented(1, first.picture)
        repeat(4_000) { updates.failed(1, -1) }
        updates.presented(1, recovered.picture)
        assertEquals(1, queue.size)
        queue.removeFirst().run()
        assertEquals(listOf(recovered), shown)

        updates.failed(1, -1)
        queue.removeFirst().run()
        assertEquals(recovered.copy(error = -1), shown.last())
    }

    @Test fun rollbackUsesTheCompletedPictureWhileUiIsDelayed() {
        val queue = ArrayDeque<Runnable>()
        val shown = mutableListOf<SurfaceUpdate>()
        val updates = PresentedPictureUpdates(Executor(queue::addLast), { true }) { shown.add(it) }
        val initial = frame(1, 1)
        val completed = frame(1, 2)
        updates.presented(1, initial.picture)
        queue.removeFirst().run()
        updates.presented(1, completed.picture)
        assertEquals(listOf(initial), shown)
        assertEquals(completed.picture, updates.lastPicture(1))
        assertEquals(null, updates.lastPicture(2))
        queue.removeFirst().run()
        assertEquals(listOf(initial, completed), shown)
    }

    private fun frame(generation: Int, revision: Long) =
        SurfaceUpdate(generation, PictureUpdate(generation, revision, 1f, 0f, 0f, listOf(64, 64, 8, 8)), hasPresented = true)
}
