package fans.irix.origami

import androidx.compose.ui.graphics.Color
import org.junit.Assert.assertEquals
import org.junit.Test

class OrigamiThemeTest {
    @Test fun fallbackColoursMatchDesign() {
        assertEquals(Color(0xFF555992), origamiLightColors.primary)
        assertEquals(Color(0xFFFBF8FF), origamiLightColors.surface)
        assertEquals(Color(0xFFBEC2FF), origamiDarkColors.primary)
        assertEquals(Color(0xFF131318), origamiDarkColors.surface)
        assertEquals(Color(0xFFEAE7EF), origamiLightColors.surfaceContainerHigh)
        assertEquals(Color(0xFF34343A), origamiDarkColors.surfaceContainerHighest)
    }

    @Test fun highContrastColorsMatchGeneratedSeed() {
        assertEquals(Color(0xFF22265C), origamiHighContrastLight.primary)
        assertEquals(Color(0xFFF0EEFF), origamiHighContrastDark.primary)
        assertEquals(Color.Black, origamiHighContrastLight.onSurface)
        assertEquals(Color.White, origamiHighContrastDark.onSurface)
    }

    @Test fun statusColoursStayFixedAcrossSchemes() {
        assertEquals(Color(0xFF1B6D24), origamiStatusColors(false).success)
        assertEquals(Color(0xFFFFB86E), origamiStatusColors(true).caution)
    }
}
