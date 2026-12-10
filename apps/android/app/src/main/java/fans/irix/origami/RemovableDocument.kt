package fans.irix.origami

import android.content.ContentResolver
import android.net.Uri
import java.io.File
import java.io.IOException
import java.util.UUID

/** Run off the UI thread. The attach callback must wait for the core copy to finish. */
internal fun attachRemovableDocument(
    resolver: ContentResolver,
    uri: Uri,
    stagingRoot: File,
    cancel: MediaCancellation,
    attach: (File, MediaCancellation) -> Unit,
) {
    if (!stagingRoot.isDirectory && !stagingRoot.mkdirs()) throw MediaProblemException(MediaProblem.CANNOT_PREPARE)
    val stage = File(stagingRoot, UUID.randomUUID().toString())
    reserveMediaStage(stage)
    if (!stage.mkdir()) {
        removeMediaStage(stage)
        throw MediaProblemException(MediaProblem.CANNOT_PREPARE)
    }
    try {
        val media = stageDocument(resolver, uri, stage, "cd", cancel)
        if (cancel.isCancelled()) throw MediaCancelledException()
        checkRawCd(media)
        attach(media, cancel)
    } finally {
        removeMediaStage(stage)
    }
}

internal fun checkRawCd(media: File) {
    if (media.length() == 0L || media.extension.lowercase() !in setOf("iso", "img", "raw")) {
        throw MediaProblemException(MediaProblem.NOT_A_RAW_CD)
    }
    val header = ByteArray(8)
    val count = media.inputStream().use { it.read(header) }
    if ((count >= 4 && header.sliceArray(0..3).contentEquals(byteArrayOf(0x51, 0x46, 0x49, 0xfb.toByte()))) ||
        (count >= 8 && header.contentEquals("MComprHD".toByteArray()))) {
        throw MediaProblemException(MediaProblem.NOT_A_RAW_CD)
    }
}
