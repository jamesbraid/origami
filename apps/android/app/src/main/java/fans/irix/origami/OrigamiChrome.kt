package fans.irix.origami

import androidx.annotation.DrawableRes
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.IconButtonColors
import androidx.compose.material3.IconButtonDefaults
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ProvideTextStyle
import androidx.compose.material3.PlainTooltip
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TooltipBox
import androidx.compose.material3.TooltipDefaults
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarColors
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.material3.TopAppBarScrollBehavior
import androidx.compose.material3.rememberTooltipState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.painter.Painter
import androidx.compose.ui.graphics.vector.rememberVectorPainter
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiUiString

internal enum class TopBarNavigation { BACK, CLOSE, CANCEL }

/** An icon button whose label is both its spoken name and its tooltip. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun TooltipIconButton(
    painter: Painter,
    label: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    colors: IconButtonColors = IconButtonDefaults.iconButtonColors(),
) {
    TooltipBox(
        positionProvider = TooltipDefaults.rememberPlainTooltipPositionProvider(),
        tooltip = { PlainTooltip { Text(label) } },
        state = rememberTooltipState(),
    ) {
        IconButton(onClick = onClick, enabled = enabled, modifier = modifier, colors = colors) {
            Icon(painter, contentDescription = label)
        }
    }
}

@Composable
internal fun NavigationButton(navigation: TopBarNavigation, onClick: () -> Unit) {
    val (icon, label) = when (navigation) {
        TopBarNavigation.BACK -> Icons.AutoMirrored.Filled.ArrowBack to origamiUiString(OrigamiUiString.BACK)
        TopBarNavigation.CLOSE -> Icons.Filled.Close to origamiUiString(OrigamiUiString.CLOSE)
        TopBarNavigation.CANCEL -> Icons.Filled.Close to origamiUiString(OrigamiUiString.CANCEL)
    }
    TooltipIconButton(rememberVectorPainter(icon), label, onClick, Modifier.testTag("top-bar-navigation"))
}

@Composable
internal fun MoreIcon(): Painter = rememberVectorPainter(Icons.Filled.MoreVert)

/** The app's top app bar: a title with an optional subtitle, navigation, and actions. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun OrigamiTopBar(
    title: String,
    modifier: Modifier = Modifier,
    subtitle: String? = null,
    navigation: TopBarNavigation? = null,
    onNavigate: () -> Unit = {},
    actions: @Composable RowScope.() -> Unit = {},
    scrollBehavior: TopAppBarScrollBehavior? = null,
    windowInsets: WindowInsets = TopAppBarDefaults.windowInsets,
    colors: TopAppBarColors = TopAppBarDefaults.topAppBarColors(),
) {
    val shownSubtitle = subtitle?.takeIf { it.isNotBlank() }
    // The bar grows past its 64 dp when large fonts need the room, so the subtitle never clips.
    val type = MaterialTheme.typography
    val textHeight = with(LocalDensity.current) {
        type.titleLarge.lineHeight.toDp() + (if (shownSubtitle != null) type.bodyMedium.lineHeight.toDp() else 0.dp)
    }
    TopAppBar(
        title = {
            Column(Modifier.semantics(mergeDescendants = true) { heading() }) {
                Text(title, maxLines = 1, overflow = TextOverflow.Ellipsis)
                shownSubtitle?.let {
                    Text(it, maxLines = 1, overflow = TextOverflow.Ellipsis,
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
            }
        },
        modifier = modifier,
        navigationIcon = { navigation?.let { NavigationButton(it, onNavigate) } },
        actions = actions,
        expandedHeight = maxOf(TopAppBarDefaults.TopAppBarExpandedHeight, textHeight + 16.dp),
        scrollBehavior = scrollBehavior,
        windowInsets = windowInsets,
        colors = colors,
    )
}

internal enum class BannerTone { INFO, CAUTION, CRITICAL }

/** An inline banner for a standing condition, with at most one action. */
@Composable
internal fun OrigamiBanner(
    text: String,
    @DrawableRes icon: Int,
    modifier: Modifier = Modifier,
    title: String? = null,
    tone: BannerTone = BannerTone.INFO,
    actionLabel: String? = null,
    onAction: (() -> Unit)? = null,
) {
    val colors = MaterialTheme.colorScheme
    val (container, content) = when (tone) {
        BannerTone.INFO -> colors.secondaryContainer to colors.onSecondaryContainer
        BannerTone.CAUTION -> colors.tertiaryContainer to colors.onTertiaryContainer
        BannerTone.CRITICAL -> colors.errorContainer to colors.onErrorContainer
    }
    Surface(modifier.fillMaxWidth(), color = container, contentColor = content, shape = RoundedCornerShape(16.dp)) {
        Row(Modifier.padding(start = 16.dp, end = 8.dp, top = 12.dp, bottom = 12.dp),
            verticalAlignment = Alignment.CenterVertically) {
            Icon(painterResource(icon), contentDescription = null, Modifier.size(24.dp))
            Column(Modifier.weight(1f).padding(horizontal = 16.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                title?.let { Text(it, style = MaterialTheme.typography.titleSmall) }
                Text(text, style = MaterialTheme.typography.bodyMedium)
            }
            if (actionLabel != null && onAction != null) {
                TextButton(onClick = onAction, colors = androidx.compose.material3.ButtonDefaults.textButtonColors(contentColor = content)) {
                    Text(actionLabel)
                }
            }
        }
    }
}

/** A section title inside a scrolling pane. */
@Composable
internal fun SectionHeader(text: String, modifier: Modifier = Modifier) {
    Text(text, modifier.fillMaxWidth().padding(start = 16.dp, end = 16.dp, top = 20.dp, bottom = 8.dp)
        .semantics { heading() },
        style = MaterialTheme.typography.titleSmall, color = MaterialTheme.colorScheme.primary)
}

/** The short bar that marks a draggable edge, as on a bottom sheet. */
@Composable
internal fun DragHandle(modifier: Modifier = Modifier) {
    Box(modifier, contentAlignment = Alignment.Center) {
        Surface(Modifier.size(width = 32.dp, height = 4.dp), shape = RoundedCornerShape(2.dp),
            color = MaterialTheme.colorScheme.onSurfaceVariant.copy(alpha = 0.4f)) {}
    }
}

/** An M3 list item on a weighted Row: material3 1.3's ListItem throws when its leading
 *  and trailing parts leave the text no width, as in a narrow pane. */
@Composable
internal fun OrigamiListItem(
    headlineContent: @Composable () -> Unit,
    modifier: Modifier = Modifier,
    supportingContent: (@Composable () -> Unit)? = null,
    leadingContent: (@Composable () -> Unit)? = null,
    trailingContent: (@Composable () -> Unit)? = null,
    containerColor: Color = Color.Transparent,
) {
    val colors = MaterialTheme.colorScheme
    Surface(modifier, color = containerColor) {
        Row(Modifier.heightIn(min = if (supportingContent == null) 56.dp else 72.dp)
            .padding(start = 16.dp, end = if (trailingContent == null) 24.dp else 8.dp, top = 8.dp, bottom = 8.dp),
            verticalAlignment = Alignment.CenterVertically) {
            leadingContent?.let {
                CompositionLocalProvider(LocalContentColor provides colors.onSurfaceVariant) { it() }
                Spacer(Modifier.width(16.dp))
            }
            Column(Modifier.weight(1f)) {
                CompositionLocalProvider(LocalContentColor provides colors.onSurface) {
                    ProvideTextStyle(MaterialTheme.typography.bodyLarge, headlineContent)
                }
                supportingContent?.let {
                    CompositionLocalProvider(LocalContentColor provides colors.onSurfaceVariant) {
                        ProvideTextStyle(MaterialTheme.typography.bodyMedium, it)
                    }
                }
            }
            trailingContent?.let {
                Spacer(Modifier.width(8.dp))
                CompositionLocalProvider(LocalContentColor provides colors.onSurfaceVariant) { it() }
            }
        }
    }
}
