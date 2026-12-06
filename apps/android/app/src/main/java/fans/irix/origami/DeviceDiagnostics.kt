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

internal suspend fun readDeviceIdentity(context: Context): List<Pair<String, String>> = withContext(Dispatchers.IO) {
    val app = context.applicationInfo
    @Suppress("DEPRECATION")
    val version = context.packageManager.getPackageInfo(context.packageName, 0)
    val apkHash = runCatching { apkSha256(File(app.sourceDir)) }.getOrNull()
    listOf(
        androidText("diagnostics.device") to Build.MODEL,
        androidText("diagnostics.android_api") to Build.VERSION.SDK_INT.toString(),
        androidText("diagnostics.android_build") to Build.FINGERPRINT,
        androidText("diagnostics.kernel_architecture") to Os.uname().machine,
        androidText("diagnostics.device_abis") to Build.SUPPORTED_ABIS.joinToString(),
        androidText("diagnostics.process_bitness") to if (Process.is64Bit()) "64" else "32",
        androidText("diagnostics.page_size") to Os.sysconf(OsConstants._SC_PAGESIZE).toString(),
        androidText("diagnostics.app_version") to "${version.versionName} (${version.longVersionCode})",
        androidText("diagnostics.apk_sha256") to (apkHash ?: androidText("diagnostics.unavailable")),
    )
}

internal fun deviceDiagnosticsReport(identity: List<Pair<String, String>>, machine: OrigamiMachine?): String {
    val view = machine?.view()
    val counters = machine?.androidDisplayCounters()
    val fields = identity.toMutableList()
    if (view != null) {
        fields += listOf(androidText("setup.engine") to view.engine, androidText("diagnostics.guest") to view.product, androidText("diagnostics.guest_state") to view.state.name)
    }
    fields += androidText("diagnostics.display_path") to androidText(measuredDisplayPath(counters).textKey)
    if (counters == null) {
        fields += androidText("diagnostics.display_counters") to androidText("diagnostics.unavailable")
    } else {
        fields += listOf(
            androidText("diagnostics.frames") to counters.frames.toString(),
            androidText("diagnostics.display_lines") to counters.lines.toString(),
            androidText("diagnostics.imported_lines") to counters.importedLines.toString(),
            androidText("diagnostics.copied_bytes") to counters.copiedBytes.toString(),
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

internal enum class DisplayPath(val textKey: String) {
    UNAVAILABLE("diagnostics.unavailable"),
    IMPORT_AND_COPY("diagnostics.import_and_copy"),
    IMPORT("diagnostics.import"),
    COPY("diagnostics.copy_pixels"),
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
