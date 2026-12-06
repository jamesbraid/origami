package fans.irix.origami

import android.content.Context
import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import android.os.MessageQueue
import android.os.ParcelFileDescriptor
import android.util.Log
import android.view.KeyEvent
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.PointerIcon
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executor
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicReference

/** Waits for the render thread to let go of the surface, but not past a few seconds of the main thread's life. */
internal fun awaitDetach(done: CountDownLatch, timeoutMs: Long = DETACH_TIMEOUT_MS): Boolean =
    done.await(timeoutMs, TimeUnit.MILLISECONDS)

internal const val DETACH_TIMEOUT_MS = 2_000L

internal class SurfaceRecovery {
    private var needsResize = false

    fun resized() { needsResize = false }

    fun draw(resize: () -> Boolean, presentInvalidated: () -> Boolean) {
        val reattaching = needsResize
        if (reattaching && !resize()) return
        needsResize = presentInvalidated()
        // A later draw request can retry if the new window is immediately invalidated.
        if (needsResize && !reattaching && resize()) needsResize = presentInvalidated()
    }
}

internal data class PictureUpdate(
    val generation: Int,
    val revision: Long,
    val scale: Float,
    val x: Float,
    val y: Float,
    val dimensions: List<Int>,
)

internal data class SurfaceUpdate(
    val generation: Int,
    val picture: PictureUpdate?,
    val hasPresented: Boolean,
    val error: Int? = null,
)

internal class PresentedPictureUpdates(
    private val executor: Executor,
    private val isCurrentSurface: (Int) -> Boolean,
    private val apply: (SurfaceUpdate) -> Unit,
) {
    // Rollback uses the latest worker draw even when UI delivery is delayed.
    private var lastDraw: SurfaceUpdate? = null
    private val pending = AtomicReference<SurfaceUpdate?>()
    private val refresh = CoalescedRefresh()

    fun presented(generation: Int, picture: PictureUpdate?) {
        val draw = SurfaceUpdate(generation, picture, hasPresented = true)
        lastDraw = draw
        post(draw)
    }

    fun failed(generation: Int, status: Int) {
        val draw = lastDraw?.takeIf { it.generation == generation }
        post(draw?.copy(error = status) ?: SurfaceUpdate(generation, null, hasPresented = false, error = status))
    }

    fun lastPicture(generation: Int): PictureUpdate? =
        lastDraw?.takeIf { it.generation == generation }?.picture

    fun clearDraw() { lastDraw = null }

    private fun post(update: SurfaceUpdate) {
        if (refresh.cancelled) return
        pending.set(update)
        refresh.post(executor) {
            val newest = pending.getAndSet(null)
            if (newest != null && isCurrentSurface(newest.generation)) apply(newest)
        }
    }

    fun invalidate() { pending.set(null) }

    fun close() {
        refresh.cancel()
        invalidate()
    }
}

class FrameSurface(
    context: Context,
    private val machine: Long,
    private val copyMode: Boolean,
    private val onPresented: () -> Unit = {},
    private val onError: (Int) -> Unit = {},
    private val onPictureUnsupported: () -> Unit = {},
    private val onSurfaceLost: () -> Unit = {},
    private val onAttach: (Boolean) -> Unit,
) : SurfaceView(context), SurfaceHolder.Callback {
    private val main = Handler(Looper.getMainLooper())
    private var handler: Handler? = null
    private var needsDetach = false
    private var viewHandle = 0L
    private var viewGeneration = 0
    private val recovery = SurfaceRecovery()
    private var surfaceWidth = 0
    private var surfaceHeight = 0
    private var wake: ParcelFileDescriptor? = null
    private var retries = 0
    @Volatile private var generation = 0
    @Volatile private var surfaceLive = false
    private val retry = Runnable { draw(viewGeneration) }
    var guestInput: GuestInput? = null
    private var pictureRevision = 0L
    @Volatile private var pendingPicture: PictureUpdate? = null
    private var submittedPicture: PictureUpdate? = null
    private var presentedPicture: PictureUpdate? = null
    private var hasPresented = false
    private val presentedUpdates = PresentedPictureUpdates(Executor { main.post(it) }, ::isCurrentSurface) { update ->
        presentedPicture = update.picture
        hasPresented = update.hasPresented
        val error = update.error
        if (error == null) onPresented() else onError(error)
    }
    private val pictureUpdate = Runnable {
        val update = pendingPicture ?: return@Runnable
        if (!isCurrentSurface(update.generation) || viewHandle == 0L) return@Runnable
        val status = NativeDisplay.setPicture(viewHandle, update.scale, update.x, update.y)
        if (status == -5) rejectPicture(update.generation, update.revision)
        else if (status < 0) reportError(status, update.generation) else {
            submittedPicture = update
            draw(update.generation)
        }
    }
    private var picture: PictureViewport? = null
    private var pictureDimensions = listOf<Int>()

    private fun viewport(): PictureViewport? {
        val input = guestInput ?: return null
        val dimensions = listOf(width, height, input.guestWidth, input.guestHeight)
        if (dimensions.any { it <= 0 }) return null
        if (pictureDimensions != dimensions) {
            val hadPicture = picture != null
            pictureDimensions = dimensions
            picture = PictureViewport(width, height, input.guestWidth, input.guestHeight)
            if (hadPicture) applyPicture(picture!!)
        }
        return picture
    }

    internal fun syncPicture() { post { viewport() } }

    internal fun picturePoint(x: Float, y: Float): Pair<Int, Int>? {
        if (!hasPresented) return null
        viewport() ?: return null
        val last = presentedPicture?.takeIf { it.generation == generation }
        if (last != null && last.dimensions != pictureDimensions) return null
        val shown = last ?: return PictureViewport(width, height, guestInput!!.guestWidth, guestInput!!.guestHeight).guestPoint(x, y)
        if (!x.isFinite() || !y.isFinite() || x < 0 || y < 0 || x >= width || y >= height ||
            x < shown.x || y < shown.y || x >= shown.x + guestInput!!.guestWidth * shown.scale ||
            y >= shown.y + guestInput!!.guestHeight * shown.scale) return null
        return ((x - shown.x) / shown.scale).toInt() to ((y - shown.y) / shown.scale).toInt()
    }

    internal fun pictureCommand(command: PictureCommand) {
        val viewport = viewport() ?: return
        when (command) {
            PictureCommand.FIT -> viewport.fit()
            PictureCommand.ACTUAL_SIZE -> viewport.actualSize()
            PictureCommand.DOUBLE_SIZE -> viewport.doubleSize()
        }
        applyPicture(viewport)
    }

    internal fun zoomPicture(factor: Float, x: Float, y: Float) {
        val viewport = viewport() ?: return
        viewport.zoomAt(factor, x, y)
        applyPicture(viewport)
    }

    internal fun panPicture(dx: Float, dy: Float) {
        val viewport = viewport() ?: return
        viewport.panBy(dx, dy)
        applyPicture(viewport)
    }

    internal fun pictureIsZoomed(): Boolean = viewport()?.isZoomed == true

    private fun rejectPicture(current: Int, revision: Long) {
        val rollback = presentedUpdates.lastPicture(current)
        main.post {
            if (!isCurrentSurface(current) || pictureRevision != revision) return@post
            val desired = viewport() ?: return@post
            val shown = rollback?.takeIf { it.dimensions == pictureDimensions }
            if (shown == null) desired.fit() else desired.restore(shown.scale, shown.x, shown.y)
            onPictureUnsupported()
        }
    }

    private fun applyPicture(viewport: PictureViewport) {
        pictureRevision++
        pendingPicture = PictureUpdate(generation, pictureRevision, viewport.scale, viewport.left, viewport.top, pictureDimensions)
        handler?.removeCallbacks(pictureUpdate)
        handler?.post(pictureUpdate)
    }

    private companion object {
        // A new surface must wait for the old viewer's protocol drain.
        val displayThread by lazy { HandlerThread("origami-display").apply { start() } }
    }

    init { holder.addCallback(this) }

    override fun onAttachedToWindow() {
        handler = Handler(displayThread.looper)
        super.onAttachedToWindow()
    }

    override fun onPointerCaptureChange(hasCapture: Boolean) {
        super.onPointerCaptureChange(hasCapture)
        guestInput?.onPointerCaptureChanged(hasCapture)
    }

    internal fun setGuestCursorHidden(hidden: Boolean) {
        pointerIcon = PointerIcon.getSystemIcon(
            context,
            if (hidden) PointerIcon.TYPE_NULL else PointerIcon.TYPE_ARROW,
        )
    }

    override fun onCheckIsTextEditor(): Boolean = true

    override fun onCreateInputConnection(outAttrs: EditorInfo): InputConnection {
        outAttrs.inputType = android.text.InputType.TYPE_NULL
        outAttrs.imeOptions = EditorInfo.IME_FLAG_NO_EXTRACT_UI
        return object : BaseInputConnection(this, false) {
            override fun sendKeyEvent(event: KeyEvent): Boolean = when (event.action) {
                KeyEvent.ACTION_DOWN, KeyEvent.ACTION_UP -> guestInput?.keyEvent(event) ?: false
                else -> false
            }

            override fun commitText(text: CharSequence?, newCursorPosition: Int): Boolean {
                return guestInput?.typeText(text?.toString() ?: return false) ?: false
            }

            override fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean {
                if (beforeLength < 0 || afterLength != 0) return false
                repeat(beforeLength) { guestInput?.tapKey(KeyEvent.KEYCODE_DEL) }
                return true
            }
        }
    }

    override fun surfaceCreated(holder: SurfaceHolder) = Unit

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
        val surface = holder.surface
        val input = guestInput
        val dimensions = listOf(width, height, input?.guestWidth ?: 0, input?.guestHeight ?: 0)
        val reset = if (picture != null && dimensions.all { it > 0 } && pictureDimensions != dimensions) {
            pictureDimensions = dimensions
            pictureRevision++
            PictureViewport(width, height, input!!.guestWidth, input.guestHeight).also { picture = it }
        } else null
        if (reset != null) {
            handler?.removeCallbacks(pictureUpdate)
            pendingPicture = null
        }
        val resetRevision = pictureRevision
        val current = generation
        surfaceLive = true
        val worker = handler ?: return
        needsDetach = true
        worker.post {
            if (!isCurrentSurface(current)) return@post
            surfaceWidth = width
            surfaceHeight = height
            if (viewHandle == 0L) {
                recovery.resized()
                viewGeneration = current
                viewHandle = if (copyMode) {
                    NativeDisplay.attach(machine, 0, surface, width, height, 1.0)
                } else {
                    NativeDisplay.attachHardware(machine, 0, surface)
                }
                if (viewHandle != 0L && !registerWake(current)) {
                    NativeDisplay.detach(viewHandle)
                    viewHandle = 0L
                }
                val attached = viewHandle != 0L
                main.post { if (isCurrentSurface(current)) onAttach(attached) }
            } else {
                val status = NativeDisplay.resize(viewHandle, width, height)
                if (status < 0) {
                    reportError(status, current)
                    if (!copyMode) return@post
                } else recovery.resized()
                if (status >= 0 && reset != null) {
                    val update = PictureUpdate(current, resetRevision, reset.scale, reset.left, reset.top, dimensions)
                    val pictureStatus = NativeDisplay.setPicture(viewHandle, update.scale, update.x, update.y)
                    if (pictureStatus == -5) rejectPicture(current, update.revision)
                    else if (pictureStatus < 0) reportError(pictureStatus, current) else submittedPicture = update
                }
            }
            requestDraw(current)
        }
    }

    private fun registerWake(current: Int): Boolean {
        val fd = NativeDisplay.wakeFd(machine)
        if (fd < 0) {
            Log.w("OrigamiDisplay", "attach: native frame wake descriptor unavailable ($fd)")
            return false
        }
        val duplicate = try {
            ParcelFileDescriptor.fromFd(fd)
        } catch (error: java.io.IOException) {
            Log.w("OrigamiDisplay", "attach: could not duplicate the frame wake descriptor", error)
            return false
        }
        wake = duplicate
        Looper.myQueue().addOnFileDescriptorEventListener(
            duplicate.fileDescriptor,
            MessageQueue.OnFileDescriptorEventListener.EVENT_INPUT or MessageQueue.OnFileDescriptorEventListener.EVENT_ERROR,
        ) { _, events ->
            if (events and MessageQueue.OnFileDescriptorEventListener.EVENT_ERROR != 0) {
                reportError(-1, current)
                0
            } else {
                requestDraw(current)
                MessageQueue.OnFileDescriptorEventListener.EVENT_INPUT or MessageQueue.OnFileDescriptorEventListener.EVENT_ERROR
            }
        }
        return true
    }

    private fun isCurrentSurface(current: Int): Boolean = surfaceLive && generation == current

    private fun requestDraw(current: Int) {
        if (!isCurrentSurface(current) || viewHandle == 0L) return
        handler?.removeCallbacks(retry)
        retries = 3
        val status = NativeDisplay.clearWake(machine)
        if (status < 0) reportError(status, current) else draw(current)
    }

    private fun draw(current: Int) {
        if (!isCurrentSurface(current) || viewHandle == 0L) return
        recovery.draw(
            resize = {
                if (!isCurrentSurface(current) || surfaceWidth <= 0 || surfaceHeight <= 0) false
                else {
                    val status = NativeDisplay.resize(viewHandle, surfaceWidth, surfaceHeight)
                    if (status < 0) reportError(status, current)
                    status >= 0
                }
            },
            presentInvalidated = { present(current) },
        )
    }

    private fun present(current: Int): Boolean {
        if (!isCurrentSurface(current) || viewHandle == 0L) return false
        val status = NativeDisplay.present(viewHandle)
        when (status) {
            1, NativeDisplay.SURFACE_SUBOPTIMAL -> {
                if (isCurrentSurface(current)) presentedUpdates.presented(current, submittedPicture)
            }
            2 -> if (retries-- > 0) {
                handler?.removeCallbacks(retry)
                handler?.postDelayed(retry, 16)
            }
            4 -> {
                handler?.removeCallbacks(retry)
                handler?.postDelayed(retry, 100)
            }
            -5 -> {
                val rejected = submittedPicture
                submittedPicture = presentedUpdates.lastPicture(current)
                if (rejected != null) rejectPicture(current, rejected.revision)
                handler?.removeCallbacks(retry)
                handler?.postDelayed(retry, 16)
            }
            in Int.MIN_VALUE until 0 -> reportError(status, current)
        }
        return status == NativeDisplay.SURFACE_INVALIDATED || status == NativeDisplay.SURFACE_SUBOPTIMAL
    }

    private fun reportError(status: Int, current: Int) {
        if (isCurrentSurface(current)) presentedUpdates.failed(current, status)
    }

    override fun surfaceDestroyed(holder: SurfaceHolder) {
        invalidateSurface()
        detachBlocking()
    }

    private fun invalidateSurface() {
        val wasLive = surfaceLive
        surfaceLive = false
        generation++
        presentedUpdates.invalidate()
        hasPresented = false
        presentedPicture = null
        picture = null
        pictureDimensions = emptyList()
        if (wasLive) onSurfaceLost()
    }

    private fun detachBlocking() {
        if (!needsDetach) return
        needsDetach = false
        val done = CountDownLatch(1)
        if (handler?.post {
                val view = viewHandle
                viewHandle = 0L
                try {
                    if (view != 0L) {
                        if (copyMode) NativeDisplay.detach(view) else NativeDisplay.closeHardwareWindow(view)
                    }
                    handler?.removeCallbacks(retry)
                    handler?.removeCallbacks(pictureUpdate)
                    pendingPicture = null
                    submittedPicture = null
                    presentedUpdates.clearDraw()
                    wake?.let {
                        Looper.myQueue().removeOnFileDescriptorEventListener(it.fileDescriptor)
                        it.close()
                    }
                    wake = null
                } finally {
                    done.countDown()
                    if (view != 0L && !copyMode) NativeDisplay.detach(view)
                }
            } == true && !awaitDetach(done)) {
            Log.e("Origami", "The render thread did not release the surface in $DETACH_TIMEOUT_MS ms")
        }
    }

    fun close() {
        detachSurface()
        presentedUpdates.close()
    }

    private fun detachSurface() {
        invalidateSurface()
        detachBlocking()
        handler = null
    }

    override fun onDetachedFromWindow() {
        detachSurface()
        super.onDetachedFromWindow()
    }
}
