package fans.irix.origami

import androidx.compose.foundation.layout.size
import androidx.compose.material3.MaterialTheme
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.unit.dp
import org.json.JSONObject
import androidx.compose.runtime.getValue
import androidx.compose.runtime.setValue
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Rule
import org.junit.Test

class MachineArtworkTest {
    @get:Rule val compose = createComposeRule()

    @Test fun manifestMappingAndMissingArtworkFallback() {
        val manifest = JSONObject("""{"topologies":{"indy":"indy"},"products":{"octane2":"octane2"},"stills":{"indy":{},"octane2":{}}}""")
        assertEquals("indy", machineStillId(manifest, "indy", "octane2"))
        assertEquals("octane2", machineStillId(manifest, null, "octane2"))
        assertNull(machineStillId(manifest, "unknown", "unknown"))
        compose.setContent { MaterialTheme { MachineArtwork("unknown", null, false, Modifier.size(40.dp)) } }
        compose.onNodeWithTag("machine-still-fallback").assertIsDisplayed()
    }

    @Test fun packagedStillsRenderWhenAvailable() {
        val context = androidx.test.platform.app.InstrumentationRegistry.getInstrumentation().targetContext
        val variants = context.assets.list("identity/stills/indy").orEmpty()
        org.junit.Assume.assumeTrue("pinned Indy stills are not staged", variants.contains("34-light@2x.png"))
        var product by androidx.compose.runtime.mutableStateOf("indy")
        var dark by androidx.compose.runtime.mutableStateOf(false)
        compose.setContent {
            val configuration = android.content.res.Configuration(androidx.compose.ui.platform.LocalConfiguration.current).apply {
                uiMode = (uiMode and android.content.res.Configuration.UI_MODE_NIGHT_MASK.inv()) or
                    if (dark) android.content.res.Configuration.UI_MODE_NIGHT_YES else android.content.res.Configuration.UI_MODE_NIGHT_NO
            }
            androidx.compose.runtime.CompositionLocalProvider(androidx.compose.ui.platform.LocalConfiguration provides configuration) {
                MaterialTheme { MachineArtwork(product, product, false, Modifier.size(40.dp)) }
            }
        }
        for (machine in listOf("indy", "octane2")) for (night in listOf(false, true)) {
            compose.runOnIdle { product = machine; dark = night }
            compose.waitUntil(10_000) { compose.onAllNodes(hasTestTag("machine-still-image")).fetchSemanticsNodes().size == 1 }
            compose.onNodeWithTag("machine-still-image").assertIsDisplayed()
        }
    }
}
