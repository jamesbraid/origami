package fans.irix.origami

import android.app.UiModeManager
import android.content.Context
import android.os.Build
import androidx.compose.foundation.background
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.Typography
import androidx.compose.material3.Shapes
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.dynamicDarkColorScheme
import androidx.compose.material3.dynamicLightColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp

internal val origamiLightColors = lightColorScheme(
    primary = Color(0xFF555992), onPrimary = Color.White,
    primaryContainer = Color(0xFFE0E0FF), onPrimaryContainer = Color(0xFF3E4278),
    secondary = Color(0xFF5C5D72), onSecondary = Color.White,
    secondaryContainer = Color(0xFFDEDDF6), onSecondaryContainer = Color(0xFF444559),
    tertiary = Color(0xFF906981), onTertiary = Color.White,
    tertiaryContainer = Color(0xFF906981), onTertiaryContainer = Color.White,
    error = Color(0xFFBA1A1A), onError = Color.White,
    errorContainer = Color(0xFFFFDAD6), onErrorContainer = Color(0xFF93000A),
    surface = Color(0xFFFBF8FF), onSurface = Color(0xFF1B1B21),
    surfaceVariant = Color(0xFFE4E1EC), onSurfaceVariant = Color(0xFF46464F),
    surfaceContainerLowest = Color.White, surfaceContainerLow = Color(0xFFF5F2FA),
    surfaceContainer = Color(0xFFF0ECF4), surfaceContainerHigh = Color(0xFFEAE7EF),
    surfaceContainerHighest = Color(0xFFE4E1E9), surfaceDim = Color(0xFFDBD9E0),
    surfaceBright = Color(0xFFFBF8FF), inverseSurface = Color(0xFF303036),
    inverseOnSurface = Color(0xFFF2EFF7), inversePrimary = Color(0xFFBEC2FF),
    outline = Color(0xFF74737D), outlineVariant = Color(0xFFC7C5D0), scrim = Color.Black,
    background = Color(0xFFFBF8FF), onBackground = Color(0xFF1B1B21),
)

internal val origamiDarkColors = darkColorScheme(
    primary = Color(0xFFBEC2FF), onPrimary = Color(0xFF272B60),
    primaryContainer = Color(0xFF3E4278), onPrimaryContainer = Color(0xFFE0E0FF),
    secondary = Color(0xFFC5C4DD), onSecondary = Color(0xFF2E2F42),
    secondaryContainer = Color(0xFF444559), onSecondaryContainer = Color(0xFFE1E0F9),
    tertiary = Color(0xFFE8B9D5), onTertiary = Color(0xFF46263B),
    tertiaryContainer = Color(0xFFAE849E), onTertiaryContainer = Color.Black,
    error = Color(0xFFFFB4AB), onError = Color(0xFF690005),
    errorContainer = Color(0xFF93000A), onErrorContainer = Color(0xFFFFDAD6),
    surface = Color(0xFF131318), onSurface = Color(0xFFE4E1E9),
    surfaceVariant = Color(0xFF46464F), onSurfaceVariant = Color(0xFFC7C5D0),
    surfaceContainerLowest = Color(0xFF0E0E13), surfaceContainerLow = Color(0xFF1B1B21),
    surfaceContainer = Color(0xFF1F1F25), surfaceContainerHigh = Color(0xFF2A292F),
    surfaceContainerHighest = Color(0xFF34343A), surfaceDim = Color(0xFF131318),
    surfaceBright = Color(0xFF39393F), inverseSurface = Color(0xFFE4E1E9),
    inverseOnSurface = Color(0xFF303036), inversePrimary = Color(0xFF555992),
    outline = Color(0xFF91909A), outlineVariant = Color(0xFF46464F), scrim = Color.Black,
    background = Color(0xFF131318), onBackground = Color(0xFFE4E1E9),
)

internal val origamiHighContrastLight = lightColorScheme(
    primary = Color(0xFF22265C),
    onPrimary = Color(0xFFFFFFFF),
    primaryContainer = Color(0xFF40447B),
    onPrimaryContainer = Color(0xFFFFFFFF),
    secondary = Color(0xFF2A2B3D),
    onSecondary = Color(0xFFFFFFFF),
    secondaryContainer = Color(0xFF47485C),
    onSecondaryContainer = Color(0xFFFFFFFF),
    tertiary = Color(0xFF412237),
    onTertiary = Color(0xFFFFFFFF),
    tertiaryContainer = Color(0xFF613E55),
    onTertiaryContainer = Color(0xFFFFFFFF),
    error = Color(0xFF600004),
    onError = Color(0xFFFFFFFF),
    errorContainer = Color(0xFF98000A),
    onErrorContainer = Color(0xFFFFFFFF),
    surface = Color(0xFFFBF8FF),
    onSurface = Color(0xFF000000),
    surfaceVariant = Color(0xFFE4E1EC),
    onSurfaceVariant = Color(0xFF000000),
    surfaceContainerLowest = Color(0xFFFFFFFF),
    surfaceContainerLow = Color(0xFFF2EFF7),
    surfaceContainer = Color(0xFFE4E1E9),
    surfaceContainerHigh = Color(0xFFD6D3DB),
    surfaceContainerHighest = Color(0xFFC8C5CD),
    surfaceDim = Color(0xFFBAB8BF),
    surfaceBright = Color(0xFFFBF8FF),
    inverseSurface = Color(0xFF303036),
    inverseOnSurface = Color(0xFFFFFFFF),
    inversePrimary = Color(0xFFBEC2FF),
    outline = Color(0xFF2B2B34),
    outlineVariant = Color(0xFF494851),
    scrim = Color(0xFF000000),
    background = Color(0xFFFBF8FF),
    onBackground = Color(0xFF1B1B21),
)

internal val origamiHighContrastDark = darkColorScheme(
    primary = Color(0xFFF0EEFF),
    onPrimary = Color(0xFF000000),
    primaryContainer = Color(0xFFBABEFD),
    onPrimaryContainer = Color(0xFF00003C),
    secondary = Color(0xFFF0EEFF),
    onSecondary = Color(0xFF000000),
    secondaryContainer = Color(0xFFC1C0D9),
    onSecondaryContainer = Color(0xFF080A1B),
    tertiary = Color(0xFFFFEBF4),
    onTertiary = Color(0xFF000000),
    tertiaryContainer = Color(0xFFE4B5D1),
    onTertiaryContainer = Color(0xFF000000),
    error = Color(0xFFFFECE9),
    onError = Color(0xFF000000),
    errorContainer = Color(0xFFFFAEA4),
    onErrorContainer = Color(0xFF220001),
    surface = Color(0xFF131318),
    onSurface = Color(0xFFFFFFFF),
    surfaceVariant = Color(0xFF46464F),
    onSurfaceVariant = Color(0xFFFFFFFF),
    surfaceContainerLowest = Color(0xFF000000),
    surfaceContainerLow = Color(0xFF1F1F25),
    surfaceContainer = Color(0xFF303036),
    surfaceContainerHigh = Color(0xFF3B3B41),
    surfaceContainerHighest = Color(0xFF47464C),
    surfaceDim = Color(0xFF131318),
    surfaceBright = Color(0xFF504F56),
    inverseSurface = Color(0xFFE4E1E9),
    inverseOnSurface = Color(0xFF000000),
    inversePrimary = Color(0xFF3F437A),
    outline = Color(0xFFF1EEFA),
    outlineVariant = Color(0xFFC3C1CC),
    scrim = Color(0xFF000000),
    background = Color(0xFF131318),
    onBackground = Color(0xFFE4E1E9),
)

data class OrigamiStatusColors(val success: Color, val caution: Color, val successContainer: Color, val cautionContainer: Color)

internal fun origamiStatusColors(dark: Boolean) = if (dark) {
    OrigamiStatusColors(Color(0xFF88D982), Color(0xFFFFB86E), Color(0xFF005312), Color(0xFF693C00))
} else {
    OrigamiStatusColors(Color(0xFF1B6D24), Color(0xFF8A5100), Color(0xFFA3F69C), Color(0xFFFFDCBD))
}

private val LocalStatusColors = staticCompositionLocalOf { origamiStatusColors(false) }
object OrigamiThemeColors {
    val status: OrigamiStatusColors @Composable get() = LocalStatusColors.current
}

enum class OrigamiStatusTone { Success, Caution, Critical, None }

@Composable
fun OrigamiTheme(content: @Composable () -> Unit) {
    val dark = isSystemInDarkTheme()
    val context = LocalContext.current
    val manager = context.getSystemService(Context.UI_MODE_SERVICE) as UiModeManager
    var contrast by remember { mutableFloatStateOf(if (Build.VERSION.SDK_INT >= 34) manager.contrast else 0f) }
    if (Build.VERSION.SDK_INT >= 34) {
        DisposableEffect(manager) {
            val listener = UiModeManager.ContrastChangeListener { contrast = it }
            manager.addContrastChangeListener(context.mainExecutor, listener)
            onDispose { manager.removeContrastChangeListener(listener) }
        }
    }
    val fallback = if (dark) origamiDarkColors else origamiLightColors
    val colors = if (contrast > 0.5f) {
        if (dark) origamiHighContrastDark else origamiHighContrastLight
    } else if (Build.VERSION.SDK_INT >= 31) {
        runCatching { if (dark) dynamicDarkColorScheme(context) else dynamicLightColorScheme(context) }.getOrDefault(fallback)
    } else fallback
    CompositionLocalProvider(LocalStatusColors provides origamiStatusColors(dark)) {
        MaterialTheme(colorScheme = colors, typography = Typography(), shapes = Shapes(), content = content)
    }
}

@Composable
fun OrigamiStatus(label: String, tone: OrigamiStatusTone, modifier: Modifier = Modifier) {
    val color = when (tone) {
        OrigamiStatusTone.Success -> OrigamiThemeColors.status.success
        OrigamiStatusTone.Caution -> OrigamiThemeColors.status.caution
        OrigamiStatusTone.Critical -> MaterialTheme.colorScheme.error
        OrigamiStatusTone.None -> MaterialTheme.colorScheme.onSurfaceVariant
    }
    Row(modifier = modifier, horizontalArrangement = Arrangement.spacedBy(4.dp), verticalAlignment = androidx.compose.ui.Alignment.CenterVertically) {
        Box(Modifier.size(8.dp).background(color, CircleShape))
        Text(label, color = color, style = MaterialTheme.typography.labelMedium)
    }
}
