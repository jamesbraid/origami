package fans.irix.origami

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlin.math.round
import kotlin.math.roundToInt
import uniffi.origami_ffi.OrigamiOsview
import uniffi.origami_ffi.OrigamiOsviewBar
import uniffi.origami_ffi.OrigamiOsviewSegment
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiUiString
import uniffi.origami_ffi.OrigamiAndroidError
import uniffi.origami_ffi.origamiTitleWithColon

internal data class CpuLoadSegment(val start: Float, val end: Float, val rgb: UInt)

internal fun cpuLoadSegments(segments: List<OrigamiOsviewSegment>): List<CpuLoadSegment> {
    var at = 0f
    return segments.mapNotNull { segment ->
        if (!segment.fraction.isFinite() || segment.fraction <= 0f || at == 1f) return@mapNotNull null
        val start = at
        at = (start + segment.fraction).coerceAtMost(1f)
        CpuLoadSegment(start, at, segment.rgb)
    }
}

internal suspend fun pollCpuLoad(sample: suspend () -> OrigamiOsview, publish: (OrigamiOsview) -> Unit) {
    while (true) {
        val scene = sample()
        currentCoroutineContext().ensureActive()
        publish(scene)
        delay(500)
    }
}

@Composable
internal fun AndroidCpuLoad(
    sample: suspend () -> OrigamiOsview,
    overlay: Boolean,
    modifier: Modifier = Modifier,
) {
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    var scene by remember(sample) { mutableStateOf<OrigamiOsview?>(null) }
    var error by remember(sample) { mutableStateOf<String?>(null) }
    LaunchedEffect(lifecycle, sample) {
        lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            try {
                pollCpuLoad(sample) {
                    scene = it
                    error = null
                }
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (failure: Exception) {
                error = failureText(failure, OrigamiAndroidError.COULD_NOT_LOAD_DIAGNOSTICS)
            }
        }
    }
    val view = scene
    val background = osviewColor(view?.background ?: 0xbfbfbfu)
    Column(
        modifier.fillMaxWidth().background(background.copy(alpha = if (overlay) 0.9f else 1f))
            .verticalScroll(rememberScrollState()).padding(horizontal = 8.dp),
    ) {
        if (view == null || view.bars.isEmpty() || error != null) {
            Text(
                error ?: view?.note ?: origamiUiString(OrigamiUiString.READING),
                Modifier.padding(vertical = 8.dp), color = Color.Black, fontSize = 11.sp,
            )
        } else {
            view.bars.forEach { CpuLoadBar(it, view) }
        }
        view?.caption?.takeIf { it.isNotBlank() }?.let {
            Text(it, Modifier.padding(bottom = 4.dp), color = Color.DarkGray, fontSize = 10.sp)
        }
    }
}

@Composable
private fun CpuLoadBar(bar: OrigamiOsviewBar, view: OrigamiOsview) {
    val segments = remember(bar.segments) { cpuLoadSegments(bar.segments) }
    val readable = bar.legend.zip(bar.segments).joinToString(", ") { (key, segment) ->
        val fraction = segment.fraction.takeIf(Float::isFinite)?.coerceIn(0f, 1f) ?: 0f
        "${(fraction * 100).roundToInt()}% ${key.label}"
    }
    Column(
        Modifier.fillMaxWidth().height(40.dp).padding(vertical = 3.dp).clearAndSetSemantics {
            contentDescription = "${bar.title}: $readable"
        },
        verticalArrangement = Arrangement.SpaceBetween,
    ) {
        Row(
            Modifier.horizontalScroll(rememberScrollState()), horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(origamiTitleWithColon(bar.title), color = Color.Black, fontSize = 11.sp, fontWeight = FontWeight.Bold)
            bar.legend.forEach { key ->
                Text(key.label, color = osviewColor(key.rgb), fontSize = 10.sp, fontWeight = FontWeight.Bold)
            }
        }
        Canvas(Modifier.fillMaxWidth().height(19.dp)) {
            val edge = 2.dp.toPx()
            val ruler = 3.dp.toPx()
            val width = (size.width - 2 * edge).coerceAtLeast(0f)
            val barHeight = (size.height - edge - ruler).coerceAtLeast(0f)
            drawRect(osviewColor(view.barBackground))
            segments.forEach {
                drawRect(
                    osviewColor(it.rgb),
                    topLeft = Offset(edge + width * it.start, edge),
                    size = Size(width * (it.end - it.start), barHeight),
                )
            }
            val ticks = view.ticks.coerceAtMost(100u).toInt()
            for (tick in 1 until ticks) {
                val x = round(edge + width * tick / ticks)
                drawLine(Color.Black, Offset(x, size.height - ruler * 2), Offset(x, size.height), strokeWidth = 1f)
            }
        }
    }
}

private fun osviewColor(rgb: UInt): Color = Color((rgb or 0xff000000u).toInt())
