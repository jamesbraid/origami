package fans.irix.origami

import android.app.Activity
import android.content.ContentResolver
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.CancellationSignal
import android.os.OperationCanceledException
import android.provider.OpenableColumns
import android.view.DragEvent
import java.util.concurrent.atomic.AtomicBoolean

internal enum class ExternalMediaSource { VIEW, SEND, SEND_MULTIPLE, DRAG }

internal sealed interface ExternalMediaIntakeSelection {
    data class Accepted(val source: ExternalMediaSource, val uri: String, val mimeTypeHint: String?) : ExternalMediaIntakeSelection
    data class TooMany(val count: Int) : ExternalMediaIntakeSelection
    data object MissingReadGrant : ExternalMediaIntakeSelection
    data object Unsupported : ExternalMediaIntakeSelection
}

internal data class ExternalMediaReference(
    val uri: Uri,
    val source: ExternalMediaSource,
    val mimeTypeHint: String?,
)

internal sealed interface ExternalMediaIntentResult {
    data class Accepted(val reference: ExternalMediaReference) : ExternalMediaIntentResult
    data class TooMany(val count: Int) : ExternalMediaIntentResult
    data object MissingReadGrant : ExternalMediaIntentResult
    data object Unsupported : ExternalMediaIntentResult
}

internal object ExternalMediaIntent {
    fun read(intent: Intent): ExternalMediaIntentResult {
        val source = when (intent.action) {
            Intent.ACTION_VIEW -> ExternalMediaSource.VIEW
            Intent.ACTION_SEND -> ExternalMediaSource.SEND
            Intent.ACTION_SEND_MULTIPLE -> ExternalMediaSource.SEND_MULTIPLE
            else -> return ExternalMediaIntentResult.Unsupported
        }
        val uris = mutableListOf<Uri>()
        when (source) {
            ExternalMediaSource.VIEW -> intent.data?.let(uris::add)
            ExternalMediaSource.SEND -> {
                parcelableUri(intent, Intent.EXTRA_STREAM)?.let(uris::add)
                collectClipUris(intent, uris)
            }
            ExternalMediaSource.SEND_MULTIPLE -> {
                for (uri in parcelableUriList(intent, Intent.EXTRA_STREAM)) {
                    addUnique(uris, uri)
                    if (uris.size > 1) break
                }
                collectClipUris(intent, uris)
            }
            ExternalMediaSource.DRAG -> return ExternalMediaIntentResult.Unsupported
        }
        if (source == ExternalMediaSource.VIEW) collectClipUris(intent, uris)
        val selection = externalMediaSelection(
            source,
            uris.map(Uri::toString),
            intent.flags and Intent.FLAG_GRANT_READ_URI_PERMISSION != 0,
            intent.type,
        )
        return when (selection) {
            is ExternalMediaIntakeSelection.Accepted -> ExternalMediaIntentResult.Accepted(
                ExternalMediaReference(Uri.parse(selection.uri), selection.source, selection.mimeTypeHint),
            )
            is ExternalMediaIntakeSelection.TooMany -> ExternalMediaIntentResult.TooMany(selection.count)
            ExternalMediaIntakeSelection.MissingReadGrant -> ExternalMediaIntentResult.MissingReadGrant
            ExternalMediaIntakeSelection.Unsupported -> ExternalMediaIntentResult.Unsupported
        }
    }

    private fun collectClipUris(intent: Intent, output: MutableList<Uri>) {
        val clip = intent.clipData ?: return
        for (index in 0 until clip.itemCount) {
            clip.getItemAt(index).uri?.let { addUnique(output, it) }
            if (output.size > 1) return
        }
    }

    private fun addUnique(output: MutableList<Uri>, uri: Uri) {
        if (output.none { it == uri }) output.add(uri)
    }

    @Suppress("DEPRECATION")
    private fun parcelableUri(intent: Intent, key: String): Uri? = if (Build.VERSION.SDK_INT >= 33) {
        intent.getParcelableExtra(key, Uri::class.java)
    } else {
        intent.getParcelableExtra(key) as? Uri
    }

    @Suppress("DEPRECATION")
    private fun parcelableUriList(intent: Intent, key: String): List<Uri> = if (Build.VERSION.SDK_INT >= 33) {
        intent.getParcelableArrayListExtra(key, Uri::class.java).orEmpty()
    } else {
        (intent.getParcelableArrayListExtra<Uri>(key) ?: arrayListOf())
    }
}

internal fun externalMediaSelection(
    source: ExternalMediaSource,
    rawUris: List<String>,
    hasReadGrant: Boolean,
    mimeTypeHint: String? = null,
): ExternalMediaIntakeSelection {
    if (!hasReadGrant) return ExternalMediaIntakeSelection.MissingReadGrant
    if (mimeTypeHint != null && mimeTypeHint.length > MAX_EXTERNAL_MEDIA_MIME_LENGTH) {
        return ExternalMediaIntakeSelection.Unsupported
    }
    val unique = rawUris.distinct()
    if (unique.isEmpty() || unique.any { it.length > MAX_EXTERNAL_MEDIA_URI_LENGTH || !isContentUri(it) }) {
        return ExternalMediaIntakeSelection.Unsupported
    }
    if (unique.size > 1) return ExternalMediaIntakeSelection.TooMany(unique.size)
    return ExternalMediaIntakeSelection.Accepted(source, unique.single(), mimeTypeHint)
}

private fun isContentUri(value: String): Boolean {
    if (!value.regionMatches(0, "content://", 0, 10, ignoreCase = true)) return false
    return value.substring(10).substringBefore('/').substringBefore('?').substringBefore('#').isNotEmpty()
}

internal fun Activity.readExternalMediaDrop(event: DragEvent): ExternalMediaDropResult {
    if (event.action != DragEvent.ACTION_DROP) return ExternalMediaDropResult.Unsupported
    val permission = requestDragAndDropPermissions(event) ?: return ExternalMediaDropResult.MissingReadGrant
    val clip = event.clipData
    val uris = mutableListOf<Uri>()
    if (clip != null) {
        for (index in 0 until clip.itemCount) {
            clip.getItemAt(index).uri?.let { if (uris.none { existing -> existing == it }) uris.add(it) }
            if (uris.size > 1) break
        }
    }
    val selection = externalMediaSelection(ExternalMediaSource.DRAG, uris.map(Uri::toString), true)
    return when (selection) {
        is ExternalMediaIntakeSelection.Accepted -> ExternalMediaDropResult.Accepted(
            ExternalMediaDragLease(ExternalMediaReference(Uri.parse(selection.uri), ExternalMediaSource.DRAG, null), permission),
        )
        is ExternalMediaIntakeSelection.TooMany -> {
            permission.release()
            ExternalMediaDropResult.TooMany(selection.count)
        }
        ExternalMediaIntakeSelection.MissingReadGrant -> {
            permission.release()
            ExternalMediaDropResult.MissingReadGrant
        }
        ExternalMediaIntakeSelection.Unsupported -> {
            permission.release()
            ExternalMediaDropResult.Unsupported
        }
    }
}

internal sealed interface ExternalMediaDropResult {
    data class Accepted(val lease: ExternalMediaDragLease) : ExternalMediaDropResult
    data class TooMany(val count: Int) : ExternalMediaDropResult
    data object MissingReadGrant : ExternalMediaDropResult
    data object Unsupported : ExternalMediaDropResult
}

internal class ExternalMediaDragLease internal constructor(
    val reference: ExternalMediaReference,
    private val permission: android.view.DragAndDropPermissions,
) : AutoCloseable {
    private val released = AtomicBoolean(false)

    override fun close() {
        if (released.compareAndSet(false, true)) permission.release()
    }
}

internal data class ExternalMediaMetadata(val displayName: String?, val mimeType: String?) {
    companion object {
        fun read(
            resolver: ContentResolver, reference: ExternalMediaReference, cancellation: CancellationSignal? = null,
        ): ExternalMediaMetadata {
            val name = try {
                resolver.query(reference.uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null, cancellation)?.use { cursor ->
                    val index = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                    if (index >= 0 && cursor.moveToFirst() && !cursor.isNull(index)) {
                        cursor.getString(index)?.take(MAX_EXTERNAL_MEDIA_NAME_LENGTH)
                    } else null
                }
            } catch (cancelled: OperationCanceledException) {
                throw cancelled
            } catch (_: Exception) {
                null
            }
            val mimeTypeHint = reference.mimeTypeHint?.takeIf { it.length <= MAX_EXTERNAL_MEDIA_MIME_LENGTH }
            return ExternalMediaMetadata(name, mimeTypeHint)
        }
    }
}

private const val MAX_EXTERNAL_MEDIA_URI_LENGTH = 4096
private const val MAX_EXTERNAL_MEDIA_NAME_LENGTH = 512
private const val MAX_EXTERNAL_MEDIA_MIME_LENGTH = 127
