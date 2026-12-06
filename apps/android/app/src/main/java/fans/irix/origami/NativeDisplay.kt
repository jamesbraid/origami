package fans.irix.origami

import android.view.Surface

object NativeDisplay {
    init { System.loadLibrary("origami_ffi") }

    external fun attach(machine: Long, head: Int, surface: Surface, width: Int, height: Int, scale: Double): Long
    external fun hardwareRendererBuilt(): Boolean
    external fun attachHardware(machine: Long, head: Int, surface: Surface): Long
    external fun resize(view: Long, width: Int, height: Int): Int
    external fun setPicture(view: Long, scale: Float, x: Float, y: Float): Int
    const val SURFACE_INVALIDATED = 5
    const val SURFACE_SUBOPTIMAL = 6
    external fun present(view: Long): Int
    external fun closeHardwareWindow(view: Long)
    external fun detach(view: Long)
    external fun releaseMachine(machine: Long)
    external fun wakeFd(machine: Long): Int
    external fun clearWake(machine: Long): Int
}
