package fans.irix.origami

import android.graphics.BitmapFactory
import androidx.compose.foundation.Image
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.size
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.produceState
import androidx.compose.ui.graphics.ImageBitmap
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import org.json.JSONObject

internal fun machineStillId(manifest: JSONObject, topology: String?, product: String): String? {
    val topologyId = topology?.let { manifest.optJSONObject("topologies")?.optString(it) }?.takeIf { it.isNotEmpty() }
    val productId = manifest.optJSONObject("products")?.optString(product)?.takeIf { it.isNotEmpty() }
    val id = topologyId ?: productId ?: return null
    return id.takeIf { manifest.optJSONObject("stills")?.has(it) == true && it.matches(Regex("[a-z0-9-]+")) }
}

@Composable
internal fun MachineArtwork(product: String, topology: String?, hero: Boolean, modifier: Modifier = Modifier) {
    val assets = LocalContext.current.assets
    val dark = isSystemInDarkTheme()
    val request = listOf(product, topology, hero, dark)
    val result = produceState<Pair<List<Any?>, ImageBitmap?>?>(null, assets, product, topology, hero, dark) {
        val bitmap = withContext(Dispatchers.IO) {
            runCatching {
                val manifest = assets.open("identity/stills.json").bufferedReader().use { JSONObject(it.readText()) }
                val id = machineStillId(manifest, topology, product) ?: return@runCatching null
                val variant = if (hero) "hero" else "34"
                val mode = if (dark) "dark" else "light"
                assets.open("identity/stills/$id/$variant-$mode@2x.png").use { BitmapFactory.decodeStream(it)?.asImageBitmap() }
            }.getOrNull()
        }
        value = request to bitmap
    }.value
    val bitmap = result?.takeIf { it.first == request }?.second
    val tag = if (hero) "machine-hero" else "machine-still"
    Box(modifier.testTag(tag), contentAlignment = Alignment.Center) {
        if (bitmap != null) Image(bitmap, contentDescription = null, modifier = Modifier.fillMaxSize().testTag("$tag-image"))
        else androidx.compose.material3.Surface(modifier = Modifier.size(if (hero) 64.dp else 24.dp).testTag("$tag-fallback"), shape = MaterialTheme.shapes.medium, color = MaterialTheme.colorScheme.surfaceVariant) {}
    }
}
