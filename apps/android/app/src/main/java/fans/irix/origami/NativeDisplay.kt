package fans.irix.origami

import android.util.Log
import android.view.Surface

/** The display's native calls: the C frame plane's own views, for every machine. */
object NativeDisplay {
    init { System.loadLibrary("origami_ffi") }

    private const val SCALE_FIT = 1

    private external fun attachView(machine: Long, head: Int, surface: Surface, width: Int, height: Int, scale: Double): Long
    private external fun setScaleMode(view: Long, mode: Int): Int
    private external fun resizeView(view: Long, width: Int, height: Int): Int
    private external fun setViewport(view: Long, scale: Float, x: Float, y: Float): Int
    private external fun presentView(view: Long): Int
    private external fun detachView(view: Long)
    external fun releaseMachine(machine: Long)
    external fun wakeFd(machine: Long): Int
    external fun clearWake(machine: Long): Int

    const val SURFACE_INVALIDATED = 5
    const val SURFACE_SUBOPTIMAL = 6

    /** The view handle, or 0 when it did not attach; the native status is logged. */
    fun attach(machine: Long, head: Int, surface: Surface, width: Int, height: Int, scale: Double): Long {
        val view = attachView(machine, head, surface, width, height, scale)
        if (!ViewHandle.attached(view)) {
            Log.w("OrigamiDisplay", "the view did not attach: status $view")
            return 0L
        }
        setScaleMode(view, SCALE_FIT)
        return view
    }

    fun resize(view: Long, width: Int, height: Int): Int = resizeView(view, width, height)

    /** Where the picture is drawn: [scale] window pixels per guest pixel, its top left at ([x], [y]). */
    fun setPicture(view: Long, scale: Float, x: Float, y: Float): Int = setViewport(view, scale, x, y)

    fun present(view: Long): Int = presentView(view)

    fun detach(view: Long) = detachView(view)
}
