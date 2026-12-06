package fans.irix.origami

import android.graphics.BitmapFactory
import androidx.compose.foundation.Image
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalContext
import org.json.JSONObject

@Composable
internal fun IdentityCube(modifier: Modifier = Modifier) {
    val assets = LocalContext.current.assets
    val artwork = remember(assets) {
        runCatching {
            assets.open("identity/cube-dark-256.webp").use { BitmapFactory.decodeStream(it)?.asImageBitmap() }
        }.getOrNull()
    }
    artwork?.let { Image(it, contentDescription = null, modifier = modifier) }
}

@Composable
internal fun identityChassisColor(product: String): Color? {
    val assets = LocalContext.current.assets
    val manifest = remember(assets) {
        runCatching {
            assets.open("identity/stills.json").bufferedReader().use { JSONObject(it.readText()) }
        }.getOrNull()
    }
    return remember(manifest, product) {
        val still = manifest?.optJSONObject("products")?.optString(product)?.takeIf { it.isNotEmpty() } ?: product
        val colour = manifest?.optJSONObject("stills")?.optJSONObject(still)?.optString("colour")
        colour?.let { runCatching { Color(android.graphics.Color.parseColor(it)) }.getOrNull() }
    }
}
