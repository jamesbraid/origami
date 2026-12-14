package fans.irix.origami

/**
 * `attachView` returns a view handle or a status in -4096..-1.
 * A handle can be negative: arm64 tags heap pointers in the top byte.
 */
object ViewHandle {
    fun isStatus(value: Long): Boolean = value in -4096L..-1L

    fun attached(value: Long): Boolean = value != 0L && !isStatus(value)
}
