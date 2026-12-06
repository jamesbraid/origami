package fans.irix.origami

/** Holds the native machine reference until retired views finish draining. */
internal class ScreenLease(private val release: () -> Unit) {
    private var views = 0
    private var retired = false
    private var released = false

    @Synchronized fun attach(): Boolean {
        if (retired) return false
        views++
        return true
    }

    fun detach() {
        val done = synchronized(this) { check(views > 0); views--; ready() }
        if (done) release()
    }

    fun retire() {
        val done = synchronized(this) { retired = true; ready() }
        if (done) release()
    }

    private fun ready(): Boolean {
        if (!retired || views != 0 || released) return false
        released = true
        return true
    }
}

/** Orders input drains across Activity recreation for each machine. */
internal object ScreenInputHandoff {
    private val order = mutableMapOf<String, MutableList<Any>>()

    @Synchronized fun attach(key: String, token: Any) { order.getOrPut(key) { mutableListOf() }.add(token) }
    @Synchronized fun accepts(key: String, token: Any): Boolean = order[key]?.let { it.size == 1 && it.first() === token } == true
    @Synchronized fun drained(key: String, token: Any) {
        order[key]?.let { tokens ->
            tokens.remove(token)
            if (tokens.isEmpty()) order.remove(key)
        }
    }
}
