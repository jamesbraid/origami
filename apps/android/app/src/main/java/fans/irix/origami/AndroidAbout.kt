package fans.irix.origami

import android.content.ClipData
import android.content.ClipboardManager
import android.graphics.BitmapFactory
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.ListItem
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.PointerEventType
import androidx.compose.ui.input.pointer.PointerType
import androidx.compose.ui.input.pointer.isShiftPressed
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.viewinterop.AndroidView
import java.time.LocalTime
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject
import uniffi.origami_ffi.OrigamiComponent
import uniffi.origami_ffi.origamiAppVersion
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiCreditsJson
import uniffi.origami_ffi.origamiUiString
import uniffi.origami_ffi.origamiVersionLine
import uniffi.origami_ffi.OrigamiLibraryLabel
import uniffi.origami_ffi.origamiLibraryLabel

private enum class AboutPage { ABOUT, ACKNOWLEDGEMENTS, LICENCES, INVENTORY }

private data class AboutScene(val id: String, val file: String, val credit: String)

private data class AboutScenes(val scenes: List<AboutScene>, val order: List<String>, val initial: String?)

private fun JSONArray?.objects(): List<JSONObject> =
    if (this == null) emptyList() else (0 until length()).mapNotNull(::optJSONObject)

private fun JSONArray?.strings(): List<String> =
    if (this == null) emptyList() else (0 until length()).map { optString(it) }.filter(String::isNotEmpty)

private fun sceneManifest(manifest: JSONObject): AboutScenes {
    val scenes = manifest.optJSONArray("scenes").objects().map {
        AboutScene(it.getString("id"), it.getString("file"), it.getString("credit"))
    }
    val now = LocalTime.now()
    val selected = runCatching { NativeCube.sceneForTime(now.hour, now.minute) }.getOrNull()
    return AboutScenes(
        scenes,
        manifest.getJSONObject("about").optJSONArray("order").strings(),
        selected?.let(scenes::getOrNull)?.id,
    )
}

@OptIn(ExperimentalComposeUiApi::class, ExperimentalMaterial3Api::class)
@Composable
internal fun AndroidAbout(
    expanded: Boolean,
    onBack: () -> Unit,
    onInventory: ((complete: (String) -> Unit) -> Unit)? = null,
    onVersions: ((complete: (List<OrigamiComponent>, String) -> Unit) -> Unit)? = null,
    cubeRenderer: () -> CubeRenderer = { NativeCube },
) {
    val context = LocalContext.current
    val assets = context.assets
    val credits = remember { JSONObject(origamiCreditsJson()) }
    val version = remember { origamiAppVersion() }
    val clipboard = remember(context) { context.getSystemService(ClipboardManager::class.java) }
    var versions by remember { mutableStateOf<List<OrigamiComponent>>(emptyList()) }
    var versionReport by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(onVersions) {
        onVersions?.invoke { parts, report ->
            versions = parts
            versionReport = report
        }
    }
    val manifest by produceState<AboutScenes?>(null, assets) {
        value = withContext(Dispatchers.IO) {
            runCatching {
                assets.open("identity/scenes/scenes.json").bufferedReader().use { sceneManifest(JSONObject(it.readText())) }
            }.getOrNull()
        }
    }
    val sceneId = rememberSaveable { mutableStateOf<String?>(null) }
    val scene = manifest?.scenes?.firstOrNull { it.id == (sceneId.value ?: manifest?.initial) }
    val sceneIndex = manifest?.scenes?.indexOfFirst { it.id == scene?.id }?.takeIf { it >= 0 }
    val cubeEnabled = rememberCubeSurfaceEnabled()
    var cubeFailed by remember(cubeEnabled) { mutableStateOf(false) }
    var cubePresented by remember(cubeEnabled) { mutableStateOf(false) }
    var nativeCube by remember { mutableStateOf<NativeCubeSurface?>(null) }
    val image by produceState<ImageBitmap?>(null, assets, scene) {
        value = withContext(Dispatchers.IO) {
            scene?.let {
                runCatching { assets.open("identity/scenes/${it.file}").use { file -> BitmapFactory.decodeStream(file)?.asImageBitmap() } }
                    .getOrNull()
            }
        }
    }
    var page by remember { mutableStateOf(AboutPage.ABOUT) }
    var inventory by remember { mutableStateOf<String?>(null) }
    var sequence by remember { mutableStateOf("") }
    val back = {
        if (page == AboutPage.ABOUT) onBack() else page = AboutPage.ABOUT
    }
    val stepScene = {
        manifest?.let {
            val currentId = sceneId.value ?: it.initial
            val current = it.order.indexOf(currentId)
            if (it.order.isNotEmpty()) {
                val next = it.order[(current + 1) % it.order.size]
                sceneId.value = next
                val nextIndex = it.scenes.indexOfFirst { candidate -> candidate.id == next }
                if (nextIndex >= 0) nativeCube?.selectScene(nextIndex)
            }
        }
        Unit
    }
    val currentStepScene = rememberUpdatedState(stepScene)

    val content: @Composable () -> Unit = {
        if (page == AboutPage.LICENCES) {
            AboutLicences(credits)
        } else key(page) {
            val focus = remember { FocusRequester() }
            LaunchedEffect(focus) { focus.requestFocus() }
            Column(
                Modifier.fillMaxSize()
                    .onPreviewKeyEvent { event ->
                        if (event.type != KeyEventType.KeyDown || page != AboutPage.ABOUT) {
                            false
                        } else if (event.key == Key.DirectionRight && !manifest?.order.isNullOrEmpty()) {
                            stepScene()
                            true
                        } else {
                            val ch = event.nativeKeyEvent.unicodeChar
                            if (ch in 'a'.code..'z'.code) {
                                sequence = (sequence + ch.toChar()).takeLast(4)
                            } else {
                                sequence = ""
                            }
                            if (sequence == "hinv" && onInventory != null) {
                                sequence = ""
                                onInventory {
                                    if (page == AboutPage.ABOUT) {
                                        inventory = it
                                        page = AboutPage.INVENTORY
                                    }
                                }
                                true
                            } else {
                                false
                            }
                        }
                    }
                    .focusRequester(focus)
                    .focusable()
                    .verticalScroll(rememberScrollState())
                    .padding(horizontal = 24.dp, vertical = 8.dp),
            ) {
                when (page) {
                    AboutPage.ABOUT -> {
                        Box(
                            Modifier.fillMaxWidth().aspectRatio(2.4f).clip(MaterialTheme.shapes.extraLarge)
                                .background(MaterialTheme.colorScheme.surfaceVariant).pointerInput(Unit) {
                                // Not pointerInteropFilter: since Compose 1.9 it consumes mouse hover it
                                // declines, and the cube's view then never gets the shift-click.
                                awaitPointerEventScope {
                                    while (true) {
                                        val event = awaitPointerEvent()
                                        if (nativeCube == null && event.keyboardModifiers.isShiftPressed &&
                                            event.changes.all { it.type == PointerType.Mouse } && !manifest?.order.isNullOrEmpty()) {
                                            if (event.type == PointerEventType.Release) currentStepScene.value()
                                            event.changes.forEach { it.consume() }
                                        }
                                    }
                                }
                            }.testTag("about-scene-band"),
                            contentAlignment = Alignment.Center,
                        ) {
                            if (cubeEnabled && !cubeFailed && sceneIndex != null) {
                                AndroidView(
                                    factory = { viewContext ->
                                        cubePresented = false
                                        NativeCubeSurface(
                                            viewContext,
                                            -1,
                                            { cubePresented = true },
                                            { cubeFailed = true },
                                            renderer = cubeRenderer,
                                            initialScene = sceneIndex,
                                            onSurfaceReady = { cubePresented = false },
                                            onShiftClick = { currentStepScene.value() },
                                        ).also { nativeCube = it }
                                    },
                                    update = {
                                        nativeCube = it
                                        sceneIndex?.let(it::selectScene)
                                    },
                                    onRelease = {
                                        if (nativeCube === it) {
                                            nativeCube = null
                                            cubePresented = false
                                        }
                                    },
                                    modifier = Modifier.fillMaxSize().testTag("about-cube-native"),
                                )
                            }
                            if (!cubePresented || cubeFailed || !cubeEnabled) {
                                image?.let {
                                    Image(
                                        it,
                                        null,
                                        Modifier.fillMaxSize().testTag("about-cube-fallback-photo"),
                                        contentScale = ContentScale.Crop,
                                    )
                                }
                                IdentityCube(Modifier.size(128.dp).testTag("about-cube-static-fallback"))
                            }
                            if (cubePresented) Box(Modifier.fillMaxSize().testTag("about-cube-presented"))
                        }
                        Text(origamiUiString(OrigamiUiString.ORIGAMI), style = MaterialTheme.typography.headlineMedium,
                            modifier = Modifier.padding(top = 24.dp))
                        Text(origamiVersionLine(version), color = MaterialTheme.colorScheme.onSurfaceVariant)
                        versions.forEach { part ->
                            val value = part.version ?: origamiLibraryLabel(OrigamiLibraryLabel.NOT_FOUND)
                            ListItem(
                                headlineContent = { Text(part.name) },
                                supportingContent = { Text(value, fontFamily = FontFamily.Monospace) },
                                modifier = Modifier.clickable(enabled = versionReport != null) {
                                    versionReport?.let { clipboard.setPrimaryClip(ClipData.newPlainText("", it)) }
                                },
                            )
                        }
                        TextButton(
                            enabled = versionReport != null,
                            onClick = { versionReport?.let { clipboard.setPrimaryClip(ClipData.newPlainText("", it)) } },
                        ) {
                            ButtonIcon(R.drawable.ic_content_copy)
                            Text(origamiUiString(OrigamiUiString.COPY_VERSION_INFORMATION))
                        }
                        credits.optJSONObject("qemu")?.optString("label").nonBlankText()
                        credits.optString("copyright").nonBlankText()
                        AboutSection(OrigamiUiString.BUILT_ON)
                        credits.optJSONArray("built_on").objects().forEach {
                            AboutEntry(it.optString("name"), listOf(it.optString("by"), it.optString("note")))
                        }
                        if (credits.optJSONArray("thanks").objects().isNotEmpty() ||
                            credits.optJSONArray("photographs").objects().isNotEmpty() ||
                            credits.optJSONArray("artwork").objects().isNotEmpty()) {
                            AboutLink(origamiUiString(OrigamiUiString.ACKNOWLEDGEMENTS)) { page = AboutPage.ACKNOWLEDGEMENTS }
                        }
                        AboutLink(origamiUiString(OrigamiUiString.LICENCES)) { page = AboutPage.LICENCES }
                    }
                    AboutPage.ACKNOWLEDGEMENTS -> {
                        AboutSection(OrigamiUiString.ACKNOWLEDGEMENTS)
                        credits.optJSONArray("thanks").objects().forEach {
                            AboutEntry(it.optString("name"), listOf(it.optString("for")))
                        }
                        AboutSection(OrigamiUiString.PHOTOGRAPHS)
                        scene?.credit.nonBlankText()
                        credits.optJSONArray("photographs").objects().forEach {
                            AboutEntry(it.optString("title"), listOf(
                                listOf(it.optString("author"), it.optString("year"), it.optString("licence"))
                                    .filter(String::isNotBlank).joinToString(", "),
                                it.optString("changes"),
                            ))
                        }
                        AboutSection(OrigamiUiString.ARTWORK)
                        credits.optJSONArray("artwork").objects().forEach {
                            AboutEntry(it.optString("name"), listOf(it.optString("from")))
                        }
                    }
                    AboutPage.LICENCES -> Unit
                    AboutPage.INVENTORY -> SelectionContainer {
                        Text(inventory.orEmpty(), fontFamily = FontFamily.Monospace)
                    }
                }
            }
        }
    }

    val body: @Composable () -> Unit = {
        Column(Modifier.fillMaxSize()) {
            OrigamiTopBar(
                title = origamiUiString(when (page) {
                    AboutPage.ACKNOWLEDGEMENTS -> OrigamiUiString.ACKNOWLEDGEMENTS
                    AboutPage.LICENCES -> OrigamiUiString.LICENCES
                    else -> OrigamiUiString.ABOUT_ORIGAMI
                }),
                navigation = if (expanded && page == AboutPage.ABOUT) TopBarNavigation.CLOSE else TopBarNavigation.BACK,
                onNavigate = back,
                windowInsets = if (expanded) WindowInsets(0) else TopAppBarDefaults.windowInsets,
                colors = TopAppBarDefaults.topAppBarColors(containerColor = Color.Transparent),
            )
            Box(Modifier.weight(1f)) { content() }
        }
    }
    if (expanded) {
        Dialog(onDismissRequest = back) {
            Surface(Modifier.heightIn(max = 720.dp), shape = MaterialTheme.shapes.extraLarge) { body() }
        }
    } else {
        val backMotion = predictivePaneBack(previewLibrary = page == AboutPage.ABOUT && LocalPredictiveReturnsToLibrary.current, onBack = back)
        Box(Modifier.fillMaxSize().then(backMotion)) { body() }
    }
}

internal const val LICENCE_CHUNK_SIZE = 2_048
private const val LICENCE_BREAK_LOOKBACK = 128

@Composable
internal fun AboutLicences(credits: JSONObject) {
    SelectionContainer {
        LazyColumn(
            modifier = Modifier.fillMaxSize().testTag("about-licences"),
            contentPadding = PaddingValues(horizontal = 24.dp, vertical = 8.dp),
        ) {
            credits.optJSONObject("qemu")?.let {
                item {
                    AboutEntry(it.optString("label"), listOf(it.optString("note"), it.optString("url"), it.optString("archive_url")))
                }
            }
            credits.optJSONArray("licences").objects().forEach { licence ->
                item { Text(licence.optString("name"), style = MaterialTheme.typography.titleMedium) }
                licence.optJSONArray("entries").objects().forEach { entry ->
                    licenceTextRows(entry.optJSONArray("components").strings().joinToString(", "), heading = true)
                    licenceTextRows(entry.optString("text"), heading = false)
                }
            }
        }
    }
}

private fun LazyListScope.licenceTextRows(text: String, heading: Boolean) {
    if (text.isBlank()) return
    val count = text.lastIndex / LICENCE_CHUNK_SIZE + 1
    items(count) { index ->
        val start = if (index == 0) 0 else licenceBreak(text, index * LICENCE_CHUNK_SIZE)
        val end = if (index == count - 1) text.length else licenceBreak(text, (index + 1) * LICENCE_CHUNK_SIZE)
        Text(
            text.substring(start, end),
            modifier = Modifier.padding(bottom = if (!heading && index == count - 1) 12.dp else 0.dp),
            style = if (heading) MaterialTheme.typography.titleSmall else MaterialTheme.typography.bodyLarge,
        )
    }
}

private fun licenceBreak(text: String, offset: Int): Int {
    var whitespace: Int? = null
    for (i in offset - 1 downTo offset - LICENCE_BREAK_LOOKBACK) {
        if (text[i] == '\n') return i + 1
        if (whitespace == null && text[i].isWhitespace()) whitespace = i + 1
    }
    return whitespace ?: if (text[offset].isLowSurrogate()) offset - 1 else offset
}

@Composable
private fun AboutLink(label: String, onClick: () -> Unit) {
    OrigamiListItem(
        headlineContent = { Text(label) },
        trailingContent = { Icon(painterResource(R.drawable.ic_chevron_right), null) },
        modifier = Modifier.clickable(role = Role.Button, onClick = onClick),
    )
}

@Composable
private fun AboutSection(label: OrigamiUiString) {
    Text(
        origamiUiString(label),
        modifier = Modifier.padding(top = 20.dp, bottom = 8.dp),
        style = MaterialTheme.typography.titleMedium,
    )
}

@Composable
private fun AboutEntry(title: String, details: List<String>) {
    Column(Modifier.padding(bottom = 12.dp)) {
        if (title.isNotBlank()) Text(title, style = MaterialTheme.typography.titleSmall)
        details.forEach { it.nonBlankText() }
    }
}

@Composable
private fun String?.nonBlankText() {
    this?.takeIf(String::isNotBlank)?.let { Text(it) }
}
