package fans.irix.origami

import android.content.Context
import android.os.Build
import android.os.Process
import android.system.Os
import android.system.OsConstants
import java.io.File
import java.security.MessageDigest
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.withContext
import uniffi.origami_ffi.OrigamiDisplayCounters
import uniffi.origami_ffi.OrigamiMachine
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiUiString
import uniffi.origami_ffi.OrigamiDiagnosticsLabel
import uniffi.origami_ffi.origamiDiagnosticsLabel

internal suspend fun readDeviceIdentity(context: Context): List<Pair<String, String>> = withContext(Dispatchers.IO) {
    val app = context.applicationInfo
    @Suppress("DEPRECATION")
    val version = context.packageManager.getPackageInfo(context.packageName, 0)
    val apkHash = runCatching { apkSha256(File(app.sourceDir)) }.getOrNull()
    listOf(
        origamiDiagnosticsLabel(OrigamiDiagnosticsLabel.DEVICE) to Build.MODEL,
        origamiDiagnosticsLabel(OrigamiDiagnosticsLabel.ANDROID_API) to Build.VERSION.SDK_INT.toString(),
        origamiDiagnosticsLabel(OrigamiDiagnosticsLabel.ANDROID_BUILD) to Build.FINGERPRINT,
        origamiDiagnosticsLabel(OrigamiDiagnosticsLabel.KERNEL_ARCHITECTURE) to Os.uname().machine,
        origamiDiagnosticsLabel(OrigamiDiagnosticsLabel.DEVICE_ABIS) to Build.SUPPORTED_ABIS.joinToString(),
        origamiDiagnosticsLabel(OrigamiDiagnosticsLabel.PROCESS_BITNESS) to if (Process.is64Bit()) "64" else "32",
        origamiDiagnosticsLabel(OrigamiDiagnosticsLabel.PAGE_SIZE) to Os.sysconf(OsConstants._SC_PAGESIZE).toString(),
        origamiDiagnosticsLabel(OrigamiDiagnosticsLabel.APP_VERSION) to "${version.versionName} (${version.longVersionCode})",
        origamiDiagnosticsLabel(OrigamiDiagnosticsLabel.INSTALLED_APK_SHA256) to (apkHash ?: origamiDiagnosticsLabel(OrigamiDiagnosticsLabel.UNAVAILABLE)),
    )
}

internal fun deviceDiagnosticsReport(identity: List<Pair<String, String>>, machine: OrigamiMachine?): String {
    val view = machine?.view()
    val counters = machine?.androidDisplayCounters()
    val fields = identity.toMutableList()
    if (view != null) {
        fields += listOf(origamiUiString(OrigamiUiString.ENGINE) to view.engine, origamiDiagnosticsLabel(OrigamiDiagnosticsLabel.GUEST) to view.product, origamiDiagnosticsLabel(OrigamiDiagnosticsLabel.GUEST_STATE) to view.state.name)
    }
    fields += origamiDiagnosticsLabel(OrigamiDiagnosticsLabel.DISPLAY_PATH) to origamiDiagnosticsLabel(measuredDisplayPath(counters).text)
    if (counters == null) {
        fields += origamiDiagnosticsLabel(OrigamiDiagnosticsLabel.DISPLAY_COUNTERS) to origamiDiagnosticsLabel(OrigamiDiagnosticsLabel.UNAVAILABLE)
    } else {
        fields += listOf(
            origamiDiagnosticsLabel(OrigamiDiagnosticsLabel.FRAMES) to counters.frames.toString(),
            origamiDiagnosticsLabel(OrigamiDiagnosticsLabel.DISPLAY_LINES) to counters.lines.toString(),
            origamiDiagnosticsLabel(OrigamiDiagnosticsLabel.IMPORTED_LINES) to counters.importedLines.toString(),
            origamiDiagnosticsLabel(OrigamiDiagnosticsLabel.CPU_COPIED_PIXEL_BYTES) to counters.copiedBytes.toString(),
        )
    }
    return fields.joinToString("\n") { (key, value) -> "$key=$value" }
}

internal suspend fun <T> pollDeviceDiagnostics(sample: suspend () -> T, publish: (T) -> Unit) {
    while (true) {
        val report = sample()
        currentCoroutineContext().ensureActive()
        publish(report)
        delay(1_000)
    }
}

internal enum class DisplayPath(val text: OrigamiDiagnosticsLabel) {
    UNAVAILABLE(OrigamiDiagnosticsLabel.UNAVAILABLE),
    IMPORT_AND_COPY(OrigamiDiagnosticsLabel.GPU_IMPORT_REQUESTED_AND_CPU_PIXELS_COPIED),
    IMPORT(OrigamiDiagnosticsLabel.GPU_IMPORT_REQUESTED),
    COPY(OrigamiDiagnosticsLabel.CPU_PIXELS_COPIED),
}

internal fun measuredDisplayPath(counters: OrigamiDisplayCounters?): DisplayPath {
    if (counters == null) return DisplayPath.UNAVAILABLE
    // Viewer counters precede completion of presentation.
    val imported = counters.importedLines > 0uL
    val copied = counters.copiedBytes > 0uL
    return when {
        imported && copied -> DisplayPath.IMPORT_AND_COPY
        imported -> DisplayPath.IMPORT
        copied -> DisplayPath.COPY
        else -> DisplayPath.UNAVAILABLE
    }
}

private suspend fun apkSha256(apk: File): String {
    val coroutine = currentCoroutineContext()
    val hash = MessageDigest.getInstance("SHA-256")
    apk.inputStream().use { input ->
        val buffer = ByteArray(64 * 1024)
        while (true) {
            coroutine.ensureActive()
            val count = input.read(buffer)
            if (count == -1) break
            hash.update(buffer, 0, count)
        }
    }
    return hash.digest().joinToString("") { "%02x".format(it.toInt() and 255) }
}
