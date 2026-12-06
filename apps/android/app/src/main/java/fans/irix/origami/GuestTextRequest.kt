package fans.irix.origami

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.ViewModel

internal enum class GuestTextResult { NONE, PENDING, SUCCEEDED, FAILED }

internal class GuestTextRequestState {
    var ownerKey by mutableStateOf<String?>(null)
        private set
    var text by mutableStateOf("")
        private set
    var result by mutableStateOf(GuestTextResult.NONE)
        private set

    private var nextRequestId = 0L
    private var activeRequestId = 0L

    fun canOpen(key: String): Boolean = ownerKey == key || !ownerChangeBlocked()

    fun open(key: String): Boolean {
        if (ownerKey == key) return true
        if (ownerChangeBlocked()) return false
        ownerKey = key
        text = ""
        result = GuestTextResult.NONE
        activeRequestId = ++nextRequestId
        return true
    }

    fun edit(key: String, value: String) {
        if (ownerKey != key || result == GuestTextResult.PENDING) return
        text = value
        if (result == GuestTextResult.FAILED) result = GuestTextResult.NONE
    }

    fun begin(key: String): Long? {
        if (ownerKey != key || result == GuestTextResult.PENDING) return null
        activeRequestId = ++nextRequestId
        result = GuestTextResult.PENDING
        return activeRequestId
    }

    fun complete(key: String, requestId: Long, success: Boolean) {
        if (ownerKey != key || activeRequestId != requestId || result != GuestTextResult.PENDING) return
        result = if (success) GuestTextResult.SUCCEEDED else GuestTextResult.FAILED
    }

    fun acknowledgeSuccess(key: String) {
        if (ownerKey != key || result != GuestTextResult.SUCCEEDED) return
        text = ""
        result = GuestTextResult.NONE
    }

    fun dismiss(key: String): Boolean {
        if (ownerKey != key || result == GuestTextResult.PENDING) return false
        text = ""
        result = GuestTextResult.NONE
        activeRequestId = ++nextRequestId
        return true
    }

    private fun ownerChangeBlocked() = result == GuestTextResult.PENDING
}

internal class GuestTextRequestViewModel : ViewModel() {
    val request = GuestTextRequestState()
}
