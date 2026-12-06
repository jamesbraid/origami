package fans.irix.origami

import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.unit.IntSize
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import uniffi.origami_ffi.OrigamiTerminalKey
import uniffi.origami_ffi.OrigamiTerminalCell
import uniffi.origami_ffi.OrigamiTerminalColour

class SerialConsoleTest {
    @Test fun selectionCopiesGridCellsAcrossRowsInEitherDirection() {
        fun cell(text: String = "", wide: Boolean = false, continuation: Boolean = false) = OrigamiTerminalCell(
            text, OrigamiTerminalColour.Default, OrigamiTerminalColour.Default,
            false, false, false, false, false, wide, continuation,
        )
        val rows = listOf(
            listOf(cell("a"), cell(), cell("界", wide = true), cell(continuation = true)),
            listOf(cell("e\u0301"), cell("z"), cell(), cell()),
        )
        val first = SerialCell(0, 1)
        val last = SerialCell(1, 1)
        assertEquals(" 界\ne\u0301z", serialSelectionText(rows, first, last))
        assertEquals(" 界\ne\u0301z", serialSelectionText(rows, last, first))
        assertEquals("界", serialSelectionText(rows, SerialCell(0, 3), SerialCell(0, 3)))
        assertEquals("界", serialSelectionText(rows, SerialCell(0, 2), SerialCell(0, 2)))
    }

    @Test fun selectionHandleTouchTargetsStayInsideTheViewportAtItsEdges() {
        assertEquals(Offset(0f, 0f), serialHandleTouchOrigin(Offset.Zero, 48f, IntSize(100, 100)))
        assertEquals(Offset(52f, 52f), serialHandleTouchOrigin(Offset(100f, 100f), 48f, IntSize(100, 100)))
    }

    @Test fun overlappingHandleTargetsChooseTheNearestEndpointAtColumnZero() {
        fun cell(text: String) = OrigamiTerminalCell(text, OrigamiTerminalColour.Default, OrigamiTerminalColour.Default,
            false, false, false, false, false, false, false)
        val rows = listOf(listOf(cell("a"), cell("b")))
        val selection = SerialSelection(rows, SerialCell(0, 0), SerialCell(0, 0))
        assertEquals(true, serialSelectionHandleAtPoint(selection, Offset(0f, 10f), 10f, 20f, 48f, IntSize(100, 100))?.isStart)
        assertEquals(false, serialSelectionHandleAtPoint(selection, Offset(10f, 10f), 10f, 20f, 48f, IntSize(100, 100))?.isStart)
    }

    @Test fun selectionHandlesFollowWideAndCombiningGlyphBoundariesInEitherDirection() {
        fun cell(text: String = "", wide: Boolean = false, continuation: Boolean = false) = OrigamiTerminalCell(
            text, OrigamiTerminalColour.Default, OrigamiTerminalColour.Default,
            false, false, false, false, false, wide, continuation,
        )
        val rows = listOf(listOf(cell("a"), cell("界", wide = true), cell(continuation = true), cell("e\u0301"), cell("z")))
        val forward = SerialSelection(rows, SerialCell(0, 1), SerialCell(0, 3))
        assertEquals(
            listOf(SerialSelectionHandle(true, Offset(10f, 20f)), SerialSelectionHandle(false, Offset(40f, 20f))),
            serialSelectionHandleAnchors(forward, 10f, 20f),
        )
        val reversed = SerialSelection(rows, SerialCell(0, 3), SerialCell(0, 1))
        assertEquals(
            listOf(SerialSelectionHandle(false, Offset(10f, 20f)), SerialSelectionHandle(true, Offset(40f, 20f))),
            serialSelectionHandleAnchors(reversed, 10f, 20f),
        )
        val crossed = serialMoveSelectionHandle(forward.copy(end = SerialCell(0, 3)), true, SerialCell(0, 4))
        assertEquals(
            listOf(SerialSelectionHandle(false, Offset(30f, 20f)), SerialSelectionHandle(true, Offset(50f, 20f))),
            serialSelectionHandleAnchors(crossed, 10f, 20f),
        )
        assertEquals(SerialCell(0, 1), serialCellAt(Offset(29f, 5f), rows, 10f, 20f))
        assertEquals(SerialCell(0, 3), serialCellAt(Offset(32f, 5f), rows, 10f, 20f))
        assertEquals(SerialCell(0, 1), serialCellAt(serialSelectionHandleReferencePoint(forward, SerialSelectionHandle(true, Offset.Zero), 10f, 20f), rows, 10f, 20f))
        assertEquals(SerialCell(0, 3), serialCellAt(serialSelectionHandleReferencePoint(forward, SerialSelectionHandle(false, Offset.Zero), 10f, 20f), rows, 10f, 20f))
        val continuation = SerialSelection(rows, SerialCell(0, 2), SerialCell(0, 2))
        assertEquals(
            listOf(SerialSelectionHandle(true, Offset(10f, 20f)), SerialSelectionHandle(false, Offset(30f, 20f))),
            serialSelectionHandleAnchors(continuation, 10f, 20f),
        )
    }

    @Test fun movingSelectionHandleKeepsTheOtherEndpointAndPreservesDirection() {
        val rows = emptyList<List<OrigamiTerminalCell>>()
        val selection = SerialSelection(rows, SerialCell(2, 7), SerialCell(2, 3))
        assertEquals(SerialSelection(rows, SerialCell(2, 5), SerialCell(2, 3)), serialMoveSelectionHandle(selection, true, SerialCell(2, 5)))
        assertEquals(SerialSelection(rows, SerialCell(2, 7), SerialCell(2, 6)), serialMoveSelectionHandle(selection, false, SerialCell(2, 6)))
    }

    @Test fun accessibleHandleMovementSkipsWideContinuationsAndCrossesRows() {
        fun cell(text: String = "", wide: Boolean = false, continuation: Boolean = false) = OrigamiTerminalCell(
            text, OrigamiTerminalColour.Default, OrigamiTerminalColour.Default,
            false, false, false, false, false, wide, continuation,
        )
        val rows = listOf(listOf(cell("界", wide = true), cell(continuation = true), cell("a")), listOf(cell("b")))
        assertEquals(SerialCell(0, 2), serialAdjacentCell(rows, SerialCell(0, 0), 1))
        assertEquals(SerialCell(0, 0), serialAdjacentCell(rows, SerialCell(0, 2), -1))
        assertEquals(SerialCell(1, 0), serialAdjacentCell(rows, SerialCell(0, 2), 1))
        val lastWide = listOf(listOf(cell("界", wide = true), cell(continuation = true)))
        assertEquals(SerialCell(0, 0), serialAdjacentCell(lastWide, SerialCell(0, 0), 1))
        assertEquals(SerialCell(0, 0), serialAdjacentCell(lastWide, SerialCell(0, 1), 1))
    }

    @Test fun selectionKeepsTheDisplayedRowsWhenOutputChanges() {
        fun cell(text: String) = OrigamiTerminalCell(text, OrigamiTerminalColour.Default, OrigamiTerminalColour.Default,
            false, false, false, false, false, false, false)
        var live = listOf(listOf(cell("a"), cell("b")))
        val selection = SerialSelection(live, SerialCell(0, 0), SerialCell(0, 1))
        live = listOf(listOf(cell("x"), cell("y")))
        assertEquals("ab", serialSelectionText(selection.rows, selection.start, selection.end))
        assertEquals("xy", serialSelectionText(live, selection.start, selection.end))
    }

    @Test fun busyWriteRetriesBeforeLaterInput() {
        val events = java.util.Collections.synchronizedList(mutableListOf<String>())
        val done = java.util.concurrent.CountDownLatch(2)
        var attempts = 0
        val queue = SerialInputQueue<String>(4, { value ->
            if (value == "first" && attempts++ < 2) throw RetryableInputException()
            events.add(value); done.countDown()
        }, { throw AssertionError(it) }, { it is RetryableInputException }, {})
        assertEquals(true, queue.offer("first"))
        assertEquals(true, queue.offer("second"))
        check(done.await(5, java.util.concurrent.TimeUnit.SECONDS))
        assertEquals(listOf("first", "second"), events.toList())
        queue.close { }
    }

    @Test fun sharedConsoleInputKeepsGlobalOrderAndCancelsOnlyTheClosingView() {
        val active = java.util.concurrent.CountDownLatch(1)
        val unblock = java.util.concurrent.CountDownLatch(1)
        val othersDone = java.util.concurrent.CountDownLatch(4)
        val closed = java.util.concurrent.CountDownLatch(1)
        val output = java.util.concurrent.CopyOnWriteArrayList<String>()
        val pool = SerialInputBrokerPool<String>(5, { value ->
            if (value == "c-active") {
                active.countDown()
                check(unblock.await(5, java.util.concurrent.TimeUnit.SECONDS))
            }
            output += value
            if (value != "c-active") othersDone.countDown()
        })
        val firstView = pool.acquire("same-machine") { throw AssertionError(it) }
        val secondView = pool.acquire("same-machine") { throw AssertionError(it) }
        val closingView = pool.acquire("same-machine") { throw AssertionError(it) }
        assertEquals(true, closingView.offer("c-active"))
        check(active.await(5, java.util.concurrent.TimeUnit.SECONDS))
        assertEquals(true, firstView.offer("a-first"))
        assertEquals(true, secondView.offer("b-first"))
        assertEquals(true, closingView.offer("c-cancelled"))
        assertEquals(true, firstView.offer("a-second"))
        assertEquals(true, secondView.offer("b-second"))
        closingView.close { closed.countDown() }
        assertEquals(false, closed.await(100, java.util.concurrent.TimeUnit.MILLISECONDS))
        unblock.countDown()
        check(othersDone.await(5, java.util.concurrent.TimeUnit.SECONDS))
        check(closed.await(5, java.util.concurrent.TimeUnit.SECONDS))
        assertEquals(listOf("c-active", "a-first", "b-first", "a-second", "b-second"), output.toList())
        assertEquals(true, firstView.isOpen)
        assertEquals(true, secondView.isOpen)
        firstView.close { }
        secondView.close { }
    }

    @Test fun sharedConsoleInputBoundsAdmissionAndIsolatesWriterFailure() {
        val entered = java.util.concurrent.CountDownLatch(1)
        val unblock = java.util.concurrent.CountDownLatch(1)
        val failed = java.util.concurrent.CountDownLatch(1)
        val firstGood = java.util.concurrent.CountDownLatch(1)
        val secondGood = java.util.concurrent.CountDownLatch(1)
        val output = java.util.concurrent.CopyOnWriteArrayList<String>()
        val pool = SerialInputBrokerPool<String>(3, { value ->
            if (value == "bad") {
                entered.countDown()
                check(unblock.await(5, java.util.concurrent.TimeUnit.SECONDS))
                throw IllegalStateException("view failed")
            }
            output += value
            if (value.startsWith("good")) firstGood.countDown()
            if (value == "still open") secondGood.countDown()
        })
        val failedView = pool.acquire("same-machine") { failed.countDown() }
        val goodView = pool.acquire("same-machine") { throw AssertionError(it) }
        assertEquals(true, failedView.offer("bad"))
        check(entered.await(5, java.util.concurrent.TimeUnit.SECONDS))
        assertEquals(true, goodView.offer("good-first"))
        assertEquals(true, failedView.offer("cancelled-after-failure"))
        assertEquals(true, goodView.offer("good-second"))
        assertEquals(false, failedView.offer("overflow"))
        unblock.countDown()
        check(failed.await(5, java.util.concurrent.TimeUnit.SECONDS))
        check(firstGood.await(5, java.util.concurrent.TimeUnit.SECONDS))
        assertEquals(true, failedView.isFailed)
        assertEquals(false, failedView.offer("after failure"))
        assertEquals(true, goodView.offer("still open"))
        check(secondGood.await(5, java.util.concurrent.TimeUnit.SECONDS))
        assertEquals(listOf("good-first", "good-second", "still open"), output.toList())
        failedView.close { }
        goodView.close { }
    }

    @Test fun persistentBusyStopsAfterBoundedRetries() {
        val failed = java.util.concurrent.CountDownLatch(1)
        var attempts = 0
        val queue = SerialInputQueue<String>(4, { attempts++; throw RetryableInputException() }, { failed.countDown() }, { it is RetryableInputException }, {})
        assertEquals(true, queue.offer("first"))
        check(failed.await(5, java.util.concurrent.TimeUnit.SECONDS))
        assertEquals(41, attempts)
        assertEquals(false, queue.offer("later"))
        queue.close { }
    }

    @Test fun permanentFailureStopsLaterQueuedWrites() {
        val entered = java.util.concurrent.CountDownLatch(1)
        val unblock = java.util.concurrent.CountDownLatch(1)
        val failed = java.util.concurrent.CountDownLatch(1)
        val output = java.util.Collections.synchronizedList(mutableListOf<String>())
        val queue = SerialInputQueue<String>(4, { value ->
            entered.countDown(); unblock.await(5, java.util.concurrent.TimeUnit.SECONDS)
            if (value == "first") throw IllegalStateException("disconnected")
            output.add(value)
        }, { failed.countDown() })
        assertEquals(true, queue.offer("first"))
        check(entered.await(5, java.util.concurrent.TimeUnit.SECONDS))
        assertEquals(true, queue.offer("second"))
        unblock.countDown()
        check(failed.await(5, java.util.concurrent.TimeUnit.SECONDS))
        assertEquals(false, queue.offer("third"))
        assertEquals(emptyList<String>(), output.toList())
        queue.close { }
    }

    private class RetryableInputException : Exception()

    @Test fun queuedInputPreservesBurstOrder() {
        val output = java.util.Collections.synchronizedList(mutableListOf<Int>())
        val entered = java.util.concurrent.CountDownLatch(1)
        val unblock = java.util.concurrent.CountDownLatch(1)
        val closed = java.util.concurrent.CountDownLatch(1)
        val queue = SerialInputQueue<Int>(16, { value ->
            if (value == 0) { entered.countDown(); check(unblock.await(5, java.util.concurrent.TimeUnit.SECONDS)) }
            output.add(value)
        }, { throw AssertionError(it) })
        assertEquals(true, queue.offer(0))
        check(entered.await(5, java.util.concurrent.TimeUnit.SECONDS))
        (1..10).forEach { assertEquals(true, queue.offer(it)) }
        unblock.countDown()
        val deadline = System.nanoTime() + java.util.concurrent.TimeUnit.SECONDS.toNanos(5)
        while (output.size < 11 && System.nanoTime() < deadline) Thread.yield()
        assertEquals((0..10).toList(), output.toList())
        queue.close { closed.countDown() }
        check(closed.await(5, java.util.concurrent.TimeUnit.SECONDS))
    }

    @Test fun rejectedImeTextIsRetainedForRetry() {
        assertEquals("ifconfig", consoleInputAfterSend("ifconfig", false))
        assertEquals("", consoleInputAfterSend("ifconfig", true))
    }

    @Test fun retiredMachineWaitsForEveryTerminalLease() {
        val events = mutableListOf<String>()
        val owner = SerialMachineOwner { events += "machine closed" }
        assertEquals(true, owner.acquire())
        assertEquals(true, owner.acquire())
        owner.retire()
        assertEquals(false, owner.acquire())
        owner.release()
        assertEquals(emptyList<String>(), events)
        owner.release()
        owner.retire()
        assertEquals(listOf("machine closed"), events)
    }

    @Test fun queuedCloseKeepsOriginalCallback() {
        val events = mutableListOf<String>()
        var selected = "first"
        val original = selected
        val lifetime = SerialConsoleLifetime { events += original }
        selected = "second"
        lifetime.close(null)
        assertEquals(listOf("first"), events)
        assertEquals("second", selected)
    }

    @Test fun inputEntryHasABoundedSize() {
        assertEquals(true, serialInputFits(SerialKeyStroke(OrigamiTerminalKey.Text("a".repeat(65536)))))
        assertEquals(false, serialInputFits(SerialKeyStroke(OrigamiTerminalKey.Text("a".repeat(65537)))))
        assertEquals(true, serialInputFits(SerialKeyStroke(OrigamiTerminalKey.Enter)))
    }

    @Test fun overflowIsReportedAndCloseDiscardsPendingWork() {
        val entered = java.util.concurrent.CountDownLatch(1)
        val unblock = java.util.concurrent.CountDownLatch(1)
        val closed = java.util.concurrent.CountDownLatch(1)
        val output = java.util.Collections.synchronizedList(mutableListOf<Int>())
        val queue = SerialInputQueue<Int>(1, { value -> entered.countDown(); unblock.await(5, java.util.concurrent.TimeUnit.SECONDS); output.add(value) }, { throw AssertionError(it) })
        assertEquals(true, queue.offer(1))
        check(entered.await(5, java.util.concurrent.TimeUnit.SECONDS))
        assertEquals(true, queue.offer(2))
        assertEquals(false, queue.offer(3))
        queue.close { closed.countDown() }
        assertEquals(false, queue.offer(4))
        unblock.countDown()
        check(closed.await(5, java.util.concurrent.TimeUnit.SECONDS))
        assertEquals(listOf(1), output.toList())
    }

    @Test fun callsDisposalCompletionAfterTerminalCloseExactlyOnce() {
        val events = mutableListOf<String>()
        val lifetime = SerialConsoleLifetime { events += "callback" }
        lifetime.close(null)
        lifetime.close(null)
        assertEquals(listOf("callback"), events)
    }

    @Test fun usesFixedTerminalPalette() {
        assertEquals(androidx.compose.ui.graphics.Color(0xFF101114), terminalBackground)
        assertEquals(androidx.compose.ui.graphics.Color(0xFFD8D8D8), terminalForeground)
        assertEquals(androidx.compose.ui.graphics.Color(0xFFCD0000), ansiColor(1))
        assertEquals(androidx.compose.ui.graphics.Color(0xFF5C5CFF), ansiColor(12))
    }

    @Test fun shiftedPageKeysScrollTheTerminal() {
        assertEquals(24, serialScrollLines(92, true, 24))
        assertEquals(-24, serialScrollLines(93, true, 24))
        assertEquals(null, serialScrollLines(92, false, 24))
    }

    @Test fun terminalGridRequiresADrawableSizeBeforeClamping() {
        assertNull(serialTerminalGrid(IntSize.Zero, 12f, 20f))
        assertNull(serialTerminalGrid(IntSize(0, 970), 12f, 20f))
        assertNull(serialTerminalGrid(IntSize(720, 0), 12f, 20f))
        assertEquals(TerminalGrid(rows = 48, cols = 60), serialTerminalGrid(IntSize(720, 970), 12f, 20f))
        assertEquals(TerminalGrid(rows = 1, cols = 1), serialTerminalGrid(IntSize(1, 1), 12f, 20f))
    }

    @Test fun zoomIsClampedAndRejectsInvalidFactors() {
        assertEquals(21f, consoleZoom(14f, 1.5f), 0.001f)
        assertEquals(24f, consoleZoom(20f, 2f), 0.001f)
        assertEquals(10f, consoleZoom(14f, 0.1f), 0.001f)
        assertEquals(14f, consoleZoom(14f, Float.NaN), 0.001f)
    }

    @Test fun mapsGuestControlKeys() {
        assertEquals(OrigamiTerminalKey.Enter, serialKey(66, 0, false, false, false)?.key)
        assertEquals(OrigamiTerminalKey.Escape, serialKey(111, 0, false, false, false)?.key)
        assertEquals(OrigamiTerminalKey.Tab, serialKey(61, 0, false, false, false)?.key)
        assertEquals(SerialKeyStroke(OrigamiTerminalKey.BackTab), serialKey(61, 0, true, false, false))
        assertEquals(OrigamiTerminalKey.Text("c"), serialKey(31, 0, false, true, false)?.key)
    }

    @Test fun mapsTypedTextAndModifiedArrows() {
        assertEquals(OrigamiTerminalKey.Text("λ"), serialKey(0, 'λ'.code, false, false, false)?.key)
        assertEquals(SerialKeyStroke(OrigamiTerminalKey.Up, shift = true), serialKey(19, 0, true, false, false))
    }
}
