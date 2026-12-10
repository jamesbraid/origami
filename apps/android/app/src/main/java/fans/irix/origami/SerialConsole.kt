package fans.irix.origami

import android.animation.ValueAnimator
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.database.ContentObserver
import android.graphics.Paint
import android.graphics.Typeface
import android.graphics.drawable.Drawable
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.provider.Settings
import android.view.KeyEvent
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.RejectedExecutionException
import java.util.concurrent.ThreadPoolExecutor
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.gestures.detectTransformGestures
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.awaitTouchSlopOrCancellation
import androidx.compose.foundation.gestures.detectDragGesturesAfterLongPress
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.key
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChange
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInWindow
import androidx.compose.ui.platform.LocalTextToolbar
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.nativeCanvas
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.copyText
import androidx.compose.ui.semantics.pasteText
import androidx.compose.ui.semantics.text
import androidx.compose.ui.semantics.textSelectionRange
import androidx.compose.ui.semantics.hideFromAccessibility
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.semantics.semantics
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.job
import kotlinx.coroutines.delay
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.withContext
import uniffi.origami_ffi.CoreException
import uniffi.origami_ffi.OrigamiMachine
import uniffi.origami_ffi.OrigamiTerminal
import uniffi.origami_ffi.OrigamiTerminalCell
import uniffi.origami_ffi.OrigamiTerminalColour
import uniffi.origami_ffi.OrigamiTerminalKey
import uniffi.origami_ffi.OrigamiAndroidError
import uniffi.origami_ffi.OrigamiGuestLabel
import uniffi.origami_ffi.OrigamiKeyName
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiAndroidError
import uniffi.origami_ffi.origamiGuestLabel
import uniffi.origami_ffi.origamiKeyCap
import uniffi.origami_ffi.origamiKeySpoken
import uniffi.origami_ffi.origamiUiString
import kotlin.math.roundToInt

internal data class SerialCell(val row: Int, val col: Int)
internal fun serialSelectionText(rows: List<List<OrigamiTerminalCell>>, start: SerialCell, end: SerialCell): String {
    val (first, last) = if (start.row < end.row || start.row == end.row && start.col <= end.col) start to end else end to start
    return (first.row..last.row).joinToString("\n") { row ->
        val cells = rows.getOrNull(row).orEmpty()
        val from = if (row == first.row) first.col else 0
        val to = if (row == last.row) last.col else cells.lastIndex
        (from..to).joinToString("") { col ->
            val cell = cells.getOrNull(col)
            when {
                cell == null -> ""
                cell.continuation -> if (col == from) cells.getOrNull(col - 1)?.text.orEmpty() else ""
                cell.text.isEmpty() -> " "
                else -> cell.text
            }
        }
    }
}

internal data class SerialSelection(val rows: List<List<OrigamiTerminalCell>>, val start: SerialCell, val end: SerialCell)
internal data class SerialSelectionHandle(val isStart: Boolean, val position: Offset)

private fun compareCells(first: SerialCell, second: SerialCell): Int =
    first.row.compareTo(second.row).takeIf { it != 0 } ?: first.col.compareTo(second.col)

internal fun serialMoveSelectionHandle(selection: SerialSelection, isStart: Boolean, cell: SerialCell): SerialSelection =
    if (isStart) selection.copy(start = cell) else selection.copy(end = cell)

internal fun serialAdjacentCell(
    rows: List<List<OrigamiTerminalCell>>,
    cell: SerialCell,
    delta: Int,
): SerialCell {
    if (rows.isEmpty() || delta == 0) return cell
    var row = cell.row.coerceIn(0, rows.lastIndex)
    var col = cell.col.coerceIn(0, (rows[row].lastIndex).coerceAtLeast(0))
    if (rows[row].getOrNull(col)?.continuation == true) col = (col - 1).coerceAtLeast(0)
    val original = col
    if (delta < 0) {
        if (col > 0) {
            col--
            if (rows[row].getOrNull(col)?.continuation == true) col = (col - 1).coerceAtLeast(0)
        } else if (row > 0) {
            row--
            col = rows[row].lastIndex.coerceAtLeast(0)
            if (rows[row].getOrNull(col)?.continuation == true) col = (col - 1).coerceAtLeast(0)
        }
    } else {
        col += if (rows[row].getOrNull(col)?.wide == true) 2 else 1
        if (col > rows[row].lastIndex) {
            if (row < rows.lastIndex) { row++; col = 0 } else col = original
        }
    }
    return SerialCell(row, col)
}

internal fun serialHandleTouchOrigin(anchor: Offset, touchSize: Float, viewport: IntSize): Offset = Offset(
    (anchor.x - touchSize / 2).coerceIn(0f, (viewport.width.toFloat() - touchSize).coerceAtLeast(0f)),
    (anchor.y - touchSize / 2).coerceIn(0f, (viewport.height.toFloat() - touchSize).coerceAtLeast(0f)),
)

internal fun serialCellAt(
    position: Offset,
    snapshot: List<List<OrigamiTerminalCell>>,
    cellWidth: Float,
    cellHeight: Float,
): SerialCell {
    val row = (position.y / cellHeight).toInt().coerceIn(0, (snapshot.size - 1).coerceAtLeast(0))
    val cells = snapshot.getOrNull(row).orEmpty()
    val col = (position.x / cellWidth).toInt().coerceIn(0, (cells.size - 1).coerceAtLeast(0))
    val head = if (cells.getOrNull(col)?.continuation == true) (col - 1).coerceAtLeast(0) else col
    return SerialCell(row, head)
}

internal fun serialSelectionHandleAtPoint(
    selection: SerialSelection,
    point: Offset,
    cellWidth: Float,
    cellHeight: Float,
    touchSize: Float,
    viewport: IntSize,
): SerialSelectionHandle? {
    val candidates = serialSelectionHandleAnchors(selection, cellWidth, cellHeight).filter { handle ->
        val origin = serialHandleTouchOrigin(handle.position, touchSize, viewport)
        point.x in origin.x..(origin.x + touchSize) && point.y in origin.y..(origin.y + touchSize)
    }
    return candidates.minByOrNull { handle ->
        val dx = point.x - handle.position.x
        val dy = point.y - handle.position.y
        dx * dx + dy * dy
    }
}

internal fun serialSelectionHandleReferencePoint(
    selection: SerialSelection,
    handle: SerialSelectionHandle,
    cellWidth: Float,
    cellHeight: Float,
): Offset {
    val cell = if (handle.isStart) selection.start else selection.end
    val row = selection.rows.getOrNull(cell.row).orEmpty()
    val col = cell.col.coerceIn(0, row.lastIndex.coerceAtLeast(0))
    val head = if (row.getOrNull(col)?.continuation == true) (col - 1).coerceAtLeast(0) else col
    val width = if (row.getOrNull(head)?.wide == true) 2f else 1f
    return Offset((head + width / 2f) * cellWidth, (cell.row + 0.5f) * cellHeight)
}

internal fun serialSelectionHandleAnchors(
    selection: SerialSelection,
    cellWidth: Float,
    cellHeight: Float,
): List<SerialSelectionHandle> {
    val startIsLeft = compareCells(selection.start, selection.end) <= 0
    return listOf(
        SerialSelectionHandle(startIsLeft, handleAnchor(selection, if (startIsLeft) selection.start else selection.end, false, cellWidth, cellHeight)),
        SerialSelectionHandle(!startIsLeft, handleAnchor(selection, if (startIsLeft) selection.end else selection.start, true, cellWidth, cellHeight)),
    )
}

private fun handleAnchor(
    selection: SerialSelection,
    cell: SerialCell,
    afterGlyph: Boolean,
    cellWidth: Float,
    cellHeight: Float,
): Offset {
    val row = selection.rows.getOrNull(cell.row).orEmpty()
    val col = cell.col.coerceIn(0, row.lastIndex.coerceAtLeast(0))
    val head = if (row.getOrNull(col)?.continuation == true) (col - 1).coerceAtLeast(0) else col
    val width = if (row.getOrNull(head)?.wide == true) 2 else 1
    val edge = if (afterGlyph) head + width else head
    return Offset(edge * cellWidth, (cell.row + 1) * cellHeight)
}

internal sealed interface SerialCommand {
    data class Key(val stroke: SerialKeyStroke) : SerialCommand
    data class Paste(val text: String) : SerialCommand
}

internal data class SerialKeyStroke(
    val key: OrigamiTerminalKey,
    val shift: Boolean = false,
    val ctrl: Boolean = false,
    val alt: Boolean = false,
)
internal fun serialKey(
    keyCode: Int,
    unicode: Int,
    shift: Boolean,
    ctrl: Boolean,
    alt: Boolean,
): SerialKeyStroke? {
    val key = when (keyCode) {
        KeyEvent.KEYCODE_ENTER, KeyEvent.KEYCODE_NUMPAD_ENTER -> OrigamiTerminalKey.Enter
        KeyEvent.KEYCODE_DEL -> OrigamiTerminalKey.Backspace
        KeyEvent.KEYCODE_TAB -> if (shift) OrigamiTerminalKey.BackTab else OrigamiTerminalKey.Tab
        KeyEvent.KEYCODE_ESCAPE -> OrigamiTerminalKey.Escape
        KeyEvent.KEYCODE_DPAD_UP -> OrigamiTerminalKey.Up
        KeyEvent.KEYCODE_DPAD_DOWN -> OrigamiTerminalKey.Down
        KeyEvent.KEYCODE_DPAD_LEFT -> OrigamiTerminalKey.Left
        KeyEvent.KEYCODE_DPAD_RIGHT -> OrigamiTerminalKey.Right
        KeyEvent.KEYCODE_MOVE_HOME -> OrigamiTerminalKey.Home
        KeyEvent.KEYCODE_MOVE_END -> OrigamiTerminalKey.End
        KeyEvent.KEYCODE_PAGE_UP -> OrigamiTerminalKey.PageUp
        KeyEvent.KEYCODE_PAGE_DOWN -> OrigamiTerminalKey.PageDown
        KeyEvent.KEYCODE_INSERT -> OrigamiTerminalKey.Insert
        KeyEvent.KEYCODE_FORWARD_DEL -> OrigamiTerminalKey.Delete
        in KeyEvent.KEYCODE_F1..KeyEvent.KEYCODE_F12 -> OrigamiTerminalKey.Function((keyCode - KeyEvent.KEYCODE_F1 + 1).toUByte())
        else -> null
    }
    if (key != null) return SerialKeyStroke(key, shift && key != OrigamiTerminalKey.BackTab, ctrl, alt)
    val text = if (ctrl && keyCode in KeyEvent.KEYCODE_A..KeyEvent.KEYCODE_Z) {
        ('a'.code + keyCode - KeyEvent.KEYCODE_A).toChar().toString()
    } else if (unicode >= 0x20 && unicode != 0x7f) {
        String(Character.toChars(unicode))
    } else {
        return null
    }
    return SerialKeyStroke(OrigamiTerminalKey.Text(text), ctrl = ctrl, alt = alt)
}

internal fun serialScrollLines(keyCode: Int, shift: Boolean, rows: Int): Int? {
    if (!shift) return null
    return when (keyCode) {
        KeyEvent.KEYCODE_PAGE_UP -> rows
        KeyEvent.KEYCODE_PAGE_DOWN -> -rows
        else -> null
    }
}

internal fun consoleInputAfterSend(text: String, accepted: Boolean): String = if (accepted) "" else text

internal fun serialInputFits(stroke: SerialKeyStroke): Boolean =
    (stroke.key as? OrigamiTerminalKey.Text)?.text?.length?.let { it <= 65536 } ?: true

private interface SerialInputOwnerWork {
    val ownerKey: Any
}

internal class SerialInputBroker<T>(
    capacity: Int,
    private val write: (T) -> Unit,
    private val isBusy: (Exception) -> Boolean = { false },
    private val retryWait: () -> Unit = { Thread.sleep(25) },
    private val onIdle: (SerialInputBroker<T>) -> Unit = { it.shutdownWhenIdle() },
) {
    internal inner class Owner(val onError: (Exception) -> Unit) {
        var open = true
        var failed = false
        var pending = 0
        var onClosed: (() -> Unit)? = null
        var finished = false
    }

    private inner class Work(val owner: Owner, val value: T) : Runnable, SerialInputOwnerWork {
        override val ownerKey: Any get() = owner
        override fun run() = writeWork(this)
    }

    inner class Lease internal constructor(private val owner: Owner) {
        val isOpen: Boolean get() = synchronized(lock) { owner.open }
        val isFailed: Boolean get() = synchronized(lock) { owner.failed }
        fun offer(value: T): Boolean = offerWork(owner, value)
        fun close(onClosed: () -> Unit) = closeOwner(owner, onClosed)
    }

    private val lock = Any()
    private val owners = mutableSetOf<Owner>()
    private val executor = ThreadPoolExecutor(1, 1, 0, TimeUnit.MILLISECONDS, ArrayBlockingQueue(capacity)) { task ->
        Thread(task, "origami-console-input")
    }

    fun acquire(onError: (Exception) -> Unit): Lease = synchronized(lock) {
        check(!executor.isShutdown)
        Owner(onError).let { owner ->
            owners += owner
            Lease(owner)
        }
    }

    val isIdle: Boolean get() = synchronized(lock) { owners.isEmpty() }

    internal fun shutdownWhenIdle() = synchronized(lock) {
        if (owners.isEmpty()) executor.shutdown()
    }

    private fun offerWork(owner: Owner, value: T): Boolean = synchronized(lock) {
        if (!owner.open || owner.failed || executor.isShutdown) return false
        owner.pending++
        try {
            executor.execute(Work(owner, value))
            true
        } catch (_: RejectedExecutionException) {
            owner.pending--
            false
        }
    }

    private fun closeOwner(owner: Owner, onClosed: () -> Unit) {
        val finished = synchronized(lock) {
            if (!owner.open) return
            owner.open = false
            owner.onClosed = onClosed
            cancelQueued(owner)
            finishIfClosed(owner)
        }
        notifyFinished(finished)
    }

    private fun writeWork(work: Work) {
        try {
            var retries = 0
            while (ownerCanWrite(work.owner)) {
                try {
                    write(work.value)
                    return
                } catch (failure: Exception) {
                    if (isBusy(failure) && retries++ < 40 && ownerCanWrite(work.owner)) {
                        try {
                            retryWait()
                        } catch (waitFailure: Exception) {
                            if (waitFailure is InterruptedException) Thread.currentThread().interrupt()
                            failOwner(work.owner, waitFailure)
                            return
                        }
                    } else {
                        failOwner(work.owner, failure)
                        return
                    }
                }
            }
        } finally {
            val finished = synchronized(lock) {
                work.owner.pending--
                finishIfClosed(work.owner)
            }
            notifyFinished(finished)
        }
    }

    private fun ownerCanWrite(owner: Owner): Boolean = synchronized(lock) { owner.open && !owner.failed }

    private fun failOwner(owner: Owner, failure: Exception) {
        val callback = synchronized(lock) {
            if (!owner.open || owner.failed) return
            owner.failed = true
            cancelQueued(owner)
            owner.onError
        }
        callback(failure)
    }

    private fun cancelQueued(owner: Owner) {
        executor.queue.toList().forEach { queued ->
            val work = queued as? SerialInputOwnerWork
            if (work?.ownerKey === owner && executor.queue.remove(queued)) owner.pending--
        }
    }

    private fun finishIfClosed(owner: Owner): (() -> Unit)? {
        if (!owner.open && owner.pending == 0 && !owner.finished) {
            owner.finished = true
            owners.remove(owner)
            return owner.onClosed
        }
        return null
    }

    private fun notifyFinished(callback: (() -> Unit)?) {
        if (callback == null) return
        try {
            callback()
        } finally {
            onIdle(this)
        }
    }
}

internal class SerialInputQueue<T> private constructor(private val lease: SerialInputBroker<T>.Lease) {
    constructor(
        capacity: Int,
        write: (T) -> Unit,
        onError: (Exception) -> Unit,
        isBusy: (Exception) -> Boolean = { false },
        retryWait: () -> Unit = { Thread.sleep(25) },
    ) : this(SerialInputBroker(capacity, write, isBusy, retryWait).acquire(onError))

    val isOpen: Boolean get() = lease.isOpen
    val isFailed: Boolean get() = lease.isFailed
    fun offer(value: T): Boolean = lease.offer(value)
    fun close(onClosed: () -> Unit) = lease.close(onClosed)

    companion object {
        internal fun <T> shared(broker: SerialInputBroker<T>, onError: (Exception) -> Unit) =
            SerialInputQueue(broker.acquire(onError))
    }
}

internal data class SerialInputWork(val terminal: OrigamiTerminal, val command: SerialCommand)

private fun writeSerialInput(work: SerialInputWork) {
    when (val command = work.command) {
        is SerialCommand.Key -> command.stroke.let { work.terminal.sendKeyWith(it.key, it.shift, it.ctrl, it.alt) }
        is SerialCommand.Paste -> work.terminal.paste(command.text)
    }
}

internal class SerialInputBrokerPool<T>(
    private val capacity: Int,
    private val write: (T) -> Unit,
    private val isBusy: (Exception) -> Boolean = { false },
    private val retryWait: () -> Unit = { Thread.sleep(25) },
) {
    private val lock = Any()
    private val brokers = mutableMapOf<String, SerialInputBroker<T>>()

    fun acquire(key: String, onError: (Exception) -> Unit): SerialInputQueue<T> = synchronized(lock) {
        val broker = brokers[key] ?: run {
            lateinit var created: SerialInputBroker<T>
            created = SerialInputBroker(capacity, write, isBusy, retryWait) { idle ->
                synchronized(lock) {
                    if (brokers[key] === idle && idle.isIdle) {
                        brokers.remove(key)
                        idle.shutdownWhenIdle()
                    }
                }
            }
            brokers[key] = created
            created
        }
        SerialInputQueue.shared(broker, onError)
    }
}

internal object SerialInputBrokers {
    private val pool = SerialInputBrokerPool(128, ::writeSerialInput, { it is CoreException.Busy })
    fun acquire(key: String, onError: (Exception) -> Unit): SerialInputQueue<SerialInputWork> = pool.acquire(key, onError)
}

internal class SerialMachineOwner(private val closeMachine: () -> Unit) {
    private var users = 0
    private var retired = false
    @Synchronized fun acquire(): Boolean {
        if (retired) return false
        users++
        return true
    }
    @Synchronized fun release() {
        check(users > 0)
        users--
        if (retired && users == 0) closeMachine()
    }
    @Synchronized fun retire() {
        if (retired) return
        retired = true
        if (users == 0) closeMachine()
    }
}

internal class SerialConsoleLifetime(private val onClosed: () -> Unit) {
    private val closed = AtomicBoolean(false)

    fun close(terminal: OrigamiTerminal?) {
        if (!closed.compareAndSet(false, true)) return
        try {
            terminal?.close()
        } finally {
            onClosed()
        }
    }
}

private class SerialResources {
    var closed = false
    var terminal: OrigamiTerminal? = null
    var writer: SerialInputQueue<SerialInputWork>? = null
}

internal data class TerminalGrid(val rows: Int, val cols: Int)

internal fun serialTerminalGrid(size: IntSize, cellWidth: Float, cellHeight: Float): TerminalGrid? {
    if (size.width <= 0 || size.height <= 0) return null
    return TerminalGrid(
        rows = (size.height / cellHeight).toInt().coerceIn(1, 256),
        cols = (size.width / cellWidth).toInt().coerceIn(1, 512),
    )
}

internal val terminalBackground = Color(0xFF101114)
internal val terminalForeground = Color(0xFFD8D8D8)
internal fun consoleZoom(size: Float, factor: Float): Float =
    if (!factor.isFinite() || factor <= 0f) size else (size * factor).coerceIn(10f, 24f)

internal data class SerialFontMetrics(val cellWidth: Float, val cellHeight: Float, val baseline: Float)

internal fun serialFontMetrics(face: Typeface, textPx: Float): SerialFontMetrics {
    val paint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        typeface = face
        textSize = textPx
    }
    val font = paint.fontMetrics
    val height = maxOf(textPx * 18f / 14f, font.descent - font.ascent)
    return SerialFontMetrics(paint.measureText("M"), height, (height - font.ascent - font.descent) / 2f)
}

@Composable
internal fun rememberSerialCursorVisible(
    active: Boolean,
    animationsEnabled: Boolean,
    waitForTick: suspend (Long) -> Unit = { delay(it) },
): Boolean {
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    var visible by remember { mutableStateOf(true) }
    LaunchedEffect(lifecycle, active, animationsEnabled) {
        visible = true
        if (active && animationsEnabled) {
            lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
                visible = true
                try {
                    while (true) {
                        waitForTick(530)
                        visible = !visible
                    }
                } finally {
                    visible = true
                }
            }
        }
    }
    return visible
}

@Composable
private fun rememberConsoleAnimationsEnabled(): Boolean {
    val context = LocalContext.current
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    var enabled by remember { mutableStateOf(ValueAnimator.areAnimatorsEnabled()) }
    DisposableEffect(context, lifecycle) {
        val lifecycleObserver = LifecycleEventObserver { _, _ -> enabled = ValueAnimator.areAnimatorsEnabled() }
        val settingsObserver = object : ContentObserver(Handler(Looper.getMainLooper())) {
            override fun onChange(selfChange: Boolean) { enabled = ValueAnimator.areAnimatorsEnabled() }
        }
        lifecycle.addObserver(lifecycleObserver)
        context.contentResolver.registerContentObserver(
            Settings.Global.getUriFor(Settings.Global.ANIMATOR_DURATION_SCALE), false, settingsObserver,
        )
        onDispose {
            lifecycle.removeObserver(lifecycleObserver)
            context.contentResolver.unregisterContentObserver(settingsObserver)
        }
    }
    return enabled
}

private const val CONSOLE_FONT_SIZE = "console_font_size"
@Composable
internal fun SerialConsole(
    machine: OrigamiMachine,
    onError: (String) -> Unit = {},
    onClosed: () -> Unit = {},
    owner: SerialMachineOwner? = null,
    onConsoleUse: (focused: Boolean, selected: Boolean, scrolledBack: Boolean, waiting: Boolean) -> Unit = { _, _, _, _ -> },
    onConsoleKeyed: () -> Unit = {},
    inputOrderKey: String? = null,
) {
    val density = LocalDensity.current
    val context = LocalContext.current
    val preferences = remember(context) { context.getSharedPreferences("display", Context.MODE_PRIVATE) }
    var fontSize by remember(preferences) {
        val saved = preferences.getFloat(CONSOLE_FONT_SIZE, 14f)
        mutableStateOf(if (saved.isFinite()) saved.coerceIn(10f, 24f) else 14f)
    }
    var selection by remember(machine) { mutableStateOf<SerialSelection?>(null) }
    var selectionHandlesEnabled by remember(machine) { mutableStateOf(false) }
    val toolbar = LocalTextToolbar.current
    val clipboard = remember(context) { context.getSystemService(ClipboardManager::class.java) }
    fun clearSelection() { selection = null; selectionHandlesEnabled = false; toolbar.hide() }
    fun zoomConsole(factor: Float) {
        clearSelection()
        fontSize = consoleZoom(fontSize, factor)
        preferences.edit().putFloat(CONSOLE_FONT_SIZE, fontSize).apply()
    }
    val terminalFont = fontSize.sp
    val face = remember(context) { context.resources.getFont(R.font.jetbrains_mono_regular) }
    val styledFaces = remember(face) { (0..3).map { Typeface.create(face, it) } }
    val metrics = remember(density, fontSize, face) { serialFontMetrics(face, with(density) { terminalFont.toPx() }) }
    val cellWidth = metrics.cellWidth
    val cellHeight = metrics.cellHeight
    val currentCellHeight by rememberUpdatedState(cellHeight)
    val latestConsoleUse by rememberUpdatedState(onConsoleUse)
    val latestConsoleKeyed by rememberUpdatedState(onConsoleKeyed)
    val zoomIn = origamiGuestLabel(OrigamiGuestLabel.INCREASE_TEXT_SIZE)
    val zoomOut = origamiGuestLabel(OrigamiGuestLabel.DECREASE_TEXT_SIZE)
    val selectionStartLabel = origamiGuestLabel(OrigamiGuestLabel.MOVE_SELECTION_START)
    val selectionHandleColor = MaterialTheme.colorScheme.primary
    val selectionEndLabel = origamiGuestLabel(OrigamiGuestLabel.MOVE_SELECTION_END)
    val leftLabel = origamiKeySpoken(OrigamiKeyName.ARROW_LEFT)
    val rightLabel = origamiKeySpoken(OrigamiKeyName.ARROW_RIGHT)
    val leftSelectionHandle = remember(context) { platformSelectionHandle(context, android.R.attr.textSelectHandleLeft) }
    val rightSelectionHandle = remember(context) { platformSelectionHandle(context, android.R.attr.textSelectHandleRight) }
    var measured by remember(machine) { mutableStateOf(IntSize.Zero) }
    val viewport = measured
    val grid = remember(viewport, cellWidth, cellHeight) { serialTerminalGrid(viewport, cellWidth, cellHeight) }
    LaunchedEffect(measured) { clearSelection() }
    DisposableEffect(toolbar, machine) { onDispose { toolbar.hide() } }
    var terminal by remember(machine) { mutableStateOf<OrigamiTerminal?>(null) }
    var rows by remember(machine) { mutableStateOf<List<List<OrigamiTerminalCell>>>(emptyList()) }
    val latestRows by rememberUpdatedState(rows)
    val latestSelection by rememberUpdatedState(selection)
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    var announcement by remember(machine) { mutableStateOf("") }
    var scrollOffset by remember(machine) { mutableStateOf(0u) }
    var inputFocused by remember(machine) { mutableStateOf(false) }
    LaunchedEffect(inputFocused, selection != null, scrollOffset) {
        latestConsoleUse(inputFocused, selection != null, scrollOffset > 0u, false)
    }
    LaunchedEffect(machine, lifecycle) {
        lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            while (true) {
                delay(1000)
                if (selection == null && scrollOffset == 0u) {
                    val newest = latestRows.asReversed().firstNotNullOfOrNull { row ->
                        if (row.isEmpty()) null else serialSelectionText(listOf(row), SerialCell(0, 0), SerialCell(0, row.lastIndex)).trimEnd().takeIf { it.isNotBlank() }
                    }.orEmpty()
                    if (newest != announcement) announcement = newest
                }
            }
        }
    }
    var cursor by remember(machine) { mutableStateOf<Pair<Int, Int>?>(null) }
    var input by remember(machine) { mutableStateOf(TextFieldValue()) }
    var error by remember(machine) { mutableStateOf<String?>(null) }
    var inputError by remember(machine) { mutableStateOf<String?>(null) }
    var disconnected by remember(machine) { mutableStateOf<String?>(null) }
    val animationsEnabled = rememberConsoleAnimationsEnabled()
    val cursorVisible = key(machine) {
        rememberSerialCursorVisible(
            cursor != null && selection == null && scrollOffset == 0u && disconnected == null && error == null,
            animationsEnabled,
        )
    }
    var inputBlocked by remember(machine) { mutableStateOf(false) }
    val main = remember { Handler(Looper.getMainLooper()) }
    val inputFull = origamiAndroidError(OrigamiAndroidError.CONSOLE_INPUT_IS_FULL_TRY_AGAIN)
    val inputStopped = origamiAndroidError(OrigamiAndroidError.CONSOLE_INPUT_STOPPED_SOME_TEXT_WAS)
    val inputTooLong = origamiAndroidError(OrigamiAndroidError.TEXT_IS_TOO_LONG_SEND_SMALLER_PARTS)
    val focusRequester = remember(machine) { FocusRequester() }
    val resources = remember(machine) { SerialResources() }
    val lifetime = remember(machine, owner) {
        val closeForMachine = onClosed
        SerialConsoleLifetime { main.post { owner?.release(); closeForMachine() } }
    }
    DisposableEffect(machine, owner) {
        check(owner?.acquire() != false)
        onDispose {
            resources.closed = true
            val writer = resources.writer
            if (writer != null) writer.close { lifetime.close(resources.terminal) }
            else lifetime.close(resources.terminal)
        }
    }
    LaunchedEffect(machine, grid) {
        val size = grid ?: return@LaunchedEffect
        val current = terminal
        if (current == null) {
            try {
                check(owner?.acquire() != false)
                try {
                    val caller = currentCoroutineContext().job
                    withContext(NonCancellable) {
                        val created = withContext(Dispatchers.IO) {
                            OrigamiTerminal(machine, size.rows.toUShort(), size.cols.toUShort())
                        }
                        if (caller.isActive && !resources.closed) {
                            lateinit var queue: SerialInputQueue<SerialInputWork>
                            val onQueueError: (Exception) -> Unit = { failure ->
                                android.util.Log.w("Origami", "Console input stopped", failure)
                                main.post {
                                    if (queue.isOpen && !resources.closed) {
                                        inputError = inputStopped
                                        onError(inputStopped)
                                    }
                                }
                            }
                            queue = if (inputOrderKey == null) {
                                SerialInputQueue(128, ::writeSerialInput, onQueueError, { it is CoreException.Busy })
                            } else {
                                SerialInputBrokers.acquire(inputOrderKey, onQueueError)
                            }
                            resources.terminal = created
                            resources.writer = queue
                            terminal = created
                        } else created.close()
                    }
                    currentCoroutineContext().ensureActive()
                } finally {
                    owner?.release()
                }
                error = null
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (failure: Exception) {
                val message = failureText(failure, OrigamiAndroidError.COULD_NOT_OPEN_THE_SERIAL_CONSOLE)
                error = message
                onError(message)
            }
        } else {
            withContext(Dispatchers.IO) { current.resize(size.rows.toUShort(), size.cols.toUShort()) }
        }
    }
    LaunchedEffect(terminal) {
        val current = terminal ?: return@LaunchedEffect
        var seen = 0uL
        var lastError: String? = null
        var lastStatusAt = 0L
        while (true) {
            try {
                val update = withContext(Dispatchers.IO) {
                    val damage = current.changedSince(seen)
                    val size = current.size()
                    val indices = if (damage.full) (0 until size.rows.toInt()).toList() else damage.rows.map { it.toInt() }
                    val freshRows = indices.associateWith { current.row(it.toUShort()) }
                    val now = SystemClock.elapsedRealtime()
                    val status = if (now - lastStatusAt >= 1000) {
                        lastStatusAt = now
                        if (owner?.acquire() != false) {
                            try { machine.view().console } finally { owner?.release() }
                        } else null
                    } else null
                    val currentCursor = current.cursor()
                    val offset = current.scrollOffset()
                    val after = current.changedSince(damage.sequence)
                    Triple(damage, freshRows, currentCursor) to Triple(status, offset, after.sequence)
                }
                val (damage, freshRows, currentCursor) = update.first
                if (update.second.third != damage.sequence) {
                    delay(40)
                    continue
                }
                seen = damage.sequence
                if (damage.full) rows = List(current.size().rows.toInt()) { emptyList() }
                if (freshRows.isNotEmpty()) {
                    val changed = rows.toMutableList()
                    freshRows.forEach { (index, row) -> if (index in changed.indices) changed[index] = row }
                    rows = changed
                }
                cursor = if (currentCursor.visible) currentCursor.row.toInt() to currentCursor.col.toInt() else null
                scrollOffset = update.second.second
                update.second.first?.let { disconnected = if (it.connected) null else it.downReason }
                error = null
                lastError = null
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (failure: Exception) {
                val message = failureMessage(failure, OrigamiAndroidError.COULD_NOT_OPEN_THE_SERIAL_CONSOLE)
                if (lastError != message) android.util.Log.w("Origami", "Console update failed", failure)
                error = message
                if (lastError != message) onError(message)
                lastError = message
            }
            delay(40)
        }
    }
    fun send(stroke: SerialKeyStroke): Boolean {
        val current = resources.writer ?: return false
        if (inputBlocked || !serialInputFits(stroke) || !current.offer(SerialInputWork(requireNotNull(resources.terminal), SerialCommand.Key(stroke)))) {
            if (current.isOpen) {
                inputError = when {
                    current.isFailed -> inputStopped
                    !serialInputFits(stroke) -> inputTooLong
                    else -> inputFull
                }
                onError(requireNotNull(inputError))
            }
            return false
        }
        latestConsoleKeyed()
        return true
    }
    fun sendText(text: String): Boolean = text.isEmpty() || send(SerialKeyStroke(OrigamiTerminalKey.Text(text)))
    fun copySelection(): Boolean {
        val selected = selection ?: return false
        clipboard.setPrimaryClip(ClipData.newPlainText("", serialSelectionText(selected.rows, selected.start, selected.end)))
        return true
    }
    fun pasteClipboard(): Boolean {
        val clip = clipboard.primaryClip ?: return false
        val text = if (clip.itemCount > 0) clip.getItemAt(0).text ?: return false else return false
        val current = resources.writer ?: return false
        if (inputBlocked || text.length > 65536 || !current.offer(SerialInputWork(requireNotNull(resources.terminal), SerialCommand.Paste(text.toString())))) {
            inputError = when {
                current.isFailed -> inputStopped
                text.length > 65536 -> inputTooLong
                else -> inputFull
            }
            onError(requireNotNull(inputError))
            return false
        }
        latestConsoleKeyed()
        clearSelection()
        return true
    }
    var windowPosition by remember { mutableStateOf(Offset.Zero) }
    fun cellAt(position: Offset, snapshot: List<List<OrigamiTerminalCell>>) =
        serialCellAt(position, snapshot, cellWidth, cellHeight)
    Column(Modifier.fillMaxSize().background(terminalBackground)) {
        Box(
            Modifier.weight(1f).fillMaxWidth()
                .semantics {
                    customActions = listOf(
                        CustomAccessibilityAction(zoomIn) { zoomConsole(1.1f); true },
                        CustomAccessibilityAction(zoomOut) { zoomConsole(1f / 1.1f); true },
                    )
                    selection?.let { selected ->
                        val selectedText = serialSelectionText(selected.rows, selected.start, selected.end)
                        text = AnnotatedString(selectedText)
                        textSelectionRange = TextRange(0, selectedText.length)
                        copyText { copySelection() }
                    }
                }
                .clickable { if (selection != null) clearSelection() else runCatching { focusRequester.requestFocus() } }
                .onGloballyPositioned { windowPosition = it.positionInWindow() }
                .onSizeChanged { measured = it }
                .pointerInput(machine, cellWidth, cellHeight, selectionHandlesEnabled) {
                    if (!selectionHandlesEnabled || latestSelection == null) {
                        var position = Offset.Zero
                        detectDragGesturesAfterLongPress(
                            onDragStart = { start ->
                                if (latestRows.isNotEmpty()) {
                                    toolbar.hide()
                                    position = start
                                    val cell = cellAt(start, latestRows)
                                    selection = SerialSelection(latestRows, cell, cell)
                                }
                            },
                            onDrag = { change, amount ->
                                change.consume()
                                position += amount
                                selection = selection?.let { it.copy(end = cellAt(position, it.rows)) }
                            },
                            onDragEnd = {
                                if (selection != null) {
                                    selectionHandlesEnabled = true
                                    val anchor = windowPosition + position
                                    toolbar.showMenu(Rect(anchor.x, anchor.y, anchor.x + 1f, anchor.y + cellHeight),
                                        onCopyRequested = { copySelection() }, onPasteRequested = { pasteClipboard() })
                                }
                            },
                        )
                    } else {
                        val touchSize = with(density) { 48.dp.toPx() }
                        awaitEachGesture {
                            val down = awaitFirstDown(requireUnconsumed = false)
                            val currentSelection = latestSelection
                            val handle = currentSelection?.let {
                                serialSelectionHandleAtPoint(it, down.position, cellWidth, cellHeight, touchSize, measured)
                            }
                            if (handle != null) {
                                val endpoint = handle.isStart
                                val fingerOffset = down.position - serialSelectionHandleReferencePoint(currentSelection, handle, cellWidth, cellHeight)
                                var lastCell: SerialCell? = null
                                val drag = awaitTouchSlopOrCancellation(down.id) { change, _ ->
                                    change.consume()
                                    val target = change.position - fingerOffset
                                    latestSelection?.let { current ->
                                        val cell = cellAt(target, current.rows)
                                        lastCell = cell
                                        selection = serialMoveSelectionHandle(current, endpoint, cell)
                                    }
                                }
                                if (drag != null) {
                                    var released = false
                                    while (!released) {
                                        val event = awaitPointerEvent()
                                        val change = event.changes.firstOrNull { it.id == down.id } ?: break
                                        if (!change.pressed) {
                                            change.consume()
                                            released = true
                                        } else if (change.positionChange() != Offset.Zero) {
                                            change.consume()
                                            latestSelection?.let { current ->
                                                val cell = cellAt(change.position - fingerOffset, current.rows)
                                                lastCell = cell
                                                selection = serialMoveSelectionHandle(current, endpoint, cell)
                                            }
                                        }
                                    }
                                    val current = latestSelection
                                    val cell = lastCell
                                    if (current != null && cell != null) {
                                        val moved = serialMoveSelectionHandle(current, endpoint, cell)
                                        selection = moved
                                        val movedHandle = serialSelectionHandleAnchors(moved, cellWidth, cellHeight).firstOrNull { it.isStart == endpoint }
                                        if (movedHandle != null) {
                                            val anchor = windowPosition + movedHandle.position
                                            toolbar.showMenu(Rect(anchor.x, anchor.y, anchor.x + 1f, anchor.y + cellHeight),
                                                onCopyRequested = { copySelection() }, onPasteRequested = { pasteClipboard() })
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                .pointerInput(terminal, selection != null) {
                    if (selection != null) return@pointerInput
                    var remainder = 0f
                    detectTransformGestures { _, pan, zoom, _ ->
                        if (zoom != 1f) {
                            remainder = 0f
                            zoomConsole(zoom)
                        } else {
                            remainder += pan.y
                            val lines = (remainder / currentCellHeight).toInt()
                            if (lines != 0) {
                                terminal?.scroll(-lines)
                                remainder -= lines * currentCellHeight
                            }
                        }
                    }
                },
        ) {
            Canvas(
                Modifier.fillMaxSize().testTag("serial-terminal").semantics {
                    contentDescription = (selection?.rows ?: rows).joinToString("\n") { row -> row.joinToString("") { it.text } }
                    selection?.let { selected ->
                        val selectedText = serialSelectionText(selected.rows, selected.start, selected.end)
                        text = AnnotatedString(selectedText)
                        textSelectionRange = TextRange(0, selectedText.length)
                        copyText { copySelection() }
                    }
                    hideFromAccessibility()
                    pasteText { pasteClipboard() }
                },
            ) {
                val paint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
                    textSize = with(density) { terminalFont.toPx() }
                    typeface = face
                }
                val baseline = metrics.baseline
                val selected = selection
                val shownRows = selected?.rows ?: rows
                val first = selected?.let { if (it.start.row < it.end.row || it.start.row == it.end.row && it.start.col <= it.end.col) it.start else it.end }
                val last = selected?.let { if (it.start == first) it.end else it.start }
                shownRows.forEachIndexed { rowIndex, row ->
                    row.forEachIndexed { colIndex, cell ->
                        val x = colIndex * cellWidth
                        val y = rowIndex * cellHeight
                        val glyphCol = if (cell.continuation) colIndex - 1 else colIndex
                        val isSelected = first != null && last != null &&
                            (rowIndex > first.row || rowIndex == first.row && glyphCol >= first.col) &&
                            (rowIndex < last.row || rowIndex == last.row && glyphCol <= last.col)
                        val isCursor = cursorVisible && selected == null && scrollOffset == 0u && cursor == (rowIndex to colIndex)
                        var foreground = color(cell.fg, terminalForeground)
                        var background = color(cell.bg, terminalBackground)
                        if (cell.inverse xor (isCursor || isSelected)) foreground = background.also { background = foreground }
                        if (background != terminalBackground) {
                            paint.color = background.toArgb()
                            drawContext.canvas.nativeCanvas.drawRect(x, y, x + cellWidth, y + cellHeight, paint)
                        }
                        if (!cell.continuation && cell.text.isNotEmpty()) {
                            paint.color = foreground.toArgb()
                            paint.alpha = if (cell.dim) 150 else 255
                            paint.typeface = styledFaces[(if (cell.bold) Typeface.BOLD else 0) or (if (cell.italic) Typeface.ITALIC else 0)]
                            val canvas = drawContext.canvas.nativeCanvas
                            val saved = canvas.save()
                            canvas.clipRect(x, y, x + cellWidth * if (cell.wide) 2 else 1, y + cellHeight)
                            canvas.drawText(cell.text, x, y + baseline, paint)
                            canvas.restoreToCount(saved)
                            if (cell.underline) {
                                paint.strokeWidth = 1f
                                drawContext.canvas.nativeCanvas.drawLine(x, y + cellHeight - 1f, x + cellWidth * if (cell.wide) 2 else 1, y + cellHeight - 1f, paint)
                            }
                        }
                    }
                }
                selection?.let { selected ->
                    serialSelectionHandleAnchors(selected, cellWidth, cellHeight).forEachIndexed { index, handle ->
                        val image = if (index == 0) leftSelectionHandle else rightSelectionHandle
                        if (image == null) {
                            drawCircle(selectionHandleColor, 12.dp.toPx(), handle.position)
                        } else {
                            val width = image.intrinsicWidth.takeIf { it > 0 }?.toFloat() ?: 24.dp.toPx()
                            val height = image.intrinsicHeight.takeIf { it > 0 }?.toFloat() ?: 32.dp.toPx()
                            val native = drawContext.canvas.nativeCanvas
                            val save = native.save()
                            image.setBounds(
                                (handle.position.x - width / 2).roundToInt(),
                                (handle.position.y - height / 2).roundToInt(),
                                (handle.position.x + width / 2).roundToInt(),
                                (handle.position.y + height / 2).roundToInt(),
                            )
                            image.draw(native)
                            native.restoreToCount(save)
                        }
                    }
                }
            }
            selection?.let { selected ->
                val anchors = serialSelectionHandleAnchors(selected, cellWidth, cellHeight)
                anchors.forEachIndexed { index, handle ->
                    key(handle.isStart) {
                        SelectionHandle(
                            modifier = Modifier.testTag(if (index == 0) "serial-selection-handle-left" else "serial-selection-handle-right"),
                            anchor = handle.position,
                            viewport = measured,
                            isStart = handle.isStart,
                            selection = selected,
                            startLabel = selectionStartLabel,
                            endLabel = selectionEndLabel,
                            leftActionLabel = leftLabel,
                            rightActionLabel = rightLabel,
                            cellWidth = cellWidth,
                            cellHeight = cellHeight,
                            onMove = { endpointStart, cell -> selection = selection?.let { serialMoveSelectionHandle(it, endpointStart, cell) } },
                        )
                    }
                }
            }
            if (announcement.isNotEmpty()) {
                Box(Modifier.size(1.dp).testTag("serial-announcement").semantics(mergeDescendants = true) {
                    liveRegion = LiveRegionMode.Polite
                    contentDescription = announcement
                })
            }
            (selection?.rows ?: rows).forEachIndexed { index, row ->
                val rowText = if (row.isEmpty()) "" else serialSelectionText(listOf(row), SerialCell(0, 0), SerialCell(0, row.lastIndex)).trimEnd()
                Box(Modifier.fillMaxWidth().offset(y = with(density) { (index * cellHeight).toDp() })
                    .height(with(density) { cellHeight.toDp() }).semantics(mergeDescendants = true) {
                        contentDescription = rowText
                        copyText {
                            clipboard.setPrimaryClip(ClipData.newPlainText("", rowText))
                            true
                        }
                        pasteText { pasteClipboard() }
                    })
            }
            BasicTextField(
                value = input,
                onValueChange = { next ->
                    if (inputBlocked || next.composition != null) {
                        input = next
                    } else {
                        val accepted = sendText(next.text)
                        val remaining = consoleInputAfterSend(next.text, accepted)
                        input = if (remaining.isEmpty()) TextFieldValue("") else next
                        inputBlocked = !accepted && remaining.isNotEmpty()
                    }
                },
                modifier = Modifier.offset(x = (-100).dp, y = (-100).dp).size(1.dp).alpha(0.01f).focusRequester(focusRequester).testTag("serial-input")
                    .onFocusChanged { inputFocused = it.isFocused }
                    .onPreviewKeyEvent { event ->
                        val keyEvent = event.nativeKeyEvent
                        if (keyEvent.action != KeyEvent.ACTION_DOWN) return@onPreviewKeyEvent false
                        val scroll = serialScrollLines(keyEvent.keyCode, keyEvent.isShiftPressed, grid?.rows ?: 1)
                        if (scroll != null) {
                            clearSelection()
                            terminal?.scroll(scroll)
                            return@onPreviewKeyEvent true
                        }
                        val stroke = serialKey(
                            keyEvent.keyCode,
                            keyEvent.unicodeChar,
                            keyEvent.isShiftPressed,
                            keyEvent.isCtrlPressed,
                            keyEvent.isAltPressed,
                        ) ?: return@onPreviewKeyEvent false
                        send(stroke)
                        true
                    },
                textStyle = TextStyle(color = Color.Transparent),
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Text, imeAction = ImeAction.None),
                singleLine = true,
            )
            disconnected?.let { message ->
                Text(message, modifier = Modifier.align(Alignment.TopStart).fillMaxWidth()
                    .background(MaterialTheme.colorScheme.errorContainer).padding(8.dp),
                    color = MaterialTheme.colorScheme.onErrorContainer, maxLines = 1)
            }
            (inputError ?: error)?.let { message ->
                Column(Modifier.align(Alignment.BottomStart).fillMaxWidth().background(MaterialTheme.colorScheme.errorContainer).padding(8.dp)) {
                    Text(message, color = MaterialTheme.colorScheme.onErrorContainer)
                    if (inputBlocked) {
                        OutlinedTextField(value = input, onValueChange = { input = it }, modifier = Modifier.fillMaxWidth(), maxLines = 3)
                    }
                    Row {
                        if (inputBlocked && resources.writer?.isFailed == false) {
                            TextButton(onClick = {
                                inputBlocked = false
                                if (sendText(input.text)) { input = TextFieldValue(""); inputError = null }
                                else inputBlocked = true
                            }) { Text(origamiGuestLabel(OrigamiGuestLabel.RETRY)) }
                        }
                        if (!inputBlocked && resources.writer?.isFailed != true && inputError != null) {
                            TextButton(onClick = { inputError = null }) { Text(origamiUiString(OrigamiUiString.OK)) }
                        }
                    }
                }
            }
        }
        Row(
            Modifier.fillMaxWidth().background(MaterialTheme.colorScheme.surfaceContainer)
                .horizontalScroll(rememberScrollState()).padding(horizontal = 8.dp, vertical = 4.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            KeyButton(origamiKeyCap(OrigamiKeyName.ENTER)) { send(SerialKeyStroke(OrigamiTerminalKey.Enter)) }
            KeyButton(origamiKeyCap(OrigamiKeyName.ESC)) { send(SerialKeyStroke(OrigamiTerminalKey.Escape)) }
            KeyButton(origamiKeyCap(OrigamiKeyName.TAB)) { send(SerialKeyStroke(OrigamiTerminalKey.Tab)) }
            KeyButton(origamiKeyCap(OrigamiKeyName.CTRL_C)) { send(SerialKeyStroke(OrigamiTerminalKey.Text("c"), ctrl = true)) }
        }
    }
}
@Composable
private fun KeyButton(label: String, action: () -> Unit) {
    Button(onClick = action, modifier = Modifier.height(48.dp), shape = RoundedCornerShape(4.dp)) {
        Text(label)
    }
}
private fun color(value: OrigamiTerminalColour, default: Color): Color = when (value) {
    OrigamiTerminalColour.Default -> default
    is OrigamiTerminalColour.Rgb -> Color(value.r.toInt(), value.g.toInt(), value.b.toInt())
    is OrigamiTerminalColour.Indexed -> ansiColor(value.index.toInt())
}
private fun platformSelectionHandle(context: Context, attribute: Int): Drawable? {
    val values = context.obtainStyledAttributes(intArrayOf(attribute))
    val resource = try { values.getResourceId(0, 0) } finally { values.recycle() }
    return if (resource == 0) null else context.getDrawable(resource)?.mutate()
}

@Composable
private fun SelectionHandle(
    modifier: Modifier,
    anchor: Offset,
    viewport: IntSize,
    isStart: Boolean,
    selection: SerialSelection,
    startLabel: String,
    endLabel: String,
    leftActionLabel: String,
    rightActionLabel: String,
    cellWidth: Float,
    cellHeight: Float,
    onMove: (isStart: Boolean, SerialCell) -> Unit,
) {
    val density = LocalDensity.current
    val touchSize = 48.dp
    val touchSizePx = with(density) { touchSize.toPx() }
    val origin = serialHandleTouchOrigin(anchor, touchSizePx, viewport)
    val latestSelection by rememberUpdatedState(selection)
    val latestOnMove by rememberUpdatedState(onMove)
    Box(
        modifier.offset { IntOffset(origin.x.roundToInt(), origin.y.roundToInt()) }.size(touchSize)
            .semantics {
                contentDescription = if (isStart) startLabel else endLabel
                customActions = listOf(
                    CustomAccessibilityAction(leftActionLabel) {
                        latestSelection?.let { current ->
                            val endpoint = if (isStart) current.start else current.end
                            latestOnMove(isStart, serialAdjacentCell(current.rows, endpoint, -1))
                        }
                        true
                    },
                    CustomAccessibilityAction(rightActionLabel) {
                        latestSelection?.let { current ->
                            val endpoint = if (isStart) current.start else current.end
                            latestOnMove(isStart, serialAdjacentCell(current.rows, endpoint, 1))
                        }
                        true
                    },
                )
            }
            .focusable(),
    )
}

internal fun ansiColor(index: Int): Color {
    val base = listOf(0x000000, 0xCD0000, 0x00CD00, 0xCDCD00, 0x0000EE, 0xCD00CD, 0x00CDCD, 0xE5E5E5,
        0x7F7F7F, 0xFF0000, 0x00FF00, 0xFFFF00, 0x5C5CFF, 0xFF00FF, 0x00FFFF, 0xFFFFFF)
    val rgb = when (index) {
        in 0..15 -> base[index]
        in 16..231 -> {
            val n = index - 16
            val scale = intArrayOf(0, 95, 135, 175, 215, 255)
            (scale[n / 36] shl 16) or (scale[(n / 6) % 6] shl 8) or scale[n % 6]
        }
        in 232..255 -> {
            val level = 8 + (index - 232) * 10
            (level shl 16) or (level shl 8) or level
        }
        else -> 0xFFFFFF
    }
    return Color(0xFF000000.toInt() or rgb)
}
