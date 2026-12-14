package fans.irix.origami

import java.io.IOException
import uniffi.origami_ffi.OrigamiOperationState
import uniffi.origami_ffi.OrigamiStartProblem

/** What a finished start operation means for the session. */
internal enum class LaunchOutcome { STARTED, ENDED }

/** A failed start ends the session; the core keeps the reason as the machine's start error. */
internal fun launchOutcome(state: OrigamiOperationState): LaunchOutcome = when (state) {
    OrigamiOperationState.Succeeded -> LaunchOutcome.STARTED
    OrigamiOperationState.Cancelled, is OrigamiOperationState.Failed -> LaunchOutcome.ENDED
    OrigamiOperationState.Running -> error("A running operation cannot complete")
}

/** The core says a machine cannot start: refuse before anything is launched, in its words. */
internal fun requireStartable(problem: OrigamiStartProblem?) {
    if (problem != null) throw IOException(problem.message)
}
