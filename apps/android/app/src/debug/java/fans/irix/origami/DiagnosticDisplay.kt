package fans.irix.origami

import android.view.Surface

object DiagnosticDisplay {
    init { System.loadLibrary("origami_ffi") }
    external fun testVulkanPattern(surface: Surface, rgba: Int): Long
    external fun testVulkanPatternColor(handle: Long, rgba: Int): Boolean
    external fun testVulkanPatternGeometry(handle: Long, rgba: Int, fit: Boolean, swapRB: Boolean): Boolean
    external fun testVulkanSurfaceRecovery(handle: Long, lost: Boolean, rgba: Int): Boolean
    external fun testVulkanSpatial(handle: Long, crop: Boolean): Boolean
    external fun releaseVulkanPattern(handle: Long): Boolean
}
