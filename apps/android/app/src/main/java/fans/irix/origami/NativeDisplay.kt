package fans.irix.origami

import android.view.Surface

/**
 * The display's native calls. Views from [attach] are the C frame plane's own; views from
 * [attachHardware] belong to the hardware presenter, which has its own calls until the shared
 * view draws hardware buffers. The functions below send each call to the right one.
 */
object NativeDisplay {
    init { System.loadLibrary("origami_ffi") }

    private const val SCALE_FIT = 1
    private val hardwareViews = java.util.Collections.synchronizedSet(HashSet<Long>())

    private external fun attachView(machine: Long, head: Int, surface: Surface, width: Int, height: Int, scale: Double): Long
    private external fun setScaleMode(view: Long, mode: Int): Int
    private external fun resizeView(view: Long, width: Int, height: Int): Int
    private external fun setViewport(view: Long, scale: Float, x: Float, y: Float): Int
    private external fun presentView(view: Long): Int
    private external fun detachView(view: Long)
    external fun hardwareRendererBuilt(): Boolean
    private external fun attachHardwareView(machine: Long, head: Int, surface: Surface): Long
    private external fun resizeHardware(view: Long, width: Int, height: Int): Int
    private external fun setPictureHardware(view: Long, scale: Float, x: Float, y: Float): Int
    private external fun presentHardware(view: Long): Int
    private external fun detachHardware(view: Long)
    external fun closeHardwareWindow(view: Long)
    external fun releaseMachine(machine: Long)
    external fun wakeFd(machine: Long): Int
    external fun clearWake(machine: Long): Int

    const val SURFACE_INVALIDATED = 5
    const val SURFACE_SUBOPTIMAL = 6

    fun attach(machine: Long, head: Int, surface: Surface, width: Int, height: Int, scale: Double): Long =
        attachView(machine, head, surface, width, height, scale).also { if (it != 0L) setScaleMode(it, SCALE_FIT) }

    fun attachHardware(machine: Long, head: Int, surface: Surface): Long =
        attachHardwareView(machine, head, surface).also { if (it != 0L) hardwareViews.add(it) }

    private fun hardware(view: Long) = hardwareViews.contains(view)

    fun resize(view: Long, width: Int, height: Int): Int =
        if (hardware(view)) resizeHardware(view, width, height) else resizeView(view, width, height)

    /** Where the picture is drawn: [scale] window pixels per guest pixel, its top left at ([x], [y]). */
    fun setPicture(view: Long, scale: Float, x: Float, y: Float): Int =
        if (hardware(view)) setPictureHardware(view, scale, x, y) else setViewport(view, scale, x, y)

    fun present(view: Long): Int = if (hardware(view)) presentHardware(view) else presentView(view)

    fun detach(view: Long) {
        if (hardwareViews.remove(view)) detachHardware(view) else detachView(view)
    }
}
