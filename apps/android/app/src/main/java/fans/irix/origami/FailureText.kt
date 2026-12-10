package fans.irix.origami

import android.util.Log
import uniffi.origami_ffi.CoreException
import uniffi.origami_ffi.origamiErrorInfo
import uniffi.origami_ffi.OrigamiAndroidError
import uniffi.origami_ffi.origamiAndroidError

/** The core's wording for [failure] if it is a core error, else the typed [fallback]; never an exception message. */
internal fun failureText(failure: Throwable, fallback: OrigamiAndroidError): String =
    failureText(failure, ::coreMessage, { origamiAndroidError(fallback) }) { Log.w("Origami", "Operation failed", it) }

/** [failureText] without the log line, for a loop that would repeat it. */
internal fun failureMessage(failure: Throwable, fallback: OrigamiAndroidError): String =
    coreMessage(failure) ?: origamiAndroidError(fallback)

private fun coreMessage(failure: Throwable): String? =
    (failure as? CoreException)?.let { origamiErrorInfo(it).message } ?: (failure as? MediaProblemException)?.problem?.text()

internal fun failureText(
    failure: Throwable,
    coreMessage: (Throwable) -> String?,
    fallback: () -> String,
    log: (Throwable) -> Unit,
): String {
    log(failure)
    return coreMessage(failure) ?: fallback()
}
