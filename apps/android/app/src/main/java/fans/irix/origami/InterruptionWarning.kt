package fans.irix.origami

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import uniffi.origami_ffi.OrigamiMachineState

internal class InterruptionWarning {
    data class Request(val key: String, val generation: Long)
    data class Notice(val coreDetail: String, val androidExit: AndroidProcessExitEvidence?)

    private var generation = 0L
    private var current: Request? = null
    var notice: Notice? by mutableStateOf(null)
        private set

    fun select(key: String): Request {
        val request = Request(key, ++generation)
        current = request
        notice = null
        return request
    }

    fun complete(request: Request, detail: String?, androidExit: AndroidProcessExitEvidence? = null) {
        if (request != current) return
        val coreDetail = detail?.takeIf(String::isNotBlank) ?: return
        val evidence = androidExit?.takeIf { it.machineKey == request.key }
        notice = Notice(coreDetail, evidence)
    }

    fun forMachine(key: String?, state: OrigamiMachineState?): Notice? =
        if (current?.key == key && (state == OrigamiMachineState.NOT_RUNNING || state == OrigamiMachineState.EXITED)) notice else null

    fun start() {
        current = null
        notice = null
    }
}
