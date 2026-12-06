package fans.irix.origami

import android.os.Build
import android.os.Handler
import android.os.Looper
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.View
import android.view.ViewConfiguration
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.RejectedExecutionException
import java.util.concurrent.ThreadPoolExecutor
import java.util.concurrent.TimeUnit
import kotlin.math.roundToInt
import uniffi.origami_ffi.OrigamiKey
import uniffi.origami_ffi.OrigamiMachine
import uniffi.origami_ffi.OrigamiPointer
import uniffi.origami_ffi.OrigamiPointerButton
import uniffi.origami_ffi.OrigamiPlatform
import uniffi.origami_ffi.origamiCaptureHint
import uniffi.origami_ffi.origamiKeyFromEvdev
import uniffi.origami_ffi.origamiTypedTextProblem

internal interface GuestInputTarget {
    fun sendKey(key: OrigamiKey, down: Boolean)
    fun sendPointer(event: OrigamiPointer)
    fun releaseAllKeys()
}

internal sealed interface GuestInputCommand {
    data class Pointer(val event: OrigamiPointer) : GuestInputCommand
    data object ReleaseAll : GuestInputCommand
}

internal class GuestFullscreenKeys {
    private val held = mutableSetOf<Pair<Int, Int>>()

    fun handle(event: KeyEvent, guestVisible: Boolean, onToggle: () -> Unit): Boolean {
        val code = event.keyCode
        if ((code != KeyEvent.KEYCODE_F11 && code != KeyEvent.KEYCODE_ENTER) ||
            (event.flags and KeyEvent.FLAG_SOFT_KEYBOARD) != 0) return false
        val key = event.deviceId to code
        if (event.action == KeyEvent.ACTION_UP) return held.remove(key)
        if (event.action != KeyEvent.ACTION_DOWN) return false
        if (event.repeatCount != 0) return key in held
        held.remove(key)
        val shortcut = if (code == KeyEvent.KEYCODE_F11) event.hasNoModifiers()
            else event.hasModifiers(KeyEvent.META_CTRL_ON or KeyEvent.META_ALT_ON)
        if (!guestVisible || !shortcut) return false
        held.add(key)
        onToggle()
        return true
    }
}

internal class GuestTouchGestures(
    private val touchSlop: Float,
    private val scrollFactor: Float,
    private val density: Float = 1f,
) {
    private var active = false
    private var leftDown = false
    private var moved = false
    private var consumed = false
    private var twoFinger = false
    private var startX = 0f
    private var startY = 0f
    private var lastX = 0f
    private var lastY = 0f
    private var remainderX = 0f
    private var remainderY = 0f
    private var multiMoved = false
    private var multiStartY = 0f
    private var twoFingerScrolling = false
    private var fingers = 1
    private var dragCandidate = false
    private var lastTap = Long.MIN_VALUE
    private var lastTime = 0L
    private var previousTwoFingerY = 0f
    private var scrollRemainder = 0f

    val longPressEligible: Boolean
        get() = active && !moved && !consumed && !twoFinger

    init {
        require(touchSlop >= 0f)
        require(scrollFactor > 0f)
    }

    fun down(x: Float, y: Float, time: Long = 0): List<GuestInputCommand> {
        val drag = lastTap != Long.MIN_VALUE && time >= lastTap && time - lastTap <= 300
        reset()
        dragCandidate = drag
        lastTime = time
        active = true
        leftDown = false
        startX = x
        startY = y
        lastX = x
        lastY = y
        return emptyList()
    }

    fun move(x: Float, y: Float, time: Long = lastTime): List<GuestInputCommand> {
        if (!active || (consumed && !leftDown) || twoFinger) return emptyList()
        val distance = kotlin.math.hypot((x - startX).toDouble(), (y - startY).toDouble())
        val commands = mutableListOf<GuestInputCommand>()
        if (distance > touchSlop && !moved) {
            moved = true
            if (dragCandidate) {
                leftDown = true
                commands += pointer(OrigamiPointer.Button(OrigamiPointerButton.LEFT, true))
            }
        }
        val rawX = x - lastX
        val rawY = y - lastY
        val elapsed = time - lastTime
        val speed = if (elapsed > 0) kotlin.math.hypot(rawX.toDouble(), rawY.toDouble()).toFloat() / density / elapsed else 0f
        val gain = 1f + 2f * ((speed - 0.3f) / 1.2f).coerceIn(0f, 1f)
        val dx = rawX * gain + remainderX
        val dy = rawY * gain + remainderY
        lastX = x
        lastY = y
        lastTime = time
        val ix = dx.roundToInt()
        val iy = dy.roundToInt()
        remainderX = dx - ix
        remainderY = dy - iy
        if (ix != 0 || iy != 0) commands += pointer(OrigamiPointer.Move(ix, iy))
        return commands
    }

    fun longPress(): List<GuestInputCommand> {
        if (!longPressEligible) return emptyList()
        leftDown = true
        consumed = true
        return listOf(pointer(OrigamiPointer.Button(OrigamiPointerButton.LEFT, true)))
    }

    fun secondFingerDown(firstY: Float, secondY: Float): List<GuestInputCommand> {
        if (!active || twoFinger) return emptyList()
        twoFinger = true
        consumed = true
        moved = true
        multiMoved = false
        twoFingerScrolling = false
        previousTwoFingerY = (firstY + secondY) / 2f
        multiStartY = previousTwoFingerY
        fingers = 2
        scrollRemainder = 0f
        if (!leftDown) return emptyList()
        leftDown = false
        return listOf(pointer(OrigamiPointer.Button(OrigamiPointerButton.LEFT, false)))
    }

    fun twoFingerMove(averageY: Float): List<GuestInputCommand> {
        if (!active || !twoFinger) return emptyList()
        if (!twoFingerScrolling && kotlin.math.abs(averageY - multiStartY) > touchSlop) {
            multiMoved = true
            twoFingerScrolling = true
            previousTwoFingerY = multiStartY
        }
        if (!twoFingerScrolling) return emptyList()
        scrollRemainder -= (averageY - previousTwoFingerY) / scrollFactor
        previousTwoFingerY = averageY
        val notches = scrollRemainder.toInt()
        scrollRemainder -= notches
        return if (notches != 0) listOf(pointer(OrigamiPointer.Wheel(notches))) else emptyList()
    }

    fun secondFingerUp(): List<GuestInputCommand> {
        val click = active && twoFinger && fingers == 2 && !multiMoved
        twoFinger = false
        consumed = true
        return if (click) listOf(
            pointer(OrigamiPointer.Button(OrigamiPointerButton.RIGHT, true)),
            pointer(OrigamiPointer.Button(OrigamiPointerButton.RIGHT, false)),
        ) else emptyList()
    }

    fun consumeMultiGesture() { multiMoved = true; consumed = true; twoFinger = false }

    fun thirdFingerDown() { fingers = 3; twoFinger = false; consumed = true }

    fun up(time: Long = lastTime): List<GuestInputCommand> {
        val events = when {
            active && fingers == 3 && !multiMoved -> listOf(pointer(OrigamiPointer.Button(OrigamiPointerButton.MIDDLE, true)), pointer(OrigamiPointer.Button(OrigamiPointerButton.MIDDLE, false)))
            leftDown -> listOf(pointer(OrigamiPointer.Button(OrigamiPointerButton.LEFT, false)))
            active && !moved && !consumed -> listOf(
                pointer(OrigamiPointer.Button(OrigamiPointerButton.LEFT, true)),
                pointer(OrigamiPointer.Button(OrigamiPointerButton.LEFT, false)),
            )
            else -> emptyList()
        }
        if (active && !moved && !consumed && !leftDown) lastTap = time else if (moved) lastTap = Long.MIN_VALUE
        reset()
        return events
    }

    fun cancelPointer(): List<GuestInputCommand> {
        val commands = if (leftDown) listOf(pointer(OrigamiPointer.Button(OrigamiPointerButton.LEFT, false))) else emptyList()
        reset()
        return commands
    }

    fun cancel(): List<GuestInputCommand> {
        reset()
        return listOf(GuestInputCommand.ReleaseAll)
    }

    private fun reset() {
        active = false
        leftDown = false
        moved = false
        consumed = false
        twoFinger = false
        fingers = 1
        dragCandidate = false
        remainderX = 0f
        remainderY = 0f
        scrollRemainder = 0f
    }

    private fun pointer(event: OrigamiPointer) = GuestInputCommand.Pointer(event)
}

internal class GuestInputController(private val target: GuestInputTarget) {
    private val physicalKeys = mutableMapOf<Int, MutableSet<OrigamiKey>>()
    private val virtualKeys = mutableSetOf<OrigamiKey>()

    private fun physicalHeld(key: OrigamiKey) = physicalKeys.values.any { key in it }

    fun key(keyCode: Int, down: Boolean): Boolean = guestKey(keyCode)?.let { physicalKey(it, down) } ?: false

    fun physicalKey(key: OrigamiKey, down: Boolean, deviceId: Int = 0): Boolean {
        val source = if (down) physicalKeys.getOrPut(deviceId) { mutableSetOf() }
            else physicalKeys[deviceId] ?: return true
        if (down) {
            val held = physicalHeld(key) || key in virtualKeys
            val added = source.add(key)
            if (!held || (!added && key !in virtualKeys)) target.sendKey(key, true)
        } else if (source.remove(key)) {
            if (source.isEmpty()) physicalKeys.remove(deviceId)
            if (!physicalHeld(key) && key !in virtualKeys) target.sendKey(key, false)
        }
        return true
    }

    fun virtualKey(keyCode: Int, down: Boolean): Boolean {
        val key = guestKey(keyCode) ?: return false
        if (down) {
            val held = physicalHeld(key)
            if (virtualKeys.add(key) && !held) target.sendKey(key, true)
        } else if (virtualKeys.remove(key) && !physicalHeld(key)) {
            target.sendKey(key, false)
        }
        return true
    }

    fun tapKey(keyCode: Int): Boolean {
        val key = guestKey(keyCode) ?: return false
        if (!physicalHeld(key) && key !in virtualKeys) {
            target.sendKey(key, true)
            target.sendKey(key, false)
        }
        return true
    }

    fun reassertKeys() {
        (physicalKeys.values.flatten().toSet() + virtualKeys).forEach { target.sendKey(it, true) }
    }

    fun move(dx: Int, dy: Int) {
        if (dx != 0 || dy != 0) target.sendPointer(OrigamiPointer.Move(dx, dy))
    }

    fun button(button: OrigamiPointerButton, down: Boolean) {
        target.sendPointer(OrigamiPointer.Button(button, down))
    }

    fun pointer(event: OrigamiPointer) = target.sendPointer(event)

    fun wheel(notches: Int) {
        if (notches != 0) target.sendPointer(OrigamiPointer.Wheel(notches))
    }

    fun releaseAll() {
        try { target.releaseAllKeys() } finally { physicalKeys.clear(); virtualKeys.clear() }
    }
}

private class GuestInputTask(private val action: () -> Unit, private val onDiscard: () -> Unit) : Runnable {
    override fun run() = action()
    fun discard() = onDiscard()
}

class GuestInput(
    private val machine: OrigamiMachine,
    private val onError: (Exception) -> Unit = {},
    private val isCurrent: () -> Boolean = { true },
    private val onCaptureChange: (Boolean) -> Unit = {},
    private val onPointerCaptureHint: (String) -> Unit = {},
) {
    internal var consumeLatchedModifiers: (() -> List<Int>)? = null
    internal var onInputFocusLost: (() -> Unit)? = null
    internal var touchExplorationEnabled: Boolean = false
        set(value) {
            if (field != value && value) {
                main.removeCallbacks(longPress)
                pendingTwoTap?.let(main::removeCallbacks)
                pendingTwoTap = null
                if (::touchGestures.isInitialized) dispatchTouch(touchGestures.cancelPointer())
                releaseDirect()
                directTapPoints.clear()
                directThreeFinger = false
                multiConsumed = false
                multiAborted = false
            }
            field = value
        }
    private val main = Handler(Looper.getMainLooper())
    private val queueLock = Any()
    private val worker: ThreadPoolExecutor = ThreadPoolExecutor(
        1, 1, 0, TimeUnit.MILLISECONDS, ArrayBlockingQueue(256),
    ) { task -> Thread(task, "origami-input").apply { isDaemon = true } }
    private val controller = GuestInputController(object : GuestInputTarget {
        override fun sendKey(key: OrigamiKey, down: Boolean) = machine.sendKey(key, down)
        override fun sendPointer(event: OrigamiPointer) = machine.sendPointer(event)
        override fun releaseAllKeys() { machine.releaseAllKeys() }
    })
    private var view: View? = null
    private lateinit var touchGestures: GuestTouchGestures
    private var relativeRemainderX = 0f
    private var relativeRemainderY = 0f
    private var wheelRemainder = 0f
    private val heldPointerButtons = mutableSetOf<OrigamiPointerButton>()
    private var detached = false
    private var suspended = false
    internal var pointerMode: AndroidTouchMode = AndroidTouchMode.TRACKPAD
        set(value) {
            if (field != value) {
                releaseForFocusLoss()
                field = value
            }
        }
    internal var mouseMode: AndroidMouseMode = AndroidMouseMode.FOLLOW
        set(value) {
            if (field != value) {
                field = value
                view?.releasePointerCapture()
                setCursorHidden(false)
                releaseForFocusLoss()
            }
        }
    internal var pointerCaptured: Boolean = false
        private set
    var guestWidth: Int = 0
        set(value) {
            if (field != value) { field = value; (view as? FrameSurface)?.syncPicture() }
        }
    var guestHeight: Int = 0
        set(value) {
            if (field != value) { field = value; (view as? FrameSurface)?.syncPicture() }
        }
    private var directStart: Pair<Float, Float>? = null
    private var directButton: OrigamiPointerButton? = null
    private val directTapPoints = mutableMapOf<Int, Pair<Float, Float>>()
    private var directThreeFinger = false
    private var multiX = 0f
    private var multiY = 0f
    private var multiSpan = 0f
    private var multiStartX = 0f
    private var multiStartY = 0f
    private var multiStartSpan = 0f
    private var multiConsumed = false
    private var multiAborted = false
    private var lastTwoTap = Long.MIN_VALUE
    private var pendingTwoTap: Runnable? = null

    fun mouseButton(button: OrigamiPointerButton, down: Boolean) {
        sendPointerButton(OrigamiPointer.Button(button, down))
    }
    private val longPress = Runnable {
        if (pointerMode == AndroidTouchMode.DIRECT) {
            if (directStart != null && directButton == null) {
                directTapPoints.clear()
                pressDirect(OrigamiPointerButton.RIGHT)
            }
        } else if (::touchGestures.isInitialized) dispatchTouch(touchGestures.longPress())
    }

    private val releaseChord = GuestMouseReleaseChord()
    private val keyListener = View.OnKeyListener { _, keyCode, event ->
        if (releaseChord.handle(event.action, keyCode, event.repeatCount, pointerCaptured)) {
            if (releaseChord.shouldRelease) view?.releasePointerCapture()
            return@OnKeyListener true
        }
        if (releaseChord.consumeMatchingRelease(event.action, keyCode)) return@OnKeyListener true
        keyEvent(event)
    }
    private val touchListener = View.OnTouchListener { _, event -> handleTouch(event) }
    private val hoverListener = View.OnHoverListener { _, event ->
        if (isMouseOrTouchpad(event)) handleGenericMotion(event) else false
    }
    private val capturedPointerListener = View.OnCapturedPointerListener { _, event -> handleCaptured(event) }
    private val genericMotionListener = View.OnGenericMotionListener { _, event -> handleGenericMotion(event) }
    private val focusListener = View.OnFocusChangeListener { _, hasFocus ->
        if (!hasFocus) onWindowFocusLost()
    }

    fun attach(targetView: View) {
        check(!detached) { "GuestInput is detached" }
        check(view == null) { "GuestInput is already attached" }
        view = targetView
        val configuration = ViewConfiguration.get(targetView.context)
        touchGestures = GuestTouchGestures(
            configuration.scaledTouchSlop.toFloat(),
            configuration.scaledVerticalScrollFactor,
            targetView.resources.displayMetrics.density,
        )
        targetView.isFocusable = true
        targetView.isFocusableInTouchMode = true
        targetView.setOnKeyListener(keyListener)
        targetView.setOnTouchListener(touchListener)
        targetView.setOnHoverListener(hoverListener)
        targetView.setOnCapturedPointerListener(capturedPointerListener)
        targetView.setOnGenericMotionListener(genericMotionListener)
        targetView.onFocusChangeListener = focusListener
    }

    fun virtualKeyEvent(keyCode: Int, down: Boolean): Boolean {
        if (guestKey(keyCode) == null) return false
        return dispatch { controller.virtualKey(keyCode, down) }
    }

    fun keyEvent(event: KeyEvent): Boolean {
        val down = when (event.action) {
            KeyEvent.ACTION_DOWN -> true
            KeyEvent.ACTION_UP -> false
            else -> return false
        }
        val virtual = event.deviceId < 0 || (event.flags and KeyEvent.FLAG_SOFT_KEYBOARD) != 0
        val key = guestKeyForEvent(event.keyCode, event.scanCode, virtual, ::origamiKeyFromEvdev) ?: return false
        return physicalKeyEvent(key, down, event.deviceId)
    }

    fun keyEvent(keyCode: Int, down: Boolean): Boolean =
        guestKey(keyCode)?.let { physicalKeyEvent(it, down, 0) } ?: false

    private fun physicalKeyEvent(key: OrigamiKey, down: Boolean, deviceId: Int): Boolean =
        dispatchWithLatches(down && !isModifierKey(key)) { latched ->
            try { controller.physicalKey(key, down, deviceId) } finally {
                latched.forEach { controller.virtualKey(it, false) }
            }
        }

    fun releaseAllKeys(): Boolean = synchronized(queueLock) {
        if (detached || suspended || !isCurrent()) return false
        onInputFocusLost?.invoke()
        dispatch { controller.releaseAll() }
    }

    fun typeText(text: String, onComplete: (Boolean) -> Unit = {}): Boolean {
        if (origamiTypedTextProblem(text) != null) return false
        val discarded = { main.post { onComplete(false) }; Unit }
        if (text.isEmpty()) return dispatch(discarded) { main.post { onComplete(true) } }
        return dispatchWithLatches(true, discarded) { latched ->
            var failure: Throwable? = null
            try { machine.typeText(text) } catch (error: Throwable) { failure = error }
            try { controller.reassertKeys() } catch (error: Throwable) { if (failure == null) failure = error }
            try { latched.forEach { controller.virtualKey(it, false) } } catch (error: Throwable) { if (failure == null) failure = error }
            val ok = failure == null
            main.post { onComplete(ok) }
            failure?.let { throw it }
        }
    }

    /** Sends a mapped key press and release in one ordered worker task. */
    fun tapKey(keyCode: Int): Boolean {
        if (guestKey(keyCode) == null) return false
        return dispatchWithLatches(!isModifierKey(keyCode)) { latched ->
            try { controller.tapKey(keyCode) } finally {
                latched.forEach { controller.virtualKey(it, false) }
            }
        }
    }

    /** Call from a visible user action; attachment alone never captures the pointer. */
    fun requestPointerCapture(): Boolean {
        val target = view ?: return false
        if (!target.hasFocus()) return false
        target.requestPointerCapture()
        return true
    }

    fun onWindowFocusLost() {
        pendingTwoTap?.let(main::removeCallbacks)
        pendingTwoTap = null
        lastTwoTap = Long.MIN_VALUE
        view?.releasePointerCapture()
        releaseChord.reset()
        setCursorHidden(false)
        releaseForFocusLoss()
    }

    fun onPointerCaptureChanged(hasCapture: Boolean) {
        if (pointerCaptured == hasCapture) return
        pointerCaptured = hasCapture
        if (hasCapture) releaseChord.reset()
        setCursorHidden(hasCapture || mouseMode == AndroidMouseMode.FOLLOW)
        onCaptureChange(hasCapture)
        if (hasCapture) onPointerCaptureHint(origamiCaptureHint(OrigamiPlatform.ANDROID))
        if (!hasCapture) releaseForFocusLoss()
    }

    /** The completion runs on the main thread after the guest has received release-all. */
    fun detach(onReleased: () -> Unit) {
        synchronized(queueLock) {
            if (detached) return
            detached = true
        }
        pendingTwoTap?.let(main::removeCallbacks)
        pendingTwoTap = null
        main.removeCallbacks(longPress)
        val oldView = view
        view = null
        oldView?.let {
            it.releasePointerCapture()
            it.setOnKeyListener(null)
            it.setOnTouchListener(null)
            it.setOnHoverListener(null)
            it.setOnCapturedPointerListener(null)
            it.setOnGenericMotionListener(null)
            it.onFocusChangeListener = null
        }
        synchronized(queueLock) {
            discardQueued()
            val buttons = heldPointerButtons.toList()
            heldPointerButtons.clear()
            worker.execute {
                buttons.forEach { runCatching { controller.button(it, false) }.onFailure(::report) }
                runCatching { controller.releaseAll() }.onFailure(::report)
                worker.shutdown()
                main.post(onReleased)
            }
        }
    }

    fun setSuspended(value: Boolean) {
        synchronized(queueLock) {
            if (detached || suspended == value) return
            if (value) {
                discardQueued()
                onWindowFocusLost()
            }
            suspended = value
        }
    }

    private fun dispatchWithLatches(
        consume: Boolean,
        onDiscard: () -> Unit = {},
        action: (List<Int>) -> Any?,
    ): Boolean = synchronized(queueLock) {
        if (detached || suspended || !isCurrent()) return false
        val latched = if (consume) consumeLatchedModifiers?.invoke().orEmpty() else emptyList()
        dispatch(onDiscard) { action(latched) }
    }

    private fun discardQueued() {
        val dropped = mutableListOf<Runnable>()
        worker.queue.drainTo(dropped)
        dropped.filterIsInstance<GuestInputTask>().forEach { it.discard() }
    }

    private fun dispatch(onDiscard: () -> Unit = {}, action: () -> Any?): Boolean {
        synchronized(queueLock) {
            if (detached || suspended || !isCurrent()) return false
            fun task(releaseFirst: Boolean) = GuestInputTask({
                if (!isCurrent()) {
                    onDiscard()
                } else {
                    if (releaseFirst) runCatching { controller.releaseAll() }.onFailure(::report)
                    runCatching(action).onFailure(::report)
                }
            }, onDiscard)
            try {
                worker.execute(task(false))
            } catch (_: RejectedExecutionException) {
                discardQueued()
                if (Looper.myLooper() == Looper.getMainLooper()) onInputFocusLost?.invoke()
                else main.post { onInputFocusLost?.invoke() }
                worker.execute(task(true))
                report(IllegalStateException("Guest input backlog overflowed; released held input"))
            }
            return true
        }
    }

    private fun dispatchTouch(commands: List<GuestInputCommand>) {
        if (commands.isEmpty()) return
        dispatch {
            commands.forEach { command ->
                when (command) {
                    is GuestInputCommand.Pointer -> controller.pointer(command.event)
                    GuestInputCommand.ReleaseAll -> controller.releaseAll()
                }
            }
        }
    }

    private fun report(failure: Throwable) {
        val exception = failure as? Exception ?: RuntimeException(failure)
        main.post { onError(exception) }
    }

    private fun releaseForFocusLoss() {
        onInputFocusLost?.invoke()
        main.removeCallbacks(longPress)
        directStart = null
        directButton = null
        directTapPoints.clear()
        directThreeFinger = false
        if (pointerMode == AndroidTouchMode.DIRECT) {
            pendingTwoTap?.let(main::removeCallbacks)
            pendingTwoTap = null
            multiConsumed = false
            multiAborted = false
        }
        relativeRemainderX = 0f
        relativeRemainderY = 0f
        wheelRemainder = 0f
        heldPointerButtons.toList().forEach { button -> dispatch { controller.button(button, false) } }
        heldPointerButtons.clear()
        if (::touchGestures.isInitialized) dispatchTouch(touchGestures.cancel())
        else dispatch { controller.releaseAll() }
    }

    /** Touch drag acts like a relative trackpad; no screen-to-head mapping is assumed. */
    private fun handleTouch(event: MotionEvent): Boolean {
        if (isMouseOrTouchpad(event)) return handleMouseTouch(event)
        if (event.isFromSource(InputDevice.SOURCE_STYLUS)) return handleStylus(event)
        if (!event.isFromSource(InputDevice.SOURCE_TOUCHSCREEN)) return false
        if (touchExplorationEnabled) return false
        if (!::touchGestures.isInitialized) return false
        val target = view ?: return false
        val picture = target as? FrameSurface
        if (pointerMode == AndroidTouchMode.DIRECT &&
            trackDirectTap(event, target, ViewConfiguration.get(target.context).scaledTouchSlop.toFloat())) return true
        if (multiConsumed && multiAborted) {
            if (event.actionMasked == MotionEvent.ACTION_UP || event.actionMasked == MotionEvent.ACTION_CANCEL) {
                multiConsumed = false
                multiAborted = false
            }
            return true
        }
        if (multiConsumed && event.actionMasked == MotionEvent.ACTION_MOVE && event.pointerCount < 2) return true
        if (multiConsumed && event.pointerCount > 2) {
            multiAborted = true
            cancelTouch()
            return true
        }
        if (picture != null && event.actionMasked == MotionEvent.ACTION_POINTER_DOWN && event.pointerCount == 2) {
            multiX = (event.getX(0) + event.getX(1)) / 2f
            multiY = (event.getY(0) + event.getY(1)) / 2f
            multiSpan = kotlin.math.hypot(event.getX(0) - event.getX(1), event.getY(0) - event.getY(1))
            multiStartX = multiX
            multiStartY = multiY
            multiStartSpan = multiSpan
            multiConsumed = false
            multiAborted = false
        } else if (picture != null && event.actionMasked == MotionEvent.ACTION_MOVE && event.pointerCount == 2) {
            val x = (event.getX(0) + event.getX(1)) / 2f
            val y = (event.getY(0) + event.getY(1)) / 2f
            val span = kotlin.math.hypot(event.getX(0) - event.getX(1), event.getY(0) - event.getY(1))
            val slop = ViewConfiguration.get(picture.context).scaledTouchSlop
            if (multiConsumed || kotlin.math.abs(span - multiStartSpan) > slop ||
                (picture.pictureIsZoomed() && kotlin.math.hypot(x - multiStartX, y - multiStartY) > slop)) {
                if (!multiConsumed) touchGestures.consumeMultiGesture()
                multiConsumed = true
                main.removeCallbacks(longPress)
                if (multiSpan > 0f && span > 0f) picture.zoomPicture(span / multiSpan, x, y)
                picture.panPicture(x - multiX, y - multiY)
                multiX = x
                multiY = y
                multiSpan = span
                return true
            }
        } else if (picture != null && !multiConsumed && event.actionMasked == MotionEvent.ACTION_POINTER_UP && event.pointerCount == 2) {
            val x = (event.getX(0) + event.getX(1)) / 2f
            val y = (event.getY(0) + event.getY(1)) / 2f
            val span = kotlin.math.hypot(event.getX(0) - event.getX(1), event.getY(0) - event.getY(1))
            val slop = ViewConfiguration.get(picture.context).scaledTouchSlop
            val tap = kotlin.math.hypot(x - multiStartX, y - multiStartY) <= slop &&
                kotlin.math.abs(span - multiStartSpan) <= slop
            val commands = if (pointerMode == AndroidTouchMode.TRACKPAD) touchGestures.secondFingerUp()
                else if (tap && directTapPoints.size == 2) picturePosition(picture, x, y)?.let { point -> listOf(
                    GuestInputCommand.Pointer(OrigamiPointer.At(0u, point.first, point.second)),
                    GuestInputCommand.Pointer(OrigamiPointer.Button(OrigamiPointerButton.RIGHT, true)),
                    GuestInputCommand.Pointer(OrigamiPointer.Button(OrigamiPointerButton.RIGHT, false)),
                ) } ?: emptyList() else emptyList()
            if (tap && commands.isNotEmpty()) {
                if (pendingTwoTap != null && event.eventTime - lastTwoTap <= 300) {
                    pendingTwoTap?.let(main::removeCallbacks)
                    pendingTwoTap = null
                    lastTwoTap = Long.MIN_VALUE
                    picture.pictureCommand(PictureCommand.FIT)
                } else {
                    pendingTwoTap?.let { previous ->
                        main.removeCallbacks(previous)
                        previous.run()
                    }
                    pendingTwoTap = Runnable { pendingTwoTap = null; dispatchTouch(commands) }
                    lastTwoTap = event.eventTime
                    main.postDelayed(pendingTwoTap!!, 300)
                }
            }
            return true
        } else if (multiConsumed && event.actionMasked == MotionEvent.ACTION_POINTER_UP) {
            return true
        } else if (multiConsumed && event.actionMasked == MotionEvent.ACTION_UP) {
            multiConsumed = false
            dispatchTouch(touchGestures.up(event.eventTime))
            return true
        } else if (multiConsumed && event.actionMasked == MotionEvent.ACTION_CANCEL) {
            multiConsumed = false
            cancelTouch()
            return true
        }
        if (pointerMode == AndroidTouchMode.DIRECT) return handleDirectTouch(event)
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                view?.requestFocus()
                main.removeCallbacks(longPress)
                dispatchTouch(touchGestures.down(event.x, event.y, event.eventTime))
                main.postDelayed(longPress, ViewConfiguration.getLongPressTimeout().toLong())
                return true
            }
            MotionEvent.ACTION_MOVE -> {
                if (event.pointerCount == 2) {
                    main.removeCallbacks(longPress)
                    dispatchTouch(touchGestures.twoFingerMove((event.getY(0) + event.getY(1)) / 2f))
                } else if (event.pointerCount == 1) {
                    dispatchTouch(touchGestures.move(event.x, event.y, event.eventTime))
                    if (!touchGestures.longPressEligible) main.removeCallbacks(longPress)
                } else {
                    cancelTouch()
                }
                return true
            }
            MotionEvent.ACTION_POINTER_DOWN -> {
                main.removeCallbacks(longPress)
                if (event.pointerCount == 2) {
                    dispatchTouch(touchGestures.secondFingerDown(event.getY(0), event.getY(1)))
                } else if (event.pointerCount == 3) {
                    touchGestures.thirdFingerDown()
                } else {
                    cancelTouch()
                }
                return true
            }
            MotionEvent.ACTION_POINTER_UP -> {
                if (event.pointerCount == 2) dispatchTouch(touchGestures.secondFingerUp())
                else if (event.pointerCount != 3) cancelTouch()
                return true
            }
            MotionEvent.ACTION_UP -> {
                main.removeCallbacks(longPress)
                dispatchTouch(touchGestures.up(event.eventTime))
                return true
            }
            MotionEvent.ACTION_CANCEL -> {
                cancelTouch()
                return true
            }
            else -> return false
        }
    }

    private fun trackDirectTap(event: MotionEvent, target: View, slop: Float): Boolean {
        val action = event.actionMasked
        if (action == MotionEvent.ACTION_DOWN) {
            directThreeFinger = false
            directTapPoints.clear()
            return false
        }
        if (action == MotionEvent.ACTION_POINTER_DOWN && event.pointerCount >= 3) {
            directThreeFinger = true
            if (multiConsumed || event.pointerCount > 3) directTapPoints.clear()
            multiConsumed = false
            multiAborted = false
            releaseDirect()
        }
        val added = if (action == MotionEvent.ACTION_POINTER_DOWN) event.actionIndex else -1
        if (directTapPoints.isNotEmpty()) {
            val moved = (0 until event.pointerCount).any { index ->
                if (index == added) false else {
                    val (x, y) = directTapPoints[event.getPointerId(index)] ?: return@any true
                    kotlin.math.hypot(event.getX(index) - x, event.getY(index) - y) > slop
                }
            }
            if (moved || (added >= 0 && directTapPoints.size != event.pointerCount - 1)) {
                directTapPoints.clear()
            } else if (added >= 0) {
                directTapPoints[event.getPointerId(added)] = event.getX(added) to event.getY(added)
            }
        }
        val consume = directThreeFinger
        if (action == MotionEvent.ACTION_UP || action == MotionEvent.ACTION_CANCEL) {
            if (action == MotionEvent.ACTION_UP && consume && directTapPoints.size == 3 &&
                event.eventTime - event.downTime <= ViewConfiguration.getLongPressTimeout()) {
                val points = directTapPoints.values
                val x = points.map { it.first }.average().toFloat()
                val y = points.map { it.second }.average().toFloat()
                if (sendAbsolutePointer(x, y)) {
                    pressDirect(OrigamiPointerButton.MIDDLE)
                    releaseDirect()
                }
            }
            directThreeFinger = false
            directTapPoints.clear()
        }
        return consume
    }

    private fun handleDirectTouch(event: MotionEvent): Boolean {
        val target = view ?: return false
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                target.requestFocus()
                releaseDirect()
                if (!sendAbsolutePointer(event.x, event.y)) return false
                val start = event.x to event.y
                directStart = start
                directTapPoints[event.getPointerId(0)] = start
                main.postDelayed(longPress, ViewConfiguration.getLongPressTimeout().toLong())
            }
            MotionEvent.ACTION_MOVE -> {
                val (x, y) = directStart ?: return true
                val slop = ViewConfiguration.get(target.context).scaledTouchSlop
                if (directButton == null && kotlin.math.hypot(event.x - x, event.y - y) > slop) {
                    main.removeCallbacks(longPress)
                    pressDirect(OrigamiPointerButton.LEFT)
                }
                if (directButton != null) sendAbsolutePointer(event.x, event.y)
            }
            MotionEvent.ACTION_UP -> {
                if (directStart != null && directButton == null) pressDirect(OrigamiPointerButton.LEFT)
                releaseDirect()
            }
            MotionEvent.ACTION_CANCEL, MotionEvent.ACTION_POINTER_DOWN -> releaseDirect()
            else -> return directStart != null
        }
        return true
    }

    private fun pressDirect(button: OrigamiPointerButton) {
        directButton = button
        sendPointerButton(OrigamiPointer.Button(button, true))
    }

    private fun releaseDirect() {
        main.removeCallbacks(longPress)
        directStart = null
        directButton?.let { sendPointerButton(OrigamiPointer.Button(it, false)) }
        directButton = null
    }

    private fun cancelTouch() {
        main.removeCallbacks(longPress)
        dispatchTouch(touchGestures.cancelPointer())
    }

    private fun handleCaptured(event: MotionEvent): Boolean {
        if (!pointerCaptured) return false
        when (event.actionMasked) {
            MotionEvent.ACTION_MOVE -> {
                val touchpad = isTouchpad(event)
                val rawX = if (touchpad) event.getAxisValue(MotionEvent.AXIS_RELATIVE_X) else event.x
                val rawY = if (touchpad) event.getAxisValue(MotionEvent.AXIS_RELATIVE_Y) else event.y
                val dx = rawX + relativeRemainderX
                val dy = rawY + relativeRemainderY
                val ix = dx.roundToInt()
                val iy = dy.roundToInt()
                relativeRemainderX = dx - ix
                relativeRemainderY = dy - iy
                dispatch { controller.move(ix, iy) }
                return true
            }
            MotionEvent.ACTION_BUTTON_PRESS, MotionEvent.ACTION_BUTTON_RELEASE -> {
                val pointerEvent = guestPointerButton(event.actionMasked, event.actionButton) ?: return false
                sendPointerButton(pointerEvent)
                return true
            }
            MotionEvent.ACTION_CANCEL -> {
                view?.releasePointerCapture()
                releaseForFocusLoss()
                return true
            }
            MotionEvent.ACTION_SCROLL -> return handleWheel(event)
            else -> return false
        }
    }

    private fun handleGenericMotion(event: MotionEvent): Boolean {
        if (isMouseOrTouchpad(event)) {
            if (pointerCaptured && event.actionMasked != MotionEvent.ACTION_SCROLL) return handleCaptured(event)
            if (event.actionMasked == MotionEvent.ACTION_HOVER_ENTER || event.actionMasked == MotionEvent.ACTION_HOVER_MOVE) {
                if (!canCapturePointer(mouseMode, isTouchpad(event), Build.VERSION.SDK_INT)) {
                    setCursorHidden(sendAbsolutePointer(event.x, event.y))
                }
                return true
            }
            if (event.actionMasked == MotionEvent.ACTION_HOVER_EXIT) {
                setCursorHidden(false)
                return true
            }
            if (event.actionMasked == MotionEvent.ACTION_BUTTON_PRESS || event.actionMasked == MotionEvent.ACTION_BUTTON_RELEASE) {
                val pointerEvent = guestPointerButton(event.actionMasked, event.actionButton) ?: return false
                if (pointerEvent.down && canCapturePointer(mouseMode, isTouchpad(event), Build.VERSION.SDK_INT) &&
                    pointerEvent.button == OrigamiPointerButton.LEFT
                ) {
                    val target = view ?: return false
                    if (!sendAbsolutePointer(event.x, event.y)) return true
                    target.requestFocus()
                    requestPointerCapture()
                    return true
                }
                val inside = sendAbsolutePointer(event.x, event.y)
                if (!pointerEvent.down || inside) sendPointerButton(pointerEvent)
                return true
            }
        }
        if (event.actionMasked != MotionEvent.ACTION_SCROLL) return false
        return handleWheel(event)
    }

    private fun handleWheel(event: MotionEvent): Boolean {
        wheelRemainder += event.getAxisValue(MotionEvent.AXIS_VSCROLL)
        val notches = wheelRemainder.roundToInt()
        wheelRemainder -= notches
        dispatch { controller.wheel(notches) }
        return true
    }

    private fun handleMouseTouch(event: MotionEvent): Boolean {
        val target = view ?: return false
        val touchpad = isTouchpad(event)
        val captureAllowed = canCapturePointer(mouseMode, touchpad, Build.VERSION.SDK_INT)
        if (captureAllowed && event.actionMasked == MotionEvent.ACTION_DOWN) {
            target.requestFocus()
            if (picturePosition(target, event.x, event.y) == null) return true
            return requestPointerCapture()
        }
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                target.requestFocus()
                val inside = sendAbsolutePointer(event.x, event.y)
                setCursorHidden(inside)
                if (inside) sendPointerButton(OrigamiPointer.Button(OrigamiPointerButton.LEFT, true))
                return true
            }
            MotionEvent.ACTION_MOVE -> {
                setCursorHidden(sendAbsolutePointer(event.x, event.y))
                return true
            }
            MotionEvent.ACTION_UP -> {
                sendAbsolutePointer(event.x, event.y)
                sendPointerButton(OrigamiPointer.Button(OrigamiPointerButton.LEFT, false))
                return true
            }
            MotionEvent.ACTION_CANCEL -> {
                releaseForFocusLoss()
                return true
            }
            MotionEvent.ACTION_SCROLL -> return handleGenericMotion(event)
            MotionEvent.ACTION_BUTTON_PRESS, MotionEvent.ACTION_BUTTON_RELEASE -> {
                val pointerEvent = guestPointerButton(event.actionMasked, event.actionButton) ?: return false
                if (pointerEvent.down && captureAllowed && pointerEvent.button == OrigamiPointerButton.LEFT) {
                    if (!sendAbsolutePointer(event.x, event.y)) return true
                    target.requestFocus()
                    requestPointerCapture()
                    return true
                }
                val inside = sendAbsolutePointer(event.x, event.y)
                if (pointerEvent.down && !inside) return true
                sendPointerButton(pointerEvent)
                return true
            }
            else -> return false
        }
    }

    private fun handleStylus(event: MotionEvent): Boolean {
        when (event.actionMasked) {
            MotionEvent.ACTION_HOVER_ENTER, MotionEvent.ACTION_HOVER_MOVE -> sendAbsolutePointer(event.x, event.y)
            MotionEvent.ACTION_HOVER_EXIT -> return true
            MotionEvent.ACTION_DOWN -> {
                view?.requestFocus()
                if (sendAbsolutePointer(event.x, event.y)) sendPointerButton(OrigamiPointer.Button(OrigamiPointerButton.LEFT, true))
            }
            MotionEvent.ACTION_MOVE -> sendAbsolutePointer(event.x, event.y)
            MotionEvent.ACTION_UP -> {
                sendAbsolutePointer(event.x, event.y)
                sendPointerButton(OrigamiPointer.Button(OrigamiPointerButton.LEFT, false))
            }
            MotionEvent.ACTION_CANCEL -> releaseForFocusLoss()
            else -> return false
        }
        return true
    }

    private fun picturePosition(target: View, x: Float, y: Float): Pair<Int, Int>? =
        if (target is FrameSurface) target.picturePoint(x, y)
        else guestTouchPosition(x, y, target.width, target.height, guestWidth, guestHeight)

    private fun sendAbsolutePointer(x: Float, y: Float): Boolean {
        val target = view ?: return false
        val point = picturePosition(target, x, y) ?: return false
        dispatch { controller.pointer(OrigamiPointer.At(0u, point.first, point.second)) }
        return true
    }

    private fun sendPointerButton(event: OrigamiPointer.Button) {
        if (!event.down && event.button !in heldPointerButtons) return
        if (event.down) heldPointerButtons += event.button else heldPointerButtons -= event.button
        dispatch { controller.pointer(event) }
    }

    private fun setCursorHidden(hidden: Boolean) {
        (view as? FrameSurface)?.setGuestCursorHidden(hidden)
    }

    private fun isTouchpad(event: MotionEvent) = event.isFromSource(InputDevice.SOURCE_TOUCHPAD)

    private fun isMouseOrTouchpad(event: MotionEvent) =
        event.isFromSource(InputDevice.SOURCE_MOUSE) || isTouchpad(event)
}

internal fun canCapturePointer(mode: AndroidMouseMode, isTouchpad: Boolean, sdk: Int): Boolean =
    mode == AndroidMouseMode.CAPTURE_ON_CLICK && (!isTouchpad || sdk >= 37)

internal class GuestMouseReleaseChord {
    var shouldRelease: Boolean = false
        private set
    private var controlDown = false
    private var altDown = false
    private val consumedUps = mutableSetOf<Int>()

    fun handle(action: Int, keyCode: Int, repeatCount: Int, captured: Boolean): Boolean {
        shouldRelease = false
        val control = keyCode == KeyEvent.KEYCODE_CTRL_LEFT || keyCode == KeyEvent.KEYCODE_CTRL_RIGHT
        val alt = keyCode == KeyEvent.KEYCODE_ALT_LEFT || keyCode == KeyEvent.KEYCODE_ALT_RIGHT
        if (!control && !alt) return false
        val down = action == KeyEvent.ACTION_DOWN
        if (control) controlDown = down
        if (alt) altDown = down
        shouldRelease = captured && down && repeatCount == 0 && controlDown && altDown
        if (shouldRelease) consumedUps += keyCode
        return shouldRelease
    }

    fun consumeMatchingRelease(action: Int, keyCode: Int) =
        action == KeyEvent.ACTION_UP && consumedUps.remove(keyCode)

    fun reset() {
        controlDown = false
        altDown = false
        consumedUps.clear()
        shouldRelease = false
    }
}

internal fun guestKeyForEvent(
    keyCode: Int, scanCode: Int, virtual: Boolean, fromEvdev: (UInt) -> OrigamiKey?,
): OrigamiKey? = if (virtual || scanCode == 0) guestKey(keyCode)
    else if (scanCode > 0) fromEvdev(scanCode.toUInt()) else null

internal fun isModifierKey(key: OrigamiKey): Boolean = key in setOf(
    OrigamiKey.SHIFT_LEFT, OrigamiKey.SHIFT_RIGHT, OrigamiKey.CONTROL_LEFT, OrigamiKey.CONTROL_RIGHT,
    OrigamiKey.ALT_LEFT, OrigamiKey.ALT_RIGHT, OrigamiKey.META_LEFT, OrigamiKey.META_RIGHT,
)

internal fun isModifierKey(code: Int): Boolean = code in setOf(
    KeyEvent.KEYCODE_SHIFT_LEFT, KeyEvent.KEYCODE_SHIFT_RIGHT,
    KeyEvent.KEYCODE_CTRL_LEFT, KeyEvent.KEYCODE_CTRL_RIGHT,
    KeyEvent.KEYCODE_ALT_LEFT, KeyEvent.KEYCODE_ALT_RIGHT,
    KeyEvent.KEYCODE_META_LEFT, KeyEvent.KEYCODE_META_RIGHT,
)

internal fun guestPointerButton(action: Int, button: Int): OrigamiPointer.Button? {
    val guestButton = when (button) {
        MotionEvent.BUTTON_PRIMARY -> OrigamiPointerButton.LEFT
        MotionEvent.BUTTON_TERTIARY -> OrigamiPointerButton.MIDDLE
        MotionEvent.BUTTON_SECONDARY -> OrigamiPointerButton.RIGHT
        else -> return null
    }
    val down = when (action) {
        MotionEvent.ACTION_BUTTON_PRESS -> true
        MotionEvent.ACTION_BUTTON_RELEASE -> false
        else -> return null
    }
    return OrigamiPointer.Button(guestButton, down)
}

internal fun guestKey(keyCode: Int): OrigamiKey? = when (keyCode) {
    in KeyEvent.KEYCODE_A..KeyEvent.KEYCODE_Z -> OrigamiKey.values()[keyCode - KeyEvent.KEYCODE_A]
    in KeyEvent.KEYCODE_0..KeyEvent.KEYCODE_9 -> OrigamiKey.values()[OrigamiKey.DIGIT0.ordinal + keyCode - KeyEvent.KEYCODE_0]
    in KeyEvent.KEYCODE_F1..KeyEvent.KEYCODE_F12 -> OrigamiKey.values()[OrigamiKey.F1.ordinal + keyCode - KeyEvent.KEYCODE_F1]
    KeyEvent.KEYCODE_ESCAPE -> OrigamiKey.ESCAPE
    KeyEvent.KEYCODE_TAB -> OrigamiKey.TAB
    KeyEvent.KEYCODE_CAPS_LOCK -> OrigamiKey.CAPS_LOCK
    KeyEvent.KEYCODE_SPACE -> OrigamiKey.SPACE
    KeyEvent.KEYCODE_ENTER -> OrigamiKey.ENTER
    KeyEvent.KEYCODE_DEL -> OrigamiKey.BACKSPACE
    KeyEvent.KEYCODE_MINUS -> OrigamiKey.MINUS
    KeyEvent.KEYCODE_EQUALS -> OrigamiKey.EQUAL
    KeyEvent.KEYCODE_LEFT_BRACKET -> OrigamiKey.BRACKET_LEFT
    KeyEvent.KEYCODE_RIGHT_BRACKET -> OrigamiKey.BRACKET_RIGHT
    KeyEvent.KEYCODE_BACKSLASH -> OrigamiKey.BACKSLASH
    KeyEvent.KEYCODE_SEMICOLON -> OrigamiKey.SEMICOLON
    KeyEvent.KEYCODE_APOSTROPHE -> OrigamiKey.APOSTROPHE
    KeyEvent.KEYCODE_GRAVE -> OrigamiKey.GRAVE
    KeyEvent.KEYCODE_COMMA -> OrigamiKey.COMMA
    KeyEvent.KEYCODE_PERIOD -> OrigamiKey.PERIOD
    KeyEvent.KEYCODE_SLASH -> OrigamiKey.SLASH
    KeyEvent.KEYCODE_SHIFT_LEFT -> OrigamiKey.SHIFT_LEFT
    KeyEvent.KEYCODE_SHIFT_RIGHT -> OrigamiKey.SHIFT_RIGHT
    KeyEvent.KEYCODE_CTRL_LEFT -> OrigamiKey.CONTROL_LEFT
    KeyEvent.KEYCODE_CTRL_RIGHT -> OrigamiKey.CONTROL_RIGHT
    KeyEvent.KEYCODE_ALT_LEFT -> OrigamiKey.ALT_LEFT
    KeyEvent.KEYCODE_ALT_RIGHT -> OrigamiKey.ALT_RIGHT
    KeyEvent.KEYCODE_META_LEFT -> OrigamiKey.META_LEFT
    KeyEvent.KEYCODE_META_RIGHT -> OrigamiKey.META_RIGHT
    KeyEvent.KEYCODE_MENU -> OrigamiKey.MENU
    KeyEvent.KEYCODE_INSERT -> OrigamiKey.INSERT
    KeyEvent.KEYCODE_FORWARD_DEL -> OrigamiKey.DELETE
    KeyEvent.KEYCODE_MOVE_HOME -> OrigamiKey.HOME
    KeyEvent.KEYCODE_MOVE_END -> OrigamiKey.END
    KeyEvent.KEYCODE_PAGE_UP -> OrigamiKey.PAGE_UP
    KeyEvent.KEYCODE_PAGE_DOWN -> OrigamiKey.PAGE_DOWN
    KeyEvent.KEYCODE_DPAD_UP -> OrigamiKey.UP
    KeyEvent.KEYCODE_DPAD_DOWN -> OrigamiKey.DOWN
    KeyEvent.KEYCODE_DPAD_LEFT -> OrigamiKey.LEFT
    KeyEvent.KEYCODE_DPAD_RIGHT -> OrigamiKey.RIGHT
    KeyEvent.KEYCODE_SYSRQ -> OrigamiKey.PRINT_SCREEN
    KeyEvent.KEYCODE_SCROLL_LOCK -> OrigamiKey.SCROLL_LOCK
    KeyEvent.KEYCODE_BREAK -> OrigamiKey.PAUSE
    KeyEvent.KEYCODE_NUM_LOCK -> OrigamiKey.NUM_LOCK
    KeyEvent.KEYCODE_NUMPAD_0 -> OrigamiKey.NUMPAD0
    KeyEvent.KEYCODE_NUMPAD_1 -> OrigamiKey.NUMPAD1
    KeyEvent.KEYCODE_NUMPAD_2 -> OrigamiKey.NUMPAD2
    KeyEvent.KEYCODE_NUMPAD_3 -> OrigamiKey.NUMPAD3
    KeyEvent.KEYCODE_NUMPAD_4 -> OrigamiKey.NUMPAD4
    KeyEvent.KEYCODE_NUMPAD_5 -> OrigamiKey.NUMPAD5
    KeyEvent.KEYCODE_NUMPAD_6 -> OrigamiKey.NUMPAD6
    KeyEvent.KEYCODE_NUMPAD_7 -> OrigamiKey.NUMPAD7
    KeyEvent.KEYCODE_NUMPAD_8 -> OrigamiKey.NUMPAD8
    KeyEvent.KEYCODE_NUMPAD_9 -> OrigamiKey.NUMPAD9
    KeyEvent.KEYCODE_NUMPAD_ADD -> OrigamiKey.NUMPAD_ADD
    KeyEvent.KEYCODE_NUMPAD_SUBTRACT -> OrigamiKey.NUMPAD_SUBTRACT
    KeyEvent.KEYCODE_NUMPAD_MULTIPLY -> OrigamiKey.NUMPAD_MULTIPLY
    KeyEvent.KEYCODE_NUMPAD_DIVIDE -> OrigamiKey.NUMPAD_DIVIDE
    KeyEvent.KEYCODE_NUMPAD_DOT -> OrigamiKey.NUMPAD_DECIMAL
    KeyEvent.KEYCODE_NUMPAD_ENTER -> OrigamiKey.NUMPAD_ENTER
    else -> null
}

internal fun guestTouchPosition(x: Float, y: Float, width: Int, height: Int, guestWidth: Int, guestHeight: Int): Pair<Int, Int>? {
    if (width <= 0 || height <= 0 || guestWidth <= 0 || guestHeight <= 0) return null
    val fit = minOf(width.toFloat() / guestWidth, height.toFloat() / guestHeight)
    val scale = if (fit >= 1f) kotlin.math.floor(fit) else fit
    val left = (width - guestWidth * scale) / 2f
    val top = (height - guestHeight * scale) / 2f
    if (x < left || y < top || x >= left + guestWidth * scale || y >= top + guestHeight * scale) return null
    return ((x - left) / scale).toInt() to ((y - top) / scale).toInt()
}
