package fans.irix.origami

import java.io.File
import java.nio.file.Files
import java.nio.file.NoSuchFileException
import java.nio.file.StandardCopyOption

internal fun androidMediaCache(cacheDir: File, noBackupFilesDir: File): File {
    val media = File(noBackupFilesDir, "media")
    val legacy = File(cacheDir, "media")
    if (!media.exists() && legacy.isDirectory) {
        try {
            // Both paths are in the app's data directory, so the move need not copy disks.
            Files.move(legacy.toPath(), media.toPath(), StandardCopyOption.ATOMIC_MOVE)
        } catch (failure: NoSuchFileException) {
            if (!Files.notExists(legacy.toPath())) throw failure
        }
    }
    return media
}
