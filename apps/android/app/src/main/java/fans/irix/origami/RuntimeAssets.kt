package fans.irix.origami

import android.content.res.AssetManager
import android.system.Os
import java.io.File
import java.io.InputStream
import java.nio.file.Files
import java.nio.file.StandardCopyOption
import java.security.MessageDigest

private const val RELEASE_DIGEST = "ORIGAMI_ANDROID_QEMU_PROVENANCE_SHA256"

internal enum class RuntimeAssetsProblem { NO_PROVENANCE, PROVENANCE_CHANGED, DIRECTORY_IS_A_LINK, CANNOT_CREATE_DIRECTORY }

/** The runtime copy failed for [problem]; the screen shows a typed string, so the cause is only for the log. */
internal class RuntimeAssetsException(val problem: RuntimeAssetsProblem) : IllegalStateException(problem.name)

private fun need(ok: Boolean, problem: RuntimeAssetsProblem) {
    if (!ok) throw RuntimeAssetsException(problem)
}

internal interface QemuRuntimeAssets {
    fun list(path: String): Array<String>?
    fun open(path: String): InputStream
}

fun copyQemuRuntimeData(assets: AssetManager, root: File) =
    copyQemuRuntimeData(object : QemuRuntimeAssets {
        override fun list(path: String) = assets.list(path)
        override fun open(path: String) = assets.open(path)
    }, root)

@Synchronized
internal fun copyQemuRuntimeData(assets: QemuRuntimeAssets, root: File) {
    val bundled = assets.list("qemu") ?: emptyArray()
    if ("release.json" !in bundled) throw RuntimeAssetsException(RuntimeAssetsProblem.NO_PROVENANCE)
    val bytes = assets.open("qemu/release.json").use { it.readBytes() }
    val hash = MessageDigest.getInstance("SHA-256").digest(bytes).joinToString("") { byte -> "%02x".format(byte) }
    val previous = Os.getenv(RELEASE_DIGEST)
    need(previous == null || previous == hash, RuntimeAssetsProblem.PROVENANCE_CHANGED)

    need(!Files.isSymbolicLink(root.toPath()), RuntimeAssetsProblem.DIRECTORY_IS_A_LINK)
    need(root.isDirectory || root.mkdirs(), RuntimeAssetsProblem.CANNOT_CREATE_DIRECTORY)
    // A catalogue left by an earlier build must not stand in for QEMU's own machine list.
    Files.deleteIfExists(File(root, "sgi-machines.json").toPath())
    copyAsset(File(root, "release.json")) { bytes.inputStream() }
    if (previous == null) Os.setenv(RELEASE_DIGEST, hash, false)
}

private fun copyAsset(destination: File, open: () -> InputStream) {
    val temporary = File.createTempFile("qemu-", ".tmp", destination.parentFile)
    try {
        open().use { input ->
            temporary.outputStream().use { output -> input.copyTo(output) }
        }
        Files.move(temporary.toPath(), destination.toPath(), StandardCopyOption.REPLACE_EXISTING)
    } finally {
        temporary.delete()
    }
}
