package fans.irix.origami

import kotlin.math.floor

internal enum class PictureCommand { FIT, ACTUAL_SIZE, DOUBLE_SIZE }

internal class PictureViewport(
    private val width: Int,
    private val height: Int,
    private val guestWidth: Int,
    private val guestHeight: Int,
) {
    init { require(width > 0 && height > 0 && guestWidth > 0 && guestHeight > 0) }

    private val fitScale = minOf(width.toFloat() / guestWidth, height.toFloat() / guestHeight)
    val isZoomed: Boolean get() = scale > fitScale
    var scale: Float = fitScale
        private set
    var left: Float = floor((width - guestWidth * scale) / 2f)
        private set
    var top: Float = floor((height - guestHeight * scale) / 2f)
        private set

    fun restore(scale: Float, left: Float, top: Float) {
        this.scale = scale
        this.left = left
        this.top = top
    }

    fun fit() = centreAt(fitScale)
    fun actualSize() = centreAt(1f)
    fun doubleSize() = centreAt(2f)

    fun zoomAt(factor: Float, x: Float, y: Float) {
        if (!factor.isFinite() || factor <= 0f) return
        val next = (scale * factor).coerceIn(minOf(fitScale, scale), maxOf(4f * fitScale, scale))
        val ratio = next / scale
        left = x - (x - left) * ratio
        top = y - (y - top) * ratio
        scale = next
        clamp()
    }

    fun panBy(dx: Float, dy: Float) {
        if (!dx.isFinite() || !dy.isFinite()) return
        left += dx
        top += dy
        clamp()
    }

    fun guestPoint(x: Float, y: Float): Pair<Int, Int>? {
        if (!x.isFinite() || !y.isFinite() || x < 0 || y < 0 || x >= width || y >= height ||
            x < left || y < top || x >= left + guestWidth * scale || y >= top + guestHeight * scale) return null
        return ((x - left) / scale).toInt() to ((y - top) / scale).toInt()
    }

    private fun centreAt(value: Float) {
        scale = value
        left = floor((width - guestWidth * scale) / 2f)
        top = floor((height - guestHeight * scale) / 2f)
    }

    private fun clamp() {
        fun axis(origin: Float, area: Int, extent: Float): Float =
            if (extent <= area) floor((area - extent) / 2f) else origin.coerceIn(area - extent, 0f)
        left = axis(left, width, guestWidth * scale)
        top = axis(top, height, guestHeight * scale)
    }
}
