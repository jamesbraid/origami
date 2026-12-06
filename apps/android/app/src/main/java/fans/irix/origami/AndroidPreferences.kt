package fans.irix.origami

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.selection.toggleable
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.unit.dp
import uniffi.origami_ffi.OrigamiCachedDisk
import uniffi.origami_ffi.OrigamiUiString
import uniffi.origami_ffi.OrigamiShortcutItem
import uniffi.origami_ffi.origamiSizeLabel

internal enum class AndroidTouchMode {
    TRACKPAD, DIRECT;

    fun label() = androidText(
        when (this) {
            TRACKPAD -> "preferences.trackpad"
            DIRECT -> "preferences.direct_touch"
        },
    )
}

internal enum class AndroidMouseMode {
    FOLLOW, CAPTURE_ON_CLICK;

    fun label() = settingText(
        when (this) {
            FOLLOW -> OrigamiUiString.FOLLOW_MY_MOUSE
            CAPTURE_ON_CLICK -> OrigamiUiString.CAPTURE_ON_CLICK
        },
    )
}

internal data class AndroidPreferencesState(
    val touchMode: AndroidTouchMode = AndroidTouchMode.TRACKPAD,
    val pauseInBackground: Boolean = false,
    val copyMode: Boolean = false,
    val extraKeys: Boolean = false,
    val mouseMode: AndroidMouseMode = AndroidMouseMode.FOLLOW,
    val thoroughCheck: Boolean = false,
) {
    fun touchModeFor(override: AndroidTouchMode?) = override ?: touchMode
    fun mouseModeFor(override: AndroidMouseMode?) = override ?: mouseMode
}

internal data class AndroidStorageUsage(
    val machineBytes: ULong,
    val downloadBytes: ULong,
    val freeBytes: ULong,
)

@Composable
internal fun AndroidPreferences(
    preferences: AndroidPreferencesState,
    expanded: Boolean,
    onChange: (AndroidPreferencesState) -> Unit,
    onBack: () -> Unit,
    notificationsEnabled: Boolean = true,
    onNotifications: (() -> Unit)? = null,
    storageUsage: AndroidStorageUsage? = null,
    cachedDisks: List<OrigamiCachedDisk>? = null,
    onRemoveDownload: ((String) -> Unit)? = null,
    extraKeysSupported: Boolean = false,
    initialPane: Int? = null,
    checkInProgress: Boolean = false,
    checkProgress: String? = null,
    checkFraction: Float? = null,
    checkError: String? = null,
    onCheckNow: (() -> Unit)? = null,
    onCancelCheck: (() -> Unit)? = null,
    releaseMouse: OrigamiShortcutItem? = null,
) {
    var confirmRemoval by rememberSaveable { mutableStateOf<String?>(null) }
    SettingsScaffold(
        title = settingText(OrigamiUiString.PREFERENCES),
        expanded = expanded,
        choices = listOf(
            settingText(OrigamiUiString.GENERAL),
            settingText(OrigamiUiString.INPUT),
            settingText(OrigamiUiString.STORAGE),
        ),
        onBack = onBack,
        initialPane = initialPane,
        groupOnPhone = true,
    ) { pane ->
        when (pane) {
            0 -> {
                val keep = androidText("preferences.keep_running")
                val pause = androidText("preferences.pause_machines")
                SettingChoice(
                    androidText("preferences.background"), if (preferences.pauseInBackground) pause else keep,
                    listOf(SettingOption(false, keep), SettingOption(true, pause)), true,
                ) { onChange(preferences.copy(pauseInBackground = it)) }
                if (!notificationsEnabled && onNotifications != null) {
                    SettingValue(androidText("preferences.notifications"))
                    TextButton(onClick = onNotifications) { Text(androidText("preferences.turn_on")) }
                }
                PreferenceSwitch(
                    androidText("preferences.copy_mode"), preferences.copyMode,
                    androidText("preferences.copy_mode_detail"),
                ) { onChange(preferences.copy(copyMode = it)) }
            }
            1 -> {
                SettingChoice(
                    androidText("preferences.touch"), preferences.touchMode.label(),
                    AndroidTouchMode.entries.map { SettingOption(it, it.label()) }, true,
                ) { onChange(preferences.copy(touchMode = it)) }
                SettingChoice(
                    androidText("preferences.mouse"), preferences.mouseMode.label(),
                    AndroidMouseMode.entries.map { SettingOption(it, it.label()) }, true,
                ) { onChange(preferences.copy(mouseMode = it)) }
                releaseMouse?.let { SettingValue(it.label, it.keys) }
                if (extraKeysSupported) {
                    PreferenceSwitch(androidText("preferences.hardware_keys"), preferences.extraKeys) {
                        onChange(preferences.copy(extraKeys = it))
                    }
                }
            }
            2 -> {
                PreferenceSwitch(
                    settingText(OrigamiUiString.CHECK_THOROUGHLY_ALSO_READS_THE),
                    preferences.thoroughCheck,
                    enabled = !checkInProgress,
                ) { onChange(preferences.copy(thoroughCheck = it)) }
                if (checkError != null) Text(checkError, color = MaterialTheme.colorScheme.error)
                if (checkInProgress) {
                    if (checkFraction == null) LinearProgressIndicator(Modifier.fillMaxWidth())
                    else LinearProgressIndicator(progress = { checkFraction.coerceIn(0f, 1f) }, modifier = Modifier.fillMaxWidth())
                    checkProgress?.takeIf { it.isNotBlank() }?.let { SettingValue(it) }
                    if (onCancelCheck != null) {
                        TextButton(onClick = onCancelCheck) { Text(settingText(OrigamiUiString.CANCEL)) }
                    }
                } else if (onCheckNow != null) {
                    TextButton(onClick = onCheckNow) { Text(settingText(OrigamiUiString.CHECK_NOW)) }
                }
                if (storageUsage != null) {
                    SettingValue(androidText("preferences.machine_space"), origamiSizeLabel(storageUsage.machineBytes))
                    SettingValue(androidText("preferences.download_space"), origamiSizeLabel(storageUsage.downloadBytes))
                    SettingValue(androidText("preferences.free_space"), origamiSizeLabel(storageUsage.freeBytes))
                }
                if (cachedDisks != null) {
                    SettingValue(settingText(OrigamiUiString.DOWNLOADED_DISKS))
                    if (cachedDisks.isEmpty()) SettingValue(settingText(OrigamiUiString.NO_DOWNLOADED_DISKS))
                    cachedDisks.forEach { disk ->
                        SettingValue(disk.label, origamiSizeLabel(disk.bytes))
                        if (onRemoveDownload != null) {
                            TextButton(onClick = { confirmRemoval = disk.key }) {
                                Text(settingText(OrigamiUiString.REMOVE))
                            }
                        }
                    }
                }
            }
        }
    }

    cachedDisks?.firstOrNull { it.key == confirmRemoval }?.let { disk ->
        AlertDialog(
            onDismissRequest = { confirmRemoval = null },
            title = { Text(settingText(OrigamiUiString.REMOVE)) },
            text = { Text(disk.label) },
            confirmButton = {
                TextButton(onClick = {
                    confirmRemoval = null
                    onRemoveDownload?.invoke(disk.key)
                }) { Text(settingText(OrigamiUiString.REMOVE)) }
            },
            dismissButton = {
                TextButton(onClick = { confirmRemoval = null }) { Text(settingText(OrigamiUiString.CANCEL)) }
            },
        )
    }
}

@Composable
private fun PreferenceSwitch(
    title: String,
    checked: Boolean,
    detail: String? = null,
    enabled: Boolean = true,
    onChange: (Boolean) -> Unit,
) {
    Row(
        Modifier.fillMaxWidth().toggleable(checked, enabled = enabled, role = Role.Switch, onValueChange = onChange)
            .padding(horizontal = 16.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f).padding(end = 16.dp)) {
            Text(title, style = MaterialTheme.typography.bodyLarge)
            detail?.let { Text(it, style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant) }
        }
        Switch(checked, onCheckedChange = null, enabled = enabled)
    }
}
