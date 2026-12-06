package fans.irix.origami

import android.animation.ValueAnimator
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.delay
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiUiString

@Composable
internal fun StartingScreen(
    consoleLine: String? = null,
    onCancel: (() -> Unit)? = null,
    machineKey: String? = null,
    product: String? = null,
    readConsole: (suspend (String) -> ByteArray)? = null,
    modifier: Modifier = Modifier,
    renderer: () -> CubeRenderer = { NativeCube },
    animationsEnabled: () -> Boolean = { ValueAnimator.areAnimatorsEnabled() },
) {
    var latest by remember(machineKey) { mutableStateOf<String?>(null) }
    val reader by rememberUpdatedState(readConsole)
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    LaunchedEffect(machineKey, lifecycle) {
        val key = machineKey ?: return@LaunchedEffect
        lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) {
            while (true) {
                val read = reader
                if (read != null) {
                    try {
                        val bytes = read(key)
                        latest = newestStartingLine(bytes)
                    } catch (cancelled: CancellationException) {
                        throw cancelled
                    } catch (_: Exception) {
                        latest = null
                    }
                }
                delay(500)
            }
        }
    }
    val shown = latest ?: consoleLine
    Box(
        modifier.fillMaxSize().background(Color(0xff282a30)).testTag("starting-screen"),
    ) {
        StartingCube(product, renderer, animationsEnabled)
        Column(
            Modifier.align(Alignment.Center).padding(top = 170.dp),
            verticalArrangement = Arrangement.Center,
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Text(origamiUiString(OrigamiUiString.STARTING_UP_THE_SYSTEM),
                color = Color.White, style = MaterialTheme.typography.titleMedium, modifier = Modifier.padding(top = 20.dp))
            if (!shown.isNullOrBlank()) Text(shown, color = Color.White,
                style = MaterialTheme.typography.bodySmall, fontFamily = FontFamily.Monospace,
                maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.padding(top = 8.dp))
        }
        if (onCancel != null) {
            TextButton(onClick = onCancel, modifier = Modifier.align(Alignment.BottomCenter).padding(bottom = 24.dp)) {
                Text(origamiUiString(OrigamiUiString.CANCEL_START), color = Color.White)
            }
        }
    }
}

internal fun newestStartingLine(bytes: ByteArray): String? =
    bytes.toString(Charsets.UTF_8).split('\n', '\r')
        .asReversed().firstNotNullOfOrNull { line ->
            line.filterNot { it.isISOControl() }.trim().takeLast(256).takeIf { it.isNotEmpty() }
        }

@Composable
internal fun StartingOverlay(
    key: String,
    product: String?,
    finished: Boolean,
    onFinished: () -> Unit,
    onCancel: (() -> Unit)? = null,
    readConsole: (suspend (String) -> ByteArray)? = null,
    animationsEnabled: () -> Boolean = { ValueAnimator.areAnimatorsEnabled() },
    renderer: () -> CubeRenderer = { NativeCube },
) {
    val opacity = remember(key) { Animatable(1f) }
    LaunchedEffect(key, finished) {
        if (finished) {
            if (animationsEnabled()) opacity.animateTo(0f, tween(200)) else opacity.snapTo(0f)
            onFinished()
        }
    }
    StartingScreen(onCancel = onCancel, machineKey = key, product = product, readConsole = readConsole,
        renderer = renderer, animationsEnabled = animationsEnabled, modifier = Modifier.alpha(opacity.value).pointerInput(Unit) {
            awaitPointerEventScope { while (true) awaitPointerEvent().changes.forEach { it.consume() } }
        })
}
