package fans.irix.origami

import android.content.ClipData
import android.content.ClipboardManager
import android.os.Build
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.ui.graphics.Color
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import kotlinx.coroutines.launch
import uniffi.origami_ffi.OrigamiDiagnosticsGroup
import uniffi.origami_ffi.OrigamiMachineSummary
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.origamiDiagnosticsText
import uniffi.origami_ffi.origamiRow
import uniffi.origami_ffi.origamiUiString

@Composable
internal fun AndroidDiagnostics(
    machine: OrigamiMachineSummary?,
    groups: List<OrigamiDiagnosticsGroup>?,
    expanded: Boolean,
    onClose: () -> Unit,
    failure: String? = null,
) {
    if (expanded) {
        Dialog(onDismissRequest = onClose, properties = DialogProperties(usePlatformDefaultWidth = false)) {
            Surface(
                modifier = Modifier.widthIn(max = 560.dp).fillMaxWidth().fillMaxHeight(0.9f)
                    .testTag("diagnostics-dialog"),
                shape = MaterialTheme.shapes.extraLarge,
            ) {
                DiagnosticsContent(machine, groups, TopBarNavigation.CLOSE, onClose, failure, dialog = true)
            }
        }
    } else {
        val backMotion = predictivePaneBack(onBack = onClose)
        Box(Modifier.fillMaxSize().then(backMotion)) {
            DiagnosticsContent(machine, groups, TopBarNavigation.BACK, onClose, failure, dialog = false)
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun DiagnosticsContent(
    machine: OrigamiMachineSummary?,
    groups: List<OrigamiDiagnosticsGroup>?,
    navigation: TopBarNavigation,
    onClose: () -> Unit,
    failure: String?,
    dialog: Boolean,
) {
    val context = LocalContext.current
    val snackbars = remember { SnackbarHostState() }
    val scope = rememberCoroutineScope()
    val title = origamiUiString(OrigamiUiString.DIAGNOSTICS)
    Box(Modifier.fillMaxSize()) {
        Column(Modifier.fillMaxSize()) {
            OrigamiTopBar(
                title = title,
                subtitle = machine?.name,
                navigation = navigation,
                onNavigate = onClose,
                windowInsets = if (dialog) WindowInsets(0) else TopAppBarDefaults.windowInsets,
                colors = TopAppBarDefaults.topAppBarColors(containerColor = Color.Transparent),
                actions = {
                    if (groups != null) {
                        TextButton(onClick = {
                            context.getSystemService(ClipboardManager::class.java)
                                .setPrimaryClip(ClipData.newPlainText(title, origamiDiagnosticsText(groups)))
                            if (Build.VERSION.SDK_INT <= 32) {
                                scope.launch { snackbars.showSnackbar(origamiUiString(OrigamiUiString.COPIED)) }
                            }
                        }, modifier = Modifier.padding(end = 8.dp)) {
                            ButtonIcon(R.drawable.ic_content_copy)
                            Text(origamiUiString(OrigamiUiString.COPY_REPORT))
                        }
                    }
                },
            )
            Column(Modifier.fillMaxSize().padding(horizontal = 16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                if (machine != null) {
                    val row = origamiRow(machine, false)
                    OrigamiStatus(row.word, row.tone.statusTone())
                }
                if (failure != null) {
                    OrigamiBanner(failure, R.drawable.ic_warning, tone = BannerTone.CRITICAL)
                } else if (groups == null) {
                    Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                        CircularProgressIndicator()
                    }
                } else {
                    SelectionContainer(Modifier.weight(1f).fillMaxWidth()) {
                        Column(
                            Modifier.verticalScroll(rememberScrollState()).padding(bottom = 16.dp),
                            verticalArrangement = Arrangement.spacedBy(12.dp),
                        ) {
                            groups.forEachIndexed { index, group ->
                                Surface(color = MaterialTheme.colorScheme.surfaceContainerLow, shape = MaterialTheme.shapes.large) {
                                    Column(Modifier.fillMaxWidth().padding(16.dp)) {
                                        if (index != groups.lastIndex || group.title != machine?.name) {
                                            Text(group.title, style = MaterialTheme.typography.titleSmall,
                                                color = MaterialTheme.colorScheme.primary, modifier = Modifier.padding(bottom = 8.dp))
                                        }
                                        DiagnosticsRows(group.text)
                                        group.folded?.let { fold ->
                                            var expanded by rememberSaveable(group.title) { mutableStateOf(false) }
                                            TextButton(onClick = { expanded = !expanded }) { Text(fold.title) }
                                            if (expanded) {
                                                Text(fold.text, Modifier.fillMaxWidth(), fontFamily = FontFamily.Monospace,
                                                    style = MaterialTheme.typography.bodySmall)
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        SnackbarHost(snackbars, Modifier.align(Alignment.BottomCenter))
    }
}

@Composable
private fun DiagnosticsRows(text: String) {
    Text(
        text,
        Modifier.fillMaxWidth(),
        fontFamily = FontFamily.Monospace,
        style = MaterialTheme.typography.bodySmall,
    )
}
